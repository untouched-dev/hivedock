//! Native Rust synthesis of:
//! - Hippo Memory (strength/half-life decay, recall reinforcement, outcome
//!   good/bad feedback, 0-LLM pattern capture, `--why` explainability, git history learning)
//! - MCP Memory Service (typed causal graph edges, `X-Agent-ID` scoping, `conversation_id`)
//! - Open Second Brain (repeated corrections -> confirmed rules, live question board)
//! - Bitterbot (standing practices, canonical fact superseding)
//!
//! Persisted in `<config_root>/hippo-memory.db`.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const UPDATED_EVENT: &str = "hippo-memory-updated";
static HIPPO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn hippo_guard() -> &'static Mutex<()> {
    HIPPO_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HippoMemory {
    pub id: String,
    pub content: String,
    pub kind: String, // "lesson" | "rule" | "fact" | "practice" | "error" | "decision"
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
    pub status: String, // "active" | "confirmed_rule" | "archived" | "superseded"
    pub superseded_by: Option<String>,
    pub source: String,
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
    pub edge_kind: String, // "causes" | "fixes" | "contradicts" | "supersedes" | "depends_on" | "relates_to"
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
    pub status: String, // "open" | "answered" | "dismissed"
    pub answer: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

fn db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("hippo-memory.db"))
}

fn open_db() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    open_db_at(&path)
}

fn open_db_at(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("open hippo-memory db: {e}"))?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS hm_memories (
            id TEXT PRIMARY KEY,
            content TEXT NOT NULL,
            kind TEXT NOT NULL DEFAULT 'lesson',
            scope TEXT NOT NULL DEFAULT 'global',
            project TEXT,
            agent_id TEXT,
            conversation_id TEXT,
            tags TEXT NOT NULL DEFAULT '[]',
            strength REAL NOT NULL DEFAULT 0.75,
            half_life_days REAL NOT NULL DEFAULT 30.0,
            access_count INTEGER NOT NULL DEFAULT 0,
            good_outcomes INTEGER NOT NULL DEFAULT 0,
            bad_outcomes INTEGER NOT NULL DEFAULT 0,
            applied_count INTEGER NOT NULL DEFAULT 0,
            pinned INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'active',
            superseded_by TEXT,
            source TEXT NOT NULL DEFAULT 'manual',
            content_hash TEXT NOT NULL,
            created_at TEXT NOT NULL,
            last_recalled_at TEXT,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_hm_status ON hm_memories(status);
        CREATE INDEX IF NOT EXISTS idx_hm_agent ON hm_memories(agent_id);
        CREATE INDEX IF NOT EXISTS idx_hm_hash ON hm_memories(content_hash);

        CREATE TABLE IF NOT EXISTS hm_edges (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            from_id TEXT NOT NULL,
            to_id TEXT NOT NULL,
            edge_kind TEXT NOT NULL,
            note TEXT,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_hm_edges_from ON hm_edges(from_id);
        CREATE INDEX IF NOT EXISTS idx_hm_edges_to ON hm_edges(to_id);

        CREATE TABLE IF NOT EXISTS hm_questions (
            id TEXT PRIMARY KEY,
            question TEXT NOT NULL,
            context TEXT NOT NULL DEFAULT '',
            asked_by TEXT NOT NULL DEFAULT 'agent',
            project TEXT,
            status TEXT NOT NULL DEFAULT 'open',
            answer TEXT,
            created_at TEXT NOT NULL,
            resolved_at TEXT
        );
        "#,
    )
    .map_err(|e| format!("init hippo schema: {e}"))?;
    Ok(conn)
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    format!("{:x}", h.finalize())
}

/// Zero-LLM rule-based classifier for automatic capture.
pub fn infer_kind(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    if lower.contains("never ")
        || lower.contains("always ")
        || lower.contains("from now on")
        || lower.contains("do not ")
        || lower.contains("must not ")
        || lower.contains("immer ")
        || lower.contains("niemals ")
    {
        "rule"
    } else if lower.contains("error")
        || lower.contains("failed")
        || lower.contains("bug")
        || lower.contains("crash")
        || lower.contains("exception")
        || lower.contains("fehler")
    {
        "error"
    } else if lower.contains("decided")
        || lower.contains("decision")
        || lower.contains("architecture")
        || lower.contains("entsch")
    {
        "decision"
    } else if lower.contains("prefer ")
        || lower.contains("include ")
        || lower.contains("format as")
        || lower.contains("bevorzug")
    {
        "practice"
    } else {
        "lesson"
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let stop: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "your", "when", "will",
        "are", "was", "were", "have", "has", "not", "but", "can", "use", "der", "die", "das",
        "und", "ein", "eine", "mit", "von", "auf", "ist", "bei",
    ];
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .map(|t| t.trim_matches(|c| c == '-' || c == '_'))
        .filter(|t| t.len() >= 2 && !stop.contains(t))
        .map(String::from)
        .collect()
}

fn row_to_mem(r: &rusqlite::Row<'_>) -> rusqlite::Result<HippoMemory> {
    let tags_str: String = r.get(7)?;
    Ok(HippoMemory {
        id: r.get(0)?,
        content: r.get(1)?,
        kind: r.get(2)?,
        scope: r.get(3)?,
        project: r.get(4)?,
        agent_id: r.get(5)?,
        conversation_id: r.get(6)?,
        tags: serde_json::from_str(&tags_str).unwrap_or_default(),
        strength: r.get(8)?,
        half_life_days: r.get(9)?,
        access_count: r.get(10)?,
        good_outcomes: r.get(11)?,
        bad_outcomes: r.get(12)?,
        applied_count: r.get(13)?,
        pinned: r.get::<_, i32>(14)? != 0,
        status: r.get(15)?,
        superseded_by: r.get(16)?,
        source: r.get(17)?,
        content_hash: r.get(18)?,
        created_at: r.get(19)?,
        last_recalled_at: r.get(20)?,
        updated_at: r.get(21)?,
    })
}

fn age_days(iso: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|dt| (Utc::now() - dt.with_timezone(&Utc)).num_seconds().max(0) as f64 / 86_400.0)
        .unwrap_or(0.0)
}

fn remember_with_conn(conn: &Connection, input: RememberInput) -> Result<HippoMemory, String> {
    let content = input.content.trim();
    if content.is_empty() {
        return Err("Memory content cannot be empty".into());
    }
    let norm = content.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let hash = sha256_hex(&norm);
    let now = Utc::now().to_rfc3339();

    // If not tied to an incremental conversation_id, reinforce existing exact memory.
    if input.conversation_id.is_none() {
        let existing: Option<(String, f64, i64)> = conn
            .query_row(
                "SELECT id, strength, applied_count FROM hm_memories WHERE content_hash = ?1 AND status IN ('active','confirmed_rule') LIMIT 1",
                params![&hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((eid, strength, applied)) = existing {
            let new_strength = (strength + 0.12).min(1.0);
            let new_applied = applied + 1;
            let new_status = if new_applied >= 3 { "confirmed_rule" } else { "active" };
            conn.execute(
                "UPDATE hm_memories SET strength = ?2, applied_count = ?3, status = ?4, updated_at = ?5 WHERE id = ?1",
                params![&eid, new_strength, new_applied, new_status, &now],
            )
            .map_err(|e| e.to_string())?;
            return get_by_id(conn, &eid);
        }
    }

    let id = format!("hm-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let kind = input.kind.unwrap_or_else(|| infer_kind(content).into());
    let scope = input.scope.unwrap_or_else(|| {
        if input.project.is_some() {
            "project".into()
        } else if input.agent_id.is_some() {
            "agent".into()
        } else {
            "global".into()
        }
    });
    let tags_json = serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".into());
    let half_life = if input.pinned || kind == "rule" { 180.0 } else { 30.0 };
    let initial_strength = if input.pinned { 1.0 } else { 0.78 };
    let source = input.source.unwrap_or_else(|| "manual".into());

    conn.execute(
        "INSERT INTO hm_memories (
            id, content, kind, scope, project, agent_id, conversation_id, tags,
            strength, half_life_days, access_count, good_outcomes, bad_outcomes, applied_count,
            pinned, status, superseded_by, source, content_hash, created_at, last_recalled_at, updated_at
        ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0,0,0,1,?11,'active',NULL,?12,?13,?14,NULL,?14)",
        params![
            &id, content, kind, scope, input.project, input.agent_id, input.conversation_id,
            tags_json, initial_strength, half_life, if input.pinned { 1 } else { 0 },
            source, hash, &now
        ],
    )
    .map_err(|e| e.to_string())?;

    // Canonical fact superseding (Bitterbot belief history)
    if let Some(old_id) = input.supersedes_id.filter(|s| !s.trim().is_empty()) {
        conn.execute(
            "UPDATE hm_memories SET status = 'superseded', superseded_by = ?2, updated_at = ?3 WHERE id = ?1",
            params![&old_id, &id, &now],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO hm_edges (from_id, to_id, edge_kind, note, created_at) VALUES (?1, ?2, 'supersedes', 'Canonical belief update', ?3)",
            params![&id, &old_id, &now],
        )
        .map_err(|e| e.to_string())?;
    }

    get_by_id(conn, &id)
}

fn get_by_id(conn: &Connection, id: &str) -> Result<HippoMemory, String> {
    conn.query_row(
        "SELECT id, content, kind, scope, project, agent_id, conversation_id, tags, strength, half_life_days, access_count, good_outcomes, bad_outcomes, applied_count, pinned, status, superseded_by, source, content_hash, created_at, last_recalled_at, updated_at FROM hm_memories WHERE id = ?1",
        params![id],
        row_to_mem,
    )
    .map_err(|e| format!("Memory '{id}' not found: {e}"))
}

fn recall_with_conn(
    conn: &Connection,
    query: &str,
    agent_id: Option<&str>,
    project: Option<&str>,
    top_k: usize,
    include_archived: bool,
) -> Result<Vec<RecallHit>, String> {
    let mut clauses = Vec::new();
    let mut bind: Vec<rusqlite::types::Value> = Vec::new();
    if !include_archived {
        clauses.push("status IN ('active', 'confirmed_rule')".to_string());
    }
    if let Some(aid) = agent_id.filter(|s| !s.trim().is_empty()) {
        clauses.push("(agent_id IS NULL OR agent_id = ?)".to_string());
        bind.push(aid.to_string().into());
    }
    if let Some(proj) = project.filter(|s| !s.trim().is_empty()) {
        clauses.push("(project IS NULL OR project = ?)".to_string());
        bind.push(proj.to_string().into());
    }
    let where_sql = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
    let sql = format!("SELECT id, content, kind, scope, project, agent_id, conversation_id, tags, strength, half_life_days, access_count, good_outcomes, bad_outcomes, applied_count, pinned, status, superseded_by, source, content_hash, created_at, last_recalled_at, updated_at FROM hm_memories {where_sql}");

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let all: Vec<HippoMemory> = stmt
        .query_map(rusqlite::params_from_iter(bind.iter()), row_to_mem)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    let q_terms: HashSet<String> = tokenize(query).into_iter().collect();
    let mut hits = Vec::new();

    for m in all {
        let hay_terms: HashSet<String> = tokenize(&format!("{} {} {}", m.content, m.kind, m.tags.join(" "))).into_iter().collect();
        let matched: Vec<String> = q_terms.intersection(&hay_terms).cloned().collect();
        let lexical = if q_terms.is_empty() {
            0.5
        } else {
            matched.len() as f64 / q_terms.len() as f64
        };
        if !q_terms.is_empty() && matched.is_empty() && m.status != "confirmed_rule" && !m.pinned {
            continue;
        }
        let ref_ts = m.last_recalled_at.as_deref().unwrap_or(&m.updated_at);
        let age = age_days(ref_ts);
        let decay = if m.pinned {
            1.0
        } else {
            0.5_f64.powf(age / m.half_life_days.max(1.0))
        };
        let total_out = m.good_outcomes + m.bad_outcomes;
        let outcome = if total_out == 0 {
            1.0
        } else {
            0.4 + 0.8 * (m.good_outcomes as f64 / total_out as f64)
        };
        let rule_bonus = if m.status == "confirmed_rule" { 0.25 } else { 0.0 };
        let score = ((lexical * 0.60 + m.strength * 0.25 + rule_bonus) * decay * outcome).max(0.0);

        let mut reasons = Vec::new();
        if !matched.is_empty() {
            reasons.push(format!("matched [{}]", matched.join(", ")));
        }
        if m.status == "confirmed_rule" {
            reasons.push(format!("confirmed rule (applied {}×)", m.applied_count));
        }
        if m.pinned {
            reasons.push("pinned".into());
        }
        reasons.push(format!("strength {:.2}, decay {:.2}, outcome {:.2}", m.strength, decay, outcome));

        hits.push(RecallHit {
            memory: m,
            score: (score * 1000.0).round() / 1000.0,
            lexical_score: (lexical * 1000.0).round() / 1000.0,
            decay_factor: (decay * 1000.0).round() / 1000.0,
            outcome_factor: (outcome * 1000.0).round() / 1000.0,
            why: reasons.join(" · "),
        });
    }

    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(top_k.clamp(1, 50));

    // Reinforce recalled memories (Hippo recall strengthening).
    let now = Utc::now().to_rfc3339();
    for hit in &hits {
        let _ = conn.execute(
            "UPDATE hm_memories SET access_count = access_count + 1, strength = MIN(1.0, strength + 0.03), last_recalled_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![&hit.memory.id, &now],
        );
    }

    Ok(hits)
}

fn outcome_with_conn(conn: &Connection, id: &str, good: bool) -> Result<HippoMemory, String> {
    let m = get_by_id(conn, id)?;
    let now = Utc::now().to_rfc3339();
    if good {
        let s = (m.strength + 0.15).min(1.0);
        let hl = (m.half_life_days * 1.25).min(365.0);
        conn.execute(
            "UPDATE hm_memories SET good_outcomes = good_outcomes + 1, applied_count = applied_count + 1, strength = ?2, half_life_days = ?3, status = CASE WHEN applied_count + 1 >= 3 THEN 'confirmed_rule' ELSE status END, updated_at = ?4 WHERE id = ?1",
            params![id, s, hl, &now],
        )
        .map_err(|e| e.to_string())?;
    } else {
        let s = (m.strength - 0.25).max(0.05);
        let hl = (m.half_life_days * 0.6).max(3.0);
        let new_status = if !m.pinned && s <= 0.15 { "archived" } else { m.status.as_str() };
        conn.execute(
            "UPDATE hm_memories SET bad_outcomes = bad_outcomes + 1, strength = ?2, half_life_days = ?3, status = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, s, hl, new_status, &now],
        )
        .map_err(|e| e.to_string())?;
    }
    get_by_id(conn, id)
}

fn sleep_with_conn(conn: &Connection) -> Result<SleepReport, String> {
    let mut stmt = conn
        .prepare("SELECT id, content, kind, scope, project, agent_id, conversation_id, tags, strength, half_life_days, access_count, good_outcomes, bad_outcomes, applied_count, pinned, status, superseded_by, source, content_hash, created_at, last_recalled_at, updated_at FROM hm_memories WHERE status IN ('active','confirmed_rule')")
        .map_err(|e| e.to_string())?;
    let rows: Vec<HippoMemory> = stmt
        .query_map([], row_to_mem)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    let now = Utc::now().to_rfc3339();
    let mut decayed = 0usize;
    let mut archived = 0usize;
    let mut promoted_rules = 0usize;
    let mut seen_hashes: HashMap<String, String> = HashMap::new();
    let mut merged_duplicates = 0usize;

    for m in rows {
        if let Some(winner) = seen_hashes.get(&m.content_hash) {
            if winner != &m.id {
                conn.execute(
                    "UPDATE hm_memories SET status = 'superseded', superseded_by = ?2, updated_at = ?3 WHERE id = ?1",
                    params![&m.id, winner, &now],
                )
                .map_err(|e| e.to_string())?;
                merged_duplicates += 1;
                continue;
            }
        } else {
            seen_hashes.insert(m.content_hash.clone(), m.id.clone());
        }

        // Promote repeated lessons/practices/rules into confirmed rules.
        if m.status == "active" && (m.applied_count >= 3 || (m.kind == "rule" && m.good_outcomes >= 2)) {
            conn.execute(
                "UPDATE hm_memories SET status = 'confirmed_rule', updated_at = ?2 WHERE id = ?1",
                params![&m.id, &now],
            )
            .map_err(|e| e.to_string())?;
            promoted_rules += 1;
            continue;
        }

        if m.pinned {
            continue;
        }
        let age = age_days(m.last_recalled_at.as_deref().unwrap_or(&m.updated_at));
        if age >= 1.0 {
            let next_strength = (m.strength * 0.5_f64.powf(age / (m.half_life_days.max(1.0) * 2.0))).max(0.0);
            if next_strength < 0.12 {
                conn.execute(
                    "UPDATE hm_memories SET strength = ?2, status = 'archived', updated_at = ?3 WHERE id = ?1",
                    params![&m.id, next_strength, &now],
                )
                .map_err(|e| e.to_string())?;
                archived += 1;
            } else {
                conn.execute(
                    "UPDATE hm_memories SET strength = ?2, updated_at = ?3 WHERE id = ?1",
                    params![&m.id, next_strength, &now],
                )
                .map_err(|e| e.to_string())?;
                decayed += 1;
            }
        }
    }

    Ok(SleepReport {
        decayed,
        archived,
        promoted_rules,
        merged_duplicates,
    })
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn hippo_remember(app: AppHandle, input: RememberInput) -> Result<HippoMemory, String> {
    let mem = {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        remember_with_conn(&conn, input)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(mem)
}

pub fn hippo_recall(
    query: String,
    agent_id: Option<String>,
    project: Option<String>,
    top_k: Option<usize>,
    include_archived: Option<bool>,
) -> Result<Vec<RecallHit>, String> {
    let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
    let conn = open_db()?;
    recall_with_conn(
        &conn,
        &query,
        agent_id.as_deref(),
        project.as_deref(),
        top_k.unwrap_or(10),
        include_archived.unwrap_or(false),
    )
}

pub fn hippo_outcome(app: AppHandle, id: String, good: bool) -> Result<HippoMemory, String> {
    let mem = {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        outcome_with_conn(&conn, &id, good)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(mem)
}

pub fn hippo_sleep(app: AppHandle) -> Result<SleepReport, String> {
    let rep = {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        sleep_with_conn(&conn)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(rep)
}

pub fn hippo_link_edge(
    app: AppHandle,
    from_id: String,
    to_id: String,
    edge_kind: String,
    note: Option<String>,
) -> Result<CausalEdge, String> {
    let valid = ["causes", "fixes", "contradicts", "supersedes", "depends_on", "relates_to"];
    if !valid.contains(&edge_kind.as_str()) {
        return Err(format!("Unsupported edge_kind '{edge_kind}'. Expected one of: {}", valid.join(", ")));
    }
    let edge = {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO hm_edges (from_id, to_id, edge_kind, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![&from_id, &to_id, &edge_kind, &note, &now],
        )
        .map_err(|e| e.to_string())?;
        CausalEdge {
            id: conn.last_insert_rowid(),
            from_id,
            to_id,
            edge_kind,
            note,
            created_at: now,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(edge)
}

pub fn hippo_list_edges(memory_id: Option<String>) -> Result<Vec<CausalEdge>, String> {
    let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
    let conn = open_db()?;
    let (sql, param) = match memory_id.filter(|s| !s.trim().is_empty()) {
        Some(id) => (
            "SELECT id, from_id, to_id, edge_kind, note, created_at FROM hm_edges WHERE from_id = ?1 OR to_id = ?1 ORDER BY id DESC LIMIT 200",
            Some(id),
        ),
        None => (
            "SELECT id, from_id, to_id, edge_kind, note, created_at FROM hm_edges ORDER BY id DESC LIMIT 200",
            None,
        ),
    };
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let map = |r: &rusqlite::Row<'_>| {
        Ok(CausalEdge {
            id: r.get(0)?,
            from_id: r.get(1)?,
            to_id: r.get(2)?,
            edge_kind: r.get(3)?,
            note: r.get(4)?,
            created_at: r.get(5)?,
        })
    };
    let rows = match param {
        Some(p) => stmt.query_map(params![p], map).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
        None => stmt.query_map([], map).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
    }
    .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn hippo_learn_git(app: AppHandle, repo_path: String, days: Option<u32>) -> Result<usize, String> {
    let root = Path::new(repo_path.trim());
    if !root.is_dir() {
        return Err(format!("Repository does not exist: {repo_path}"));
    }
    let since = format!("{} days ago", days.unwrap_or(30).clamp(1, 365));
    let output = Command::new("git")
        .args(["log", &format!("--since={since}"), "--pretty=format:%h|%s"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git log failed: {e}"))?;
    if !output.status.success() {
        return Err("Not a valid git repository or git log failed".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let project_name = root.file_name().and_then(|n| n.to_str()).map(String::from);
    let mut learned = 0usize;
    {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        for line in text.lines() {
            let Some((sha, subject)) = line.split_once('|') else { continue };
            let low = subject.to_lowercase();
            if low.starts_with("fix") || low.starts_with("revert") || low.contains("hotfix") || low.contains("security") || low.contains("bug") {
                let _ = remember_with_conn(
                    &conn,
                    RememberInput {
                        content: format!("[git {sha}] {subject}"),
                        kind: Some(if low.starts_with("revert") { "error".into() } else { "lesson".into() }),
                        scope: Some("project".into()),
                        project: project_name.clone(),
                        agent_id: None,
                        conversation_id: None,
                        tags: vec!["git-learn".into()],
                        pinned: false,
                        source: Some("git-history".into()),
                        supersedes_id: None,
                    },
                );
                learned += 1;
            }
        }
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(learned)
}

pub fn hippo_question_post(
    app: AppHandle,
    question: String,
    context: Option<String>,
    asked_by: Option<String>,
    project: Option<String>,
) -> Result<BoardQuestion, String> {
    let q = question.trim();
    if q.is_empty() {
        return Err("Question text is required".into());
    }
    let item = {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        let id = format!("q-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let now = Utc::now().to_rfc3339();
        let ctx = context.unwrap_or_default();
        let by = asked_by.unwrap_or_else(|| "agent".into());
        conn.execute(
            "INSERT INTO hm_questions (id, question, context, asked_by, project, status, created_at) VALUES (?1,?2,?3,?4,?5,'open',?6)",
            params![&id, q, &ctx, &by, &project, &now],
        )
        .map_err(|e| e.to_string())?;
        BoardQuestion {
            id,
            question: q.to_string(),
            context: ctx,
            asked_by: by,
            project,
            status: "open".into(),
            answer: None,
            created_at: now,
            resolved_at: None,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(item)
}

pub fn hippo_question_list(status: Option<String>) -> Result<Vec<BoardQuestion>, String> {
    let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
    let conn = open_db()?;
    let (sql, param) = match status.filter(|s| !s.is_empty() && s != "all") {
        Some(st) => (
            "SELECT id, question, context, asked_by, project, status, answer, created_at, resolved_at FROM hm_questions WHERE status = ?1 ORDER BY created_at DESC LIMIT 100",
            Some(st),
        ),
        None => (
            "SELECT id, question, context, asked_by, project, status, answer, created_at, resolved_at FROM hm_questions ORDER BY created_at DESC LIMIT 100",
            None,
        ),
    };
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mapper = |r: &rusqlite::Row<'_>| {
        Ok(BoardQuestion {
            id: r.get(0)?,
            question: r.get(1)?,
            context: r.get(2)?,
            asked_by: r.get(3)?,
            project: r.get(4)?,
            status: r.get(5)?,
            answer: r.get(6)?,
            created_at: r.get(7)?,
            resolved_at: r.get(8)?,
        })
    };
    let rows = match param {
        Some(p) => stmt.query_map(params![p], mapper).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
        None => stmt.query_map([], mapper).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
    }
    .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn hippo_question_resolve(app: AppHandle, id: String, answer: String, dismiss: Option<bool>) -> Result<BoardQuestion, String> {
    let item = {
        let _g = hippo_guard().lock().map_err(|_| "hippo lock poisoned".to_string())?;
        let conn = open_db()?;
        let now = Utc::now().to_rfc3339();
        let st = if dismiss.unwrap_or(false) { "dismissed" } else { "answered" };
        conn.execute(
            "UPDATE hm_questions SET status = ?2, answer = ?3, resolved_at = ?4 WHERE id = ?1",
            params![&id, st, answer.trim(), &now],
        )
        .map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT id, question, context, asked_by, project, status, answer, created_at, resolved_at FROM hm_questions WHERE id = ?1",
            params![&id],
            |r| {
                Ok(BoardQuestion {
                    id: r.get(0)?,
                    question: r.get(1)?,
                    context: r.get(2)?,
                    asked_by: r.get(3)?,
                    project: r.get(4)?,
                    status: r.get(5)?,
                    answer: r.get(6)?,
                    created_at: r.get(7)?,
                    resolved_at: r.get(8)?,
                })
            },
        )
        .map_err(|e| e.to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_reinforces_explains_and_promotes_rules() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db_at(&dir.path().join("hm.db")).unwrap();

        let m1 = remember_with_conn(
            &conn,
            RememberInput {
                content: "Always run cargo test before committing".into(),
                kind: None,
                scope: None,
                project: Some("hivedock".into()),
                agent_id: Some("claude".into()),
                conversation_id: None,
                tags: vec!["rust".into(), "ci".into()],
                pinned: false,
                source: None,
                supersedes_id: None,
            },
        )
        .unwrap();
        assert_eq!(m1.kind, "rule");

        // Repeat twice -> promoted to confirmed_rule
        let _ = remember_with_conn(&conn, RememberInput { content: m1.content.clone(), kind: None, scope: None, project: Some("hivedock".into()), agent_id: Some("claude".into()), conversation_id: None, tags: vec![], pinned: false, source: None, supersedes_id: None }).unwrap();
        let m3 = remember_with_conn(&conn, RememberInput { content: m1.content.clone(), kind: None, scope: None, project: Some("hivedock".into()), agent_id: Some("claude".into()), conversation_id: None, tags: vec![], pinned: false, source: None, supersedes_id: None }).unwrap();
        assert_eq!(m3.status, "confirmed_rule");

        let hits = recall_with_conn(&conn, "cargo test", Some("claude"), Some("hivedock"), 5, false).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].why.contains("confirmed rule"));

        let bad = outcome_with_conn(&conn, &m3.id, false).unwrap();
        assert_eq!(bad.bad_outcomes, 1);
        assert!(bad.strength < m3.strength);
    }
}
