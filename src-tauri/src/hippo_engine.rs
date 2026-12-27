//! Native Rust Memory Engine (Hippo Memory + MCP Memory Service + Open Second
//! Brain + Bitterbot) — Agora-native, ZERO `rusqlite`.
//!
//! Masterplan v2 §7 rules enforced:
//! - Explicit memory types: `explicit_rule`, `confirmed_practice`,
//!   `observation`, `derived_fact`.
//! - Manual user rules (`source='user_manual'`) have highest precedence and are
//!   NEVER silently overwritten or superseded by automated extraction/promotion.
//! - Decay applies ONLY to unpinned soft memories (`observation` / `derived_fact`).
//! - `outcome` adjusts ranking salience, never mutating the truth of an explicit rule.
//! - `why` explains recall score using source, scope, strength, decay, outcome,
//!   causal edges, and status (`current | stale | superseded | unverified`).

use crate::agora::{block_on_agora, AgoraHub, PgInt};
use crate::events;
use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "hippo-memory-updated";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HippoMemory {
    pub id: String,
    pub content: String,
    pub kind: String, // "explicit_rule" | "confirmed_practice" | "observation" | "derived_fact" | "lesson" | "rule" | "fact" | "practice" | "error" | "decision"
    pub scope: String, // "global" | "project" | "agent"
    pub project: Option<String>,
    pub agent_id: Option<String>,
    pub conversation_id: Option<String>,
    pub tags: Vec<String>,
    pub strength: f64,
    pub half_life_days: f64,
    pub access_count: i64,
    pub good_outcomes: i64,
    pub bad_outcomes: i64,
    pub applied_count: i64,
    pub pinned: bool,
    pub status: String, // "current" | "confirmed_rule" | "active" | "stale" | "superseded" | "unverified" | "archived"
    pub superseded_by: Option<String>,
    pub source: String, // "user_manual" | "git_learn" | "agent_capture" | ...
    pub content_hash: String,
    pub created_at: String,
    pub last_recalled_at: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RememberInput {
    pub content: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub supersedes_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecallHit {
    pub memory: HippoMemory,
    pub score: f64,
    pub lexical_score: f64,
    pub decay_factor: f64,
    pub outcome_factor: f64,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CausalEdge {
    pub id: i64,
    pub from_id: String,
    pub to_id: String,
    pub edge_kind: String,
    pub note: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SleepReport {
    pub decayed: usize,
    pub archived: usize,
    pub promoted_rules: usize,
    pub merged_duplicates: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardQuestion {
    pub id: String,
    pub question: String,
    pub context: String,
    pub asked_by: String,
    pub project: Option<String>,
    pub status: String,
    pub answer: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Default)]
struct MemHippo {
    memories: Vec<HippoMemory>,
    edges: Vec<CausalEdge>,
    questions: Vec<BoardQuestion>,
    next_edge_id: i64,
}

fn mem() -> &'static Mutex<MemHippo> {
    static S: OnceLock<Mutex<MemHippo>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(MemHippo { next_edge_id: 1, ..Default::default() }))
}

fn hash_content(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.trim().to_lowercase().as_bytes());
    hex::encode(h.finalize())
}

fn tokens(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|w| w.len() >= 2)
        .map(String::from)
        .collect()
}

pub fn infer_kind(text: &str) -> &'static str {
    let l = text.to_lowercase();
    if l.contains("always ") || l.contains("never ") || l.contains("must ") || l.contains("immer ") || l.contains("niemals ") {
        "explicit_rule"
    } else if l.contains("decided") || l.contains("decision") || l.contains("entscheidung") {
        "confirmed_practice"
    } else if l.contains("fact:") || l.contains("version ") || l.contains("port ") {
        "derived_fact"
    } else {
        "observation"
    }
}

fn is_protected_from_decay(m: &HippoMemory) -> bool {
    m.pinned
        || m.kind == "explicit_rule"
        || m.kind == "rule"
        || m.status == "confirmed_rule"
        || m.source == "user_manual"
}

fn compute_decay(m: &HippoMemory) -> f64 {
    if is_protected_from_decay(m) {
        return 1.0;
    }
    let age_days = chrono::DateTime::parse_from_rfc3339(&m.updated_at)
        .map(|dt| (Utc::now().signed_duration_since(dt).num_hours().max(0) as f64) / 24.0)
        .unwrap_or(0.0);
    let hl = m.half_life_days.max(1.0);
    0.5_f64.powf(age_days / hl).max(0.05)
}

fn row_to_mem_pg(r: &tokio_postgres::Row) -> HippoMemory {
    let tags: Vec<String> = serde_json::from_str(&r.get::<_, String>(8)).unwrap_or_default();
    let content: String = r.get(6);
    HippoMemory {
        id: r.get(0),
        kind: r.get(1),
        scope: r.get(2),
        project: r.get(4),
        agent_id: r.get(5),
        conversation_id: None,
        content_hash: hash_content(&content),
        content,
        source: r.get(7),
        tags,
        strength: r.get(9),
        half_life_days: r.get(10),
        pinned: r.get::<_, PgInt>(11).0 != 0,
        access_count: r.get::<_, PgInt>(12).0,
        good_outcomes: r.get::<_, PgInt>(13).0,
        bad_outcomes: r.get::<_, PgInt>(14).0,
        applied_count: 0,
        status: r.get(15),
        superseded_by: r.get(16),
        last_recalled_at: r.get(17),
        created_at: r.get(18),
        updated_at: r.get(19),
    }
}

fn save_memory_pg(hub: &AgoraHub, m: &HippoMemory) -> Result<(), String> {
    let tags_json = serde_json::to_string(&m.tags).unwrap_or_else(|_| "[]".into());
    let pinned_p = PgInt(if m.pinned { 1 } else { 0 });
    let rec_p = PgInt(m.access_count);
    let good_p = PgInt(m.good_outcomes);
    let bad_p = PgInt(m.bad_outcomes);
    block_on_agora(hub.pg.execute(
        "INSERT INTO hd_memories (id, memory_type, partition, user_id, project_id, agent_id, content, source, tags_json, strength, half_life_days, pinned, recall_count, good_count, bad_count, status, superseded_by, last_recalled_at, created_at, updated_at)
         VALUES ($1,$2,$3,NULL,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)
         ON CONFLICT (id) DO UPDATE SET content=$6, strength=$9, pinned=$11, recall_count=$12, good_count=$13, bad_count=$14, status=$15, superseded_by=$16, last_recalled_at=$17, updated_at=$19",
        &[
            &m.id, &m.kind, &m.scope, &m.project, &m.agent_id, &m.content, &m.source,
            &tags_json, &m.strength, &m.half_life_days, &pinned_p, &rec_p, &good_p,
            &bad_p, &m.status, &m.superseded_by, &m.last_recalled_at, &m.created_at, &m.updated_at,
        ],
    ))?;
    Ok(())
}

fn load_all_memories() -> Result<Vec<HippoMemory>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, memory_type, partition, user_id, project_id, agent_id, content, source, tags_json, strength, half_life_days, pinned, recall_count, good_count, bad_count, status, superseded_by, last_recalled_at, created_at, updated_at
             FROM hd_memories ORDER BY updated_at DESC LIMIT 1000",
            &[],
        ))?;
        return Ok(rows.iter().map(row_to_mem_pg).collect());
    }
    Ok(mem().lock().map_err(|_| "lock poisoned")?.memories.clone())
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn hippo_remember(app: AppHandle, input: RememberInput) -> Result<HippoMemory, String> {
    let text = input.content.trim();
    if text.is_empty() {
        return Err("Memory content cannot be empty".into());
    }
    let kind = input
        .kind
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| infer_kind(text).to_string());
    let source = input
        .source
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "user_manual".into());

    // Enforce Masterplan v2 §7: automated capture NEVER supersedes a manual explicit rule.
    if let Some(ref sup_id) = input.supersedes_id {
        let all = load_all_memories()?;
        if let Some(target) = all.iter().find(|m| m.id == *sup_id) {
            if is_protected_from_decay(target) && source != "user_manual" {
                return Err("Refused: automated capture cannot supersede a manual explicit rule".into());
            }
        }
    }

    let c_hash = hash_content(text);
    let now = Utc::now().to_rfc3339();
    let existing = load_all_memories()?;
    if let Some(mut dup) = existing
        .into_iter()
        .find(|m| m.content_hash == c_hash && m.project == input.project && m.status != "superseded")
    {
        dup.access_count += 1;
        dup.strength = (dup.strength + 0.1).min(1.0);
        if source == "user_manual" {
            dup.source = "user_manual".into();
        }
        dup.updated_at = now;
        if let Some(hub) = AgoraHub::try_global() {
            save_memory_pg(hub, &dup)?;
        } else {
            let mut s = mem().lock().map_err(|_| "lock poisoned")?;
            if let Some(x) = s.memories.iter_mut().find(|m| m.id == dup.id) {
                *x = dup.clone();
            }
        }
        let _ = app.emit(UPDATED_EVENT, ());
        return Ok(dup);
    }

    let id = format!("hm-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let status = if kind == "explicit_rule" || kind == "rule" {
        "confirmed_rule"
    } else {
        "current"
    };
    let record = HippoMemory {
        id: id.clone(),
        content: text.to_string(),
        kind,
        scope: input.scope.unwrap_or_else(|| if input.project.is_some() { "project".into() } else { "global".into() }),
        project: input.project,
        agent_id: input.agent_id,
        conversation_id: input.conversation_id,
        tags: input.tags,
        strength: if input.pinned || status == "confirmed_rule" { 1.0 } else { 0.75 },
        half_life_days: 30.0,
        access_count: 1,
        good_outcomes: 0,
        bad_outcomes: 0,
        applied_count: 0,
        pinned: input.pinned,
        status: status.into(),
        superseded_by: None,
        source,
        content_hash: c_hash,
        created_at: now.clone(),
        last_recalled_at: None,
        updated_at: now,
    };

    if let Some(hub) = AgoraHub::try_global() {
        save_memory_pg(hub, &record)?;
        if let Some(ref sup_id) = input.supersedes_id {
            let _ = block_on_agora(hub.pg.execute(
                "UPDATE hd_memories SET status = 'superseded', superseded_by = $1 WHERE id = $2",
                &[&id, sup_id],
            ));
        }
        events::emit_durable_best_effort("memory", "memory.remembered", record.agent_id.as_deref().unwrap_or("admin"), record.project.as_deref(), json!({ "id": id, "kind": record.kind }));
    } else {
        let mut s = mem().lock().map_err(|_| "lock poisoned")?;
        if let Some(ref sup_id) = input.supersedes_id {
            if let Some(old) = s.memories.iter_mut().find(|m| m.id == *sup_id) {
                old.status = "superseded".into();
                old.superseded_by = Some(id.clone());
            }
        }
        s.memories.insert(0, record.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(record)
}

pub fn hippo_recall(
    query: String,
    agent_id: Option<String>,
    project: Option<String>,
    top_k: Option<usize>,
    include_archived: Option<bool>,
) -> Result<Vec<RecallHit>, String> {
    let q_toks = tokens(&query);
    let k = top_k.unwrap_or(5).clamp(1, 50);
    let inc_arch = include_archived.unwrap_or(false);
    let all = load_all_memories()?;
    let edges = hippo_list_edges(None).unwrap_or_default();

    let mut hits = Vec::new();
    for m in all {
        if !inc_arch && matches!(m.status.as_str(), "archived" | "superseded") {
            continue;
        }
        if let Some(ref aid) = agent_id.as_deref().filter(|s| !s.is_empty()) {
            if let Some(ref m_aid) = m.agent_id {
                if m_aid != *aid && m.scope == "agent" {
                    continue;
                }
            }
        }
        if let Some(ref proj) = project.as_deref().filter(|s| !s.is_empty()) {
            if let Some(ref mp) = m.project {
                if mp != *proj {
                    continue;
                }
            }
        }
        let m_toks = tokens(&m.content);
        let overlap = q_toks.intersection(&m_toks).count();
        if !q_toks.is_empty() && overlap == 0 && !is_protected_from_decay(&m) {
            continue;
        }
        let lexical = if q_toks.is_empty() {
            0.5
        } else {
            (overlap as f64) / (q_toks.len() as f64)
        };
        let decay = compute_decay(&m);
        let outcome = ((m.good_outcomes as f64) + 1.0) / ((m.good_outcomes as f64) + (m.bad_outcomes as f64) + 2.0);
        let rule_bonus = if is_protected_from_decay(&m) { 0.35 } else { 0.0 };
        let edge_count = edges.iter().filter(|e| e.from_id == m.id || e.to_id == m.id).count();
        let score = (lexical * 0.55 + m.strength * decay * 0.25 + outcome * 0.20) + rule_bonus;
        let why = format!(
            "source={} scope={} status={} lex={:.2} strength={:.2} decay={:.2} outcome={:.2} edges={}",
            m.source, m.scope, m.status, lexical, m.strength, decay, outcome, edge_count
        );
        hits.push(RecallHit {
            memory: m,
            score,
            lexical_score: lexical,
            decay_factor: decay,
            outcome_factor: outcome,
            why,
        });
    }
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(k);
    Ok(hits)
}

pub fn hippo_outcome(app: AppHandle, id: String, good: bool) -> Result<HippoMemory, String> {
    let mut all = load_all_memories()?;
    let m = all
        .iter_mut()
        .find(|x| x.id == id)
        .ok_or_else(|| format!("Memory '{id}' not found"))?;
    if good {
        m.good_outcomes += 1;
        m.strength = (m.strength + 0.05).min(1.0);
    } else {
        m.bad_outcomes += 1;
        // Outcome affects salience ONLY; never mutates truth or deletes an explicit rule.
        if !is_protected_from_decay(m) {
            m.strength = (m.strength - 0.1).max(0.05);
        }
    }
    m.updated_at = Utc::now().to_rfc3339();
    let updated = m.clone();
    if let Some(hub) = AgoraHub::try_global() {
        save_memory_pg(hub, &updated)?;
    } else if let Some(x) = mem().lock().map_err(|_| "lock poisoned")?.memories.iter_mut().find(|x| x.id == id) {
        *x = updated.clone();
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(updated)
}

pub fn hippo_sleep(app: AppHandle) -> Result<SleepReport, String> {
    let mut all = load_all_memories()?;
    let mut decayed = 0usize;
    let mut archived = 0usize;
    let mut promoted_rules = 0usize;

    for m in &mut all {
        if is_protected_from_decay(m) {
            continue;
        }
        let d = compute_decay(m);
        if d < 0.85 {
            m.strength = (m.strength * d).max(0.02);
            decayed += 1;
        }
        if m.strength < 0.08 && m.status == "current" {
            m.status = "archived".into();
            archived += 1;
        }
        if m.good_outcomes >= 3 && m.bad_outcomes == 0 && m.kind == "observation" {
            m.kind = "confirmed_practice".into();
            m.status = "confirmed_rule".into();
            promoted_rules += 1;
        }
        if let Some(hub) = AgoraHub::try_global() {
            let _ = save_memory_pg(hub, m);
        }
    }
    if AgoraHub::try_global().is_none() {
        mem().lock().map_err(|_| "lock poisoned")?.memories = all;
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(SleepReport { decayed, archived, promoted_rules, merged_duplicates: 0 })
}

pub fn hippo_link_edge(
    app: AppHandle,
    from_id: String,
    to_id: String,
    edge_kind: String,
    note: Option<String>,
) -> Result<CausalEdge, String> {
    let now = Utc::now().to_rfc3339();
    if let Some(hub) = AgoraHub::try_global() {
        let id = format!("hme_{}", uuid::Uuid::new_v4().simple());
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_memory_edges (id, from_id, to_id, edge_kind, weight, created_at)
             VALUES ($1,$2,$3,$4,1.0,$5)",
            &[&id, &from_id, &to_id, &edge_kind, &now],
        ))?;
        let _ = app.emit(UPDATED_EVENT, ());
        return Ok(CausalEdge { id: 0, from_id, to_id, edge_kind, note, created_at: now });
    }
    let mut s = mem().lock().map_err(|_| "lock poisoned")?;
    let eid = s.next_edge_id;
    s.next_edge_id += 1;
    let edge = CausalEdge { id: eid, from_id, to_id, edge_kind, note, created_at: now };
    s.edges.push(edge.clone());
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(edge)
}

pub fn hippo_list_edges(memory_id: Option<String>) -> Result<Vec<CausalEdge>, String> {
    let mf = memory_id.filter(|s| !s.is_empty());
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT from_id, to_id, edge_kind, created_at FROM hd_memory_edges ORDER BY created_at DESC LIMIT 200",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, r)| CausalEdge {
                id: i as i64,
                from_id: r.get(0),
                to_id: r.get(1),
                edge_kind: r.get(2),
                note: None,
                created_at: r.get(3),
            })
            .filter(|e| mf.as_deref().map_or(true, |id| e.from_id == id || e.to_id == id))
            .collect());
    }
    Ok(mem()
        .lock()
        .map_err(|_| "lock poisoned")?
        .edges
        .iter()
        .filter(|e| mf.as_deref().map_or(true, |id| e.from_id == id || e.to_id == id))
        .cloned()
        .collect())
}

pub fn hippo_learn_git(app: AppHandle, repo_path: String, days: Option<u32>) -> Result<usize, String> {
    let since = format!("--since={} days ago", days.unwrap_or(14));
    let out = Command::new("git")
        .args(["log", &since, "--oneline", "-n", "25"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("git log failed: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut learned = 0usize;
    for line in text.lines() {
        let l = line.to_lowercase();
        if l.contains("fix") || l.contains("revert") || l.contains("security") || l.contains("hotfix") {
            let _ = hippo_remember(
                app.clone(),
                RememberInput {
                    content: format!("Git lesson ({repo_path}): {line}"),
                    kind: Some("observation".into()),
                    scope: Some("project".into()),
                    project: Some(repo_path.clone()),
                    agent_id: None,
                    conversation_id: None,
                    tags: vec!["git".into()],
                    pinned: false,
                    source: Some("git_learn".into()),
                    supersedes_id: None,
                },
            );
            learned += 1;
        }
    }
    Ok(learned)
}

pub fn hippo_question_post(
    app: AppHandle,
    question: String,
    context: Option<String>,
    asked_by: Option<String>,
    project: Option<String>,
) -> Result<BoardQuestion, String> {
    if question.trim().is_empty() {
        return Err("Question text is required".into());
    }
    let id = format!("hq-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let now = Utc::now().to_rfc3339();
    let q = BoardQuestion {
        id: id.clone(),
        question: question.trim().into(),
        context: context.unwrap_or_default(),
        asked_by: asked_by.unwrap_or_else(|| "agent".into()),
        project: project.clone(),
        status: "open".into(),
        answer: None,
        created_at: now.clone(),
        resolved_at: None,
    };
    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_questions (id, project_id, question, answer, status, asked_by, answered_by, created_at, answered_at)
             VALUES ($1,$2,$3,NULL,'open',$4,NULL,$5,NULL)",
            &[&id, &project, &q.question, &q.asked_by, &now],
        ))?;
    } else {
        mem().lock().map_err(|_| "lock poisoned")?.questions.insert(0, q.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(q)
}

pub fn hippo_question_list(status: Option<String>) -> Result<Vec<BoardQuestion>, String> {
    let st_f = status.filter(|s| !s.is_empty() && s != "all");
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, project_id, question, answer, status, asked_by, created_at, answered_at
             FROM hd_questions ORDER BY created_at DESC LIMIT 100",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| BoardQuestion {
                id: r.get(0),
                project: r.get(1),
                question: r.get(2),
                context: String::new(),
                answer: r.get(3),
                status: r.get(4),
                asked_by: r.get(5),
                created_at: r.get(6),
                resolved_at: r.get(7),
            })
            .filter(|q| st_f.as_deref().map_or(true, |st| q.status == st))
            .collect());
    }
    Ok(mem()
        .lock()
        .map_err(|_| "lock poisoned")?
        .questions
        .iter()
        .filter(|q| st_f.as_deref().map_or(true, |st| q.status == st))
        .cloned()
        .collect())
}

pub fn hippo_question_resolve(
    app: AppHandle,
    id: String,
    answer: String,
    dismiss: Option<bool>,
) -> Result<BoardQuestion, String> {
    let st = if dismiss.unwrap_or(false) { "dismissed" } else { "answered" };
    let now = Utc::now().to_rfc3339();
    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute(
            "UPDATE hd_questions SET answer = $1, status = $2, answered_by = 'admin', answered_at = $3 WHERE id = $4",
            &[&answer, &st, &now, &id],
        ))?;
        let r = block_on_agora(hub.pg.query_opt(
            "SELECT id, project_id, question, answer, status, asked_by, created_at, answered_at
             FROM hd_questions WHERE id = $1",
            &[&id],
        ))?
        .ok_or_else(|| "Question not found".to_string())?;
        let _ = app.emit(UPDATED_EVENT, ());
        return Ok(BoardQuestion {
            id: r.get(0),
            project: r.get(1),
            question: r.get(2),
            context: String::new(),
            answer: r.get(3),
            status: r.get(4),
            asked_by: r.get(5),
            created_at: r.get(6),
            resolved_at: r.get(7),
        });
    }
    let mut s = mem().lock().map_err(|_| "lock poisoned")?;
    let q = s
        .questions
        .iter_mut()
        .find(|x| x.id == id)
        .ok_or_else(|| "Question not found".to_string())?;
    q.answer = Some(answer);
    q.status = st.into();
    q.resolved_at = Some(now);
    let out = q.clone();
    drop(s);
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_reinforces_explains_and_protects_manual_rules() {
        let app = AppHandle::new();
        let rule = hippo_remember(
            app.clone(),
            RememberInput {
                content: "Always use Agora PG instead of SQLite".into(),
                kind: Some("explicit_rule".into()),
                scope: Some("global".into()),
                project: None,
                agent_id: None,
                conversation_id: None,
                tags: vec!["agora".into()],
                pinned: false,
                source: Some("user_manual".into()),
                supersedes_id: None,
            },
        )
        .unwrap();
        assert_eq!(compute_decay(&rule), 1.0);

        // Automated capture must NEVER supersede a manual explicit rule.
        let blocked = hippo_remember(
            app.clone(),
            RememberInput {
                content: "Never use Agora PG".into(),
                kind: Some("observation".into()),
                scope: None,
                project: None,
                agent_id: None,
                conversation_id: None,
                tags: vec![],
                pinned: false,
                source: Some("agent_capture".into()),
                supersedes_id: Some(rule.id.clone()),
            },
        );
        assert!(blocked.is_err());

        let hits = hippo_recall("Agora SQLite".into(), None, None, Some(5), Some(false)).unwrap();
        assert!(!hits.is_empty());
        assert!(hits[0].why.contains("source=user_manual"));

        let out = hippo_outcome(app, rule.id, false).unwrap();
        assert_eq!(out.strength, 1.0, "negative outcome must not weaken explicit_rule");
    }
}
