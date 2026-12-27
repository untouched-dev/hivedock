//! Unified Workspace Board, Multiplayer Pods, Action Approvals & Event Log.
//!
//! Zero `rusqlite`: persisted natively in Agora PostgreSQL (`hd_projects`,
//! `hd_issue_sequences`, `hd_issues`, `hd_templates`, `hd_pods`,
//! `hd_pod_messages`, `hd_approvals`, `hd_events`) when Agora is connected,
//! or an in-memory store for offline unit tests.

use crate::agora::{block_on_agora, AgoraHub, PgInt};
use crate::auth::sha256_hex;
use crate::events;
use crate::web_runtime::{AppHandle, Emitter};
use chrono::{Duration as ChronoDuration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "workspace-updated";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsProject {
    pub id: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub next_seq: i64,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsIssue {
    pub id: String,
    pub project_id: String,
    pub key: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: String,
    pub issue_type: String,
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub cycle_id: Option<String>,
    pub parent_id: Option<String>,
    pub due_date: Option<String>,
    pub sandbox_mode: String,
    pub branch_name: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateIssueInput {
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_todo")]
    pub status: String,
    #[serde(default = "default_medium")]
    pub priority: String,
    #[serde(default = "default_task_type")]
    pub issue_type: String,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub cycle_id: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default = "default_dir")]
    pub sandbox_mode: String,
}

fn default_todo() -> String { "todo".into() }
fn default_medium() -> String { "medium".into() }
fn default_task_type() -> String { "task".into() }
fn default_dir() -> String { "directory".into() }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsCycle {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub status: String,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsTaskTemplate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub prompt_template: String,
    pub default_agent: String,
    pub sandbox_mode: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsPod {
    pub id: String,
    pub name: String,
    pub topic: String,
    pub members: Vec<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsMessage {
    pub id: String,
    pub pod_id: String,
    pub author: String,
    pub body: String,
    pub mentions: Vec<String>,
    pub claimed_by: Option<String>,
    pub card_kind: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsApproval {
    pub id: String,
    pub action: String,
    pub requested_by: String,
    pub risk: String,
    pub payload_summary: String,
    pub params_sha256: String,
    pub target: String,
    pub expires_at: String,
    pub status: String,
    pub decided_at: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsEvent {
    pub seq: i64,
    pub kind: String,
    pub entity_id: String,
    pub payload_json: String,
    pub created_at: String,
}

// ── In-memory fallback (pure offline unit tests, zero SQLite) ────────────────

struct MemState {
    projects: Vec<WsProject>,
    issues: Vec<WsIssue>,
    templates: Vec<WsTaskTemplate>,
    pods: Vec<WsPod>,
    messages: Vec<WsMessage>,
    approvals: Vec<WsApproval>,
    events: Vec<WsEvent>,
    seq: i64,
}

fn default_templates() -> Vec<WsTaskTemplate> {
    vec![
        WsTaskTemplate {
            id: "tpl-bugfix".into(),
            name: "Bugfix".into(),
            description: "Reproduce, fix, add regression test, verify.".into(),
            prompt_template: "Reproduce and fix the following bug. Add a regression test and run the test suite:\n\n{{PROMPT}}".into(),
            default_agent: "claude".into(),
            sandbox_mode: "worktree".into(),
        },
        WsTaskTemplate {
            id: "tpl-feature".into(),
            name: "Feature".into(),
            description: "Implement feature matching repository conventions.".into(),
            prompt_template: "Implement the following feature cleanly following existing conventions and verify with tests:\n\n{{PROMPT}}".into(),
            default_agent: "claude".into(),
            sandbox_mode: "worktree".into(),
        },
        WsTaskTemplate {
            id: "tpl-review".into(),
            name: "Code Review".into(),
            description: "Review diff for correctness, security, and edge cases.".into(),
            prompt_template: "Review the following change carefully for bugs, security risks, and missing tests:\n\n{{PROMPT}}".into(),
            default_agent: "codex".into(),
            sandbox_mode: "directory".into(),
        },
        WsTaskTemplate {
            id: "tpl-docs".into(),
            name: "Docs & AOCI".into(),
            description: "Update Markdown documentation and AOCI index.".into(),
            prompt_template: "Update documentation and AOCI FRAS entries for:\n\n{{PROMPT}}".into(),
            default_agent: "claude".into(),
            sandbox_mode: "worktree".into(),
        },
    ]
}

fn mem_store() -> &'static Mutex<MemState> {
    static S: OnceLock<Mutex<MemState>> = OnceLock::new();
    S.get_or_init(|| {
        let now = Utc::now().to_rfc3339();
        Mutex::new(MemState {
            projects: vec![WsProject {
                id: "proj-hive".into(),
                key: "HIVE".into(),
                name: "HiveDock Core".into(),
                description: "Default workspace for issues, agent tasks, and verification".into(),
                next_seq: 1,
                created_at: now.clone(),
            }],
            issues: vec![],
            templates: default_templates(),
            pods: vec![WsPod {
                id: "pod-general".into(),
                name: "general".into(),
                topic: "Team & connected agents collaboration room".into(),
                members: vec!["admin".into(), "@claude".into(), "@codex".into()],
                created_at: now,
            }],
            messages: vec![],
            approvals: vec![],
            events: vec![],
            seq: 1,
        })
    })
}

fn parse_mentions(body: &str) -> Vec<String> {
    let re = Regex::new(r"@([A-Za-z0-9_-]+)").unwrap();
    let mut out = Vec::new();
    for cap in re.captures_iter(body) {
        let m = format!("@{}", &cap[1].to_lowercase());
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

fn ensure_defaults_pg(hub: &AgoraHub) {
    let now = Utc::now().to_rfc3339();
    let _ = block_on_agora(hub.pg.execute(
        "INSERT INTO hd_projects (id, key_prefix, name, description, owner_id, created_at)
         VALUES ('proj-hive','HIVE','HiveDock Core','Default workspace','system',$1) ON CONFLICT DO NOTHING",
        &[&now],
    ));
    let _ = block_on_agora(hub.pg.execute(
        "INSERT INTO hd_issue_sequences (project_id, next_seq) VALUES ('proj-hive', 1) ON CONFLICT DO NOTHING",
        &[],
    ));
    let _ = block_on_agora(hub.pg.execute(
        "INSERT INTO hd_pods (id, project_id, name, topic, members_json, created_at)
         VALUES ('pod-general','proj-hive','general','Team & connected agents collaboration room','[\"admin\",\"@claude\",\"@codex\"]',$1) ON CONFLICT DO NOTHING",
        &[&now],
    ));
    for tpl in default_templates() {
        let meta = serde_json::to_string(&vec![tpl.default_agent, tpl.sandbox_mode]).unwrap_or_else(|_| "[]".into());
        let _ = block_on_agora(hub.pg.execute(
            "INSERT INTO hd_templates (id, project_id, name, prompt_template, default_labels_json, created_at)
             VALUES ($1,'proj-hive',$2,$3,$4,$5) ON CONFLICT DO NOTHING",
            &[&tpl.id, &tpl.name, &tpl.prompt_template, &meta, &now],
        ));
    }
}

fn row_to_issue_pg(r: &tokio_postgres::Row) -> WsIssue {
    let labels: Vec<String> = serde_json::from_str(&r.get::<_, String>(9)).unwrap_or_default();
    let key: String = r.get(2);
    WsIssue {
        id: r.get(0),
        project_id: r.get(1),
        branch_name: Some(format!("hive/{}", key.to_lowercase())),
        key,
        title: r.get(3),
        description: r.get(4),
        status: r.get(5),
        priority: r.get(6),
        issue_type: r.get(7),
        assignee: r.get(8),
        labels,
        cycle_id: r.get(10),
        parent_id: r.get(11),
        due_date: r.get(12),
        sandbox_mode: r.get(13),
        created_at: r.get(14),
        updated_at: r.get(15),
    }
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn ws_projects_list() -> Result<Vec<WsProject>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        ensure_defaults_pg(hub);
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, key_prefix, name, description, created_at FROM hd_projects ORDER BY created_at ASC",
            &[],
        ))?;
        let seq_rows = block_on_agora(hub.pg.query(
            "SELECT project_id, next_seq FROM hd_issue_sequences",
            &[],
        ))
        .unwrap_or_default();
        let seqs: HashMap<String, i64> = seq_rows
            .into_iter()
            .map(|r| (r.get::<_, String>(0), r.get::<_, PgInt>(1).0))
            .collect();
        return Ok(rows
            .into_iter()
            .map(|r| {
                let id: String = r.get(0);
                WsProject {
                    next_seq: *seqs.get(&id).unwrap_or(&1),
                    id,
                    key: r.get(1),
                    name: r.get(2),
                    description: r.get(3),
                    created_at: r.get(4),
                }
            })
            .collect());
    }
    Ok(mem_store().lock().map_err(|_| "lock poisoned")?.projects.clone())
}

pub fn ws_project_create(
    app: AppHandle,
    key: String,
    name: String,
    description: Option<String>,
) -> Result<WsProject, String> {
    let k = key.trim().to_uppercase();
    if k.is_empty() || name.trim().is_empty() {
        return Err("Project key and name are required".into());
    }
    let id = format!("proj-{}", k.to_lowercase());
    let now = Utc::now().to_rfc3339();
    let desc = description.unwrap_or_default();
    let proj = WsProject {
        id: id.clone(),
        key: k.clone(),
        name: name.trim().to_string(),
        description: desc.clone(),
        next_seq: 1,
        created_at: now.clone(),
    };

    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_projects (id, key_prefix, name, description, owner_id, created_at)
             VALUES ($1,$2,$3,$4,'admin',$5)",
            &[&id, &k, &proj.name, &desc, &now],
        ))?;
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_issue_sequences (project_id, next_seq) VALUES ($1, 1) ON CONFLICT DO NOTHING",
            &[&id],
        ))?;
        events::emit_durable_best_effort("workspace", "project.created", "admin", Some(&id), json!({ "key": k, "name": proj.name }));
    } else {
        let mut s = mem_store().lock().map_err(|_| "lock poisoned")?;
        s.projects.push(proj.clone());
        let seq = s.seq;
        s.seq += 1;
        s.events.push(WsEvent { seq, kind: "project.created".into(), entity_id: id, payload_json: json!({ "key": k }).to_string(), created_at: now });
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(proj)
}

pub fn ws_issues_list(project_id: Option<String>, status: Option<String>) -> Result<Vec<WsIssue>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, project_id, issue_key, title, description, status, priority, issue_type, assignee, labels_json, cycle_id, parent_id, due_date, sandbox_mode, created_at, updated_at
             FROM hd_issues ORDER BY updated_at DESC LIMIT 300",
            &[],
        ))?;
        let pid_f = project_id.filter(|s| !s.is_empty() && s != "all");
        let st_f = status.filter(|s| !s.is_empty() && s != "all");
        return Ok(rows
            .iter()
            .map(row_to_issue_pg)
            .filter(|i| pid_f.as_deref().map_or(true, |p| i.project_id == p))
            .filter(|i| st_f.as_deref().map_or(true, |st| i.status == st))
            .collect());
    }
    let s = mem_store().lock().map_err(|_| "lock poisoned")?;
    let pid_f = project_id.filter(|x| !x.is_empty() && x != "all");
    let st_f = status.filter(|x| !x.is_empty() && x != "all");
    Ok(s.issues
        .iter()
        .filter(|i| pid_f.as_deref().map_or(true, |p| i.project_id == p))
        .filter(|i| st_f.as_deref().map_or(true, |st| i.status == st))
        .cloned()
        .collect())
}

pub fn ws_issue_create(app: AppHandle, input: CreateIssueInput) -> Result<WsIssue, String> {
    if input.title.trim().is_empty() {
        return Err("Issue title is required".into());
    }
    let id = format!("iss-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let now = Utc::now().to_rfc3339();
    let labels_json = serde_json::to_string(&input.labels).unwrap_or_else(|_| "[]".into());

    let issue = if let Some(hub) = AgoraHub::try_global() {
        ensure_defaults_pg(hub);
        let prow = block_on_agora(hub.pg.query_opt(
            "SELECT key_prefix FROM hd_projects WHERE id = $1",
            &[&input.project_id],
        ))?
        .ok_or_else(|| format!("Project '{}' not found", input.project_id))?;
        let pkey: String = prow.get(0);

        // Atomic CAS sequence allocation (no SKIP LOCKED needed).
        let mut allocated = None;
        for _ in 0..8 {
            let srow = block_on_agora(hub.pg.query_opt(
                "SELECT next_seq FROM hd_issue_sequences WHERE project_id = $1",
                &[&input.project_id],
            ))?;
            let cur = match srow {
                Some(r) => r.get::<_, PgInt>(0).0,
                None => {
                    let _ = block_on_agora(hub.pg.execute(
                        "INSERT INTO hd_issue_sequences (project_id, next_seq) VALUES ($1, 1) ON CONFLICT DO NOTHING",
                        &[&input.project_id],
                    ));
                    1
                }
            };
            let cur_p = PgInt(cur);
            let nxt_p = PgInt(cur + 1);
            let n = block_on_agora(hub.pg.execute(
                "UPDATE hd_issue_sequences SET next_seq = $1 WHERE project_id = $2 AND next_seq = $3",
                &[&nxt_p, &input.project_id, &cur_p],
            ))?;
            if n == 1 {
                allocated = Some(cur);
                break;
            }
        }
        let seq = allocated.ok_or_else(|| "Sequence allocation contention".to_string())?;
        let key = format!("{pkey}-{seq}");
        let branch = format!("hive/{}", key.to_lowercase());
        let title = input.title.trim().to_string();
        let desc = input.description.trim().to_string();

        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_issues (id, project_id, issue_key, title, description, status, priority, issue_type, assignee, parent_id, cycle_id, initiative_id, labels_json, custom_fields_json, worklog_minutes, sandbox_mode, due_date, position, created_at, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,NULL,$12,'{}',0,$13,$14,0,$15,$16)",
            &[
                &id, &input.project_id, &key, &title, &desc, &input.status, &input.priority,
                &input.issue_type, &input.assignee, &input.parent_id, &input.cycle_id,
                &labels_json, &input.sandbox_mode, &input.due_date, &now, &now,
            ],
        ))?;
        events::emit_durable_best_effort("workspace", "issue.created", "admin", Some(&input.project_id), json!({ "id": id, "key": key }));
        WsIssue {
            id,
            project_id: input.project_id,
            key,
            title,
            description: desc,
            status: input.status,
            priority: input.priority,
            issue_type: input.issue_type,
            assignee: input.assignee,
            labels: input.labels,
            cycle_id: input.cycle_id,
            parent_id: input.parent_id,
            due_date: input.due_date,
            sandbox_mode: input.sandbox_mode,
            branch_name: Some(branch),
            created_at: now.clone(),
            updated_at: now,
        }
    } else {
        let mut s = mem_store().lock().map_err(|_| "lock poisoned")?;
        let p = s
            .projects
            .iter_mut()
            .find(|p| p.id == input.project_id)
            .ok_or_else(|| format!("Project '{}' not found", input.project_id))?;
        let key = format!("{}-{}", p.key, p.next_seq);
        p.next_seq += 1;
        let iss = WsIssue {
            id: id.clone(),
            project_id: input.project_id,
            branch_name: Some(format!("hive/{}", key.to_lowercase())),
            key: key.clone(),
            title: input.title.trim().to_string(),
            description: input.description.trim().to_string(),
            status: input.status,
            priority: input.priority,
            issue_type: input.issue_type,
            assignee: input.assignee,
            labels: input.labels,
            cycle_id: input.cycle_id,
            parent_id: input.parent_id,
            due_date: input.due_date,
            sandbox_mode: input.sandbox_mode,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        s.issues.push(iss.clone());
        let seq = s.seq;
        s.seq += 1;
        s.events.push(WsEvent { seq, kind: "issue.created".into(), entity_id: id, payload_json: json!({ "key": key }).to_string(), created_at: now });
        iss
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(issue)
}

pub fn ws_issue_update_status(
    app: AppHandle,
    id: String,
    status: String,
    assignee: Option<String>,
) -> Result<WsIssue, String> {
    let now = Utc::now().to_rfc3339();
    let issue = if let Some(hub) = AgoraHub::try_global() {
        if let Some(ref a) = assignee {
            block_on_agora(hub.pg.execute(
                "UPDATE hd_issues SET status = $1, assignee = $2, updated_at = $3 WHERE id = $4",
                &[&status, a, &now, &id],
            ))?;
        } else {
            block_on_agora(hub.pg.execute(
                "UPDATE hd_issues SET status = $1, updated_at = $2 WHERE id = $3",
                &[&status, &now, &id],
            ))?;
        }
        let row = block_on_agora(hub.pg.query_opt(
            "SELECT id, project_id, issue_key, title, description, status, priority, issue_type, assignee, labels_json, cycle_id, parent_id, due_date, sandbox_mode, created_at, updated_at
             FROM hd_issues WHERE id = $1",
            &[&id],
        ))?
        .ok_or_else(|| "Issue not found".to_string())?;
        events::emit_durable_best_effort("workspace", "issue.moved", "admin", None, json!({ "id": id, "status": status }));
        row_to_issue_pg(&row)
    } else {
        let mut s = mem_store().lock().map_err(|_| "lock poisoned")?;
        let iss = s
            .issues
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or_else(|| "Issue not found".to_string())?;
        iss.status = status;
        if let Some(a) = assignee {
            iss.assignee = Some(a);
        }
        iss.updated_at = now;
        iss.clone()
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(issue)
}

pub fn ws_templates_list() -> Result<Vec<WsTaskTemplate>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        ensure_defaults_pg(hub);
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, name, prompt_template, default_labels_json FROM hd_templates ORDER BY name",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| {
                let meta: Vec<String> = serde_json::from_str(&r.get::<_, String>(3)).unwrap_or_default();
                WsTaskTemplate {
                    id: r.get(0),
                    name: r.get(1),
                    description: String::new(),
                    prompt_template: r.get(2),
                    default_agent: meta.first().cloned().unwrap_or_else(|| "claude".into()),
                    sandbox_mode: meta.get(1).cloned().unwrap_or_else(|| "worktree".into()),
                }
            })
            .collect());
    }
    Ok(mem_store().lock().map_err(|_| "lock poisoned")?.templates.clone())
}

pub fn ws_pod_create(
    app: AppHandle,
    name: String,
    topic: Option<String>,
    members: Option<Vec<String>>,
) -> Result<WsPod, String> {
    let raw = name.trim().trim_start_matches('#').to_lowercase();
    let slug: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if slug.is_empty() || slug.len() > 48 {
        return Err("Pod name must contain 1–48 alphanumeric characters.".into());
    }
    let id = format!("pod-{slug}");
    let topic = topic
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Team & connected agents collaboration room".into());
    let members = members
        .map(|m| {
            m.into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| {
            vec![
                "admin".into(),
                "@claude".into(),
                "@codex".into(),
                "@gemini".into(),
                "@opencode".into(),
            ]
        });
    let members_json = serde_json::to_string(&members).unwrap_or_else(|_| "[]".into());
    let now = Utc::now().to_rfc3339();
    let pod = WsPod {
        id: id.clone(),
        name: slug.clone(),
        topic: topic.clone(),
        members: members.clone(),
        created_at: now.clone(),
    };
    if let Some(hub) = AgoraHub::try_global() {
        ensure_defaults_pg(hub);
        let exists = block_on_agora(hub.pg.query_opt(
            "SELECT id FROM hd_pods WHERE id = $1 LIMIT 1",
            &[&id],
        ))?;
        let final_id = if exists.is_some() {
            format!("pod-{slug}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6])
        } else {
            id.clone()
        };
        let final_name = if final_id == id {
            slug.clone()
        } else {
            final_id.trim_start_matches("pod-").to_string()
        };
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_pods (id, name, topic, members_json, created_at) VALUES ($1,$2,$3,$4,$5)",
            &[&final_id, &final_name, &topic, &members_json, &now],
        ))?;
        events::emit_durable_best_effort("pods", "pod.created", "admin", None, json!({ "id": final_id, "name": final_name }));
        let _ = app.emit(UPDATED_EVENT, ());
        return Ok(WsPod {
            id: final_id,
            name: final_name,
            topic,
            members,
            created_at: now,
        });
    }
    let mut s = mem_store().lock().map_err(|_| "lock poisoned")?;
    let mut final_pod = pod;
    if s.pods.iter().any(|p| p.id == final_pod.id) {
        final_pod.id = format!("pod-{slug}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
        final_pod.name = final_pod.id.trim_start_matches("pod-").to_string();
    }
    s.pods.push(final_pod.clone());
    drop(s);
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(final_pod)
}

pub fn ws_pods_list() -> Result<Vec<WsPod>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        ensure_defaults_pg(hub);
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, name, topic, members_json, created_at FROM hd_pods ORDER BY created_at ASC",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| WsPod {
                id: r.get(0),
                name: r.get(1),
                topic: r.get(2),
                members: serde_json::from_str(&r.get::<_, String>(3)).unwrap_or_default(),
                created_at: r.get(4),
            })
            .collect());
    }
    Ok(mem_store().lock().map_err(|_| "lock poisoned")?.pods.clone())
}

pub fn ws_pod_messages(pod_id: String, since_id: Option<String>) -> Result<Vec<WsMessage>, String> {
    let rows = if let Some(hub) = AgoraHub::try_global() {
        let qrows = block_on_agora(hub.pg.query(
            "SELECT id, pod_id, author, body, mentions_json, claimed_by, card_kind, created_at
             FROM hd_pod_messages WHERE pod_id = $1 ORDER BY seq ASC LIMIT 200",
            &[&pod_id],
        ))?;
        qrows
            .into_iter()
            .map(|r| WsMessage {
                id: r.get(0),
                pod_id: r.get(1),
                author: r.get(2),
                body: r.get(3),
                mentions: serde_json::from_str(&r.get::<_, String>(4)).unwrap_or_default(),
                claimed_by: r.get(5),
                card_kind: r.get(6),
                created_at: r.get(7),
            })
            .collect::<Vec<_>>()
    } else {
        mem_store()
            .lock()
            .map_err(|_| "lock poisoned")?
            .messages
            .iter()
            .filter(|m| m.pod_id == pod_id)
            .cloned()
            .collect()
    };
    if let Some(after) = since_id.filter(|s| !s.is_empty()) {
        if let Some(pos) = rows.iter().position(|m| m.id == after) {
            return Ok(rows[pos + 1..].to_vec());
        }
    }
    Ok(rows)
}

pub fn ws_pod_post(
    app: AppHandle,
    pod_id: String,
    author: String,
    body: String,
    card_kind: Option<String>,
) -> Result<WsMessage, String> {
    if body.trim().is_empty() {
        return Err("Message body cannot be empty".into());
    }
    let id = format!("msg-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let mentions = parse_mentions(&body);
    let mentions_json = serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".into());
    let now = Utc::now().to_rfc3339();
    let msg = WsMessage {
        id: id.clone(),
        pod_id: pod_id.clone(),
        author: author.trim().to_string(),
        body: body.trim().to_string(),
        mentions: mentions.clone(),
        claimed_by: None,
        card_kind: card_kind.clone(),
        created_at: now.clone(),
    };

    if let Some(hub) = AgoraHub::try_global() {
        let seq = PgInt(block_on_agora(hub.pg.next_event_seq())?);
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_pod_messages (id, pod_id, seq, author, body, mentions_json, card_kind, claimed_by, claimed_at, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,NULL,NULL,$8)",
            &[&id, &pod_id, &seq, &msg.author, &msg.body, &mentions_json, &card_kind, &now],
        ))?;
        events::emit_durable_best_effort("pods", "pod.message", &msg.author, None, json!({ "id": id, "pod_id": pod_id, "mentions": mentions }));
    } else {
        mem_store().lock().map_err(|_| "lock poisoned")?.messages.push(msg.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(msg)
}

/// Atomic compare-and-swap claim on a pod message.
/// Pass `Some(agent)` to claim, `None` to release.
/// Guarantees two concurrent agents can NEVER claim the same message.
pub fn ws_pod_claim(app: AppHandle, message_id: String, agent: Option<String>) -> Result<bool, String> {
    let ok = if let Some(hub) = AgoraHub::try_global() {
        let now = Utc::now().to_rfc3339();
        let n = match agent {
            Some(ref a) => block_on_agora(hub.pg.execute(
                "UPDATE hd_pod_messages SET claimed_by = $1, claimed_at = $2 WHERE id = $3 AND claimed_by IS NULL",
                &[a, &now, &message_id],
            ))?,
            None => block_on_agora(hub.pg.execute(
                "UPDATE hd_pod_messages SET claimed_by = NULL, claimed_at = NULL WHERE id = $1 AND claimed_by IS NOT NULL",
                &[&message_id],
            ))?,
        };
        if n == 1 {
            events::emit_durable_best_effort("pods", "pod.claimed", agent.as_deref().unwrap_or("release"), None, json!({ "message_id": message_id, "agent": agent }));
        }
        n == 1
    } else {
        let mut s = mem_store().lock().map_err(|_| "lock poisoned")?;
        if let Some(m) = s.messages.iter_mut().find(|x| x.id == message_id) {
            match (&m.claimed_by, agent) {
                (None, Some(a)) => { m.claimed_by = Some(a); true }
                (Some(_), None) => { m.claimed_by = None; true }
                _ => false,
            }
        } else {
            false
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(ok)
}

pub fn ws_pod_release_claim(app: AppHandle, message_id: String) -> Result<bool, String> {
    ws_pod_claim(app, message_id, None)
}

pub fn ws_pod_catch_up(pod_id: String, since_id: Option<String>) -> Result<Vec<WsMessage>, String> {
    ws_pod_messages(pod_id, since_id)
}

/// Create an approval request bound to exact action, parameter SHA-256, target & expiry.
pub fn ws_approval_create(
    app: AppHandle,
    action: String,
    requested_by: String,
    risk: String,
    target: String,
    params_json: String,
    ttl_minutes: i64,
) -> Result<WsApproval, String> {
    let id = format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let now = Utc::now();
    let created_at = now.to_rfc3339();
    let expires_at = (now + ChronoDuration::minutes(ttl_minutes.clamp(1, 1440))).to_rfc3339();
    let params_sha256 = sha256_hex(&params_json);
    let apr = WsApproval {
        id: id.clone(),
        action: action.clone(),
        requested_by: requested_by.clone(),
        risk: risk.clone(),
        payload_summary: params_json.chars().take(180).collect(),
        params_sha256: params_sha256.clone(),
        target: target.clone(),
        expires_at: expires_at.clone(),
        status: "pending".into(),
        decided_at: None,
        created_at: created_at.clone(),
    };
    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_approvals (id, project_id, action, params_json, params_sha256, target, requested_by, risk_level, status, decided_by, decided_at, expires_at, created_at)
             VALUES ($1,NULL,$2,$3,$4,$5,$6,$7,'pending',NULL,NULL,$8,$9)",
            &[&id, &action, &params_json, &params_sha256, &target, &requested_by, &risk, &expires_at, &created_at],
        ))?;
    } else {
        mem_store().lock().map_err(|_| "lock poisoned")?.approvals.push(apr.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(apr)
}

pub fn ws_approvals_list(status: Option<String>) -> Result<Vec<WsApproval>, String> {
    let st_f = status.filter(|s| !s.is_empty() && s != "all");
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, action, requested_by, risk_level, params_json, params_sha256, target, expires_at, status, decided_at, created_at
             FROM hd_approvals ORDER BY created_at DESC LIMIT 100",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| {
                let pjson: String = r.get(4);
                WsApproval {
                    id: r.get(0),
                    action: r.get(1),
                    requested_by: r.get(2),
                    risk: r.get(3),
                    payload_summary: pjson.chars().take(180).collect(),
                    params_sha256: r.get(5),
                    target: r.get(6),
                    expires_at: r.get(7),
                    status: r.get(8),
                    decided_at: r.get(9),
                    created_at: r.get(10),
                }
            })
            .filter(|a| st_f.as_deref().map_or(true, |st| a.status == st))
            .collect());
    }
    Ok(mem_store()
        .lock()
        .map_err(|_| "lock poisoned")?
        .approvals
        .iter()
        .filter(|a| st_f.as_deref().map_or(true, |st| a.status == st))
        .cloned()
        .collect())
}

pub fn ws_approval_resolve(app: AppHandle, id: String, approve: bool) -> Result<WsApproval, String> {
    let now = Utc::now();
    let now_s = now.to_rfc3339();
    let st = if approve { "approved" } else { "rejected" };
    let out = if let Some(hub) = AgoraHub::try_global() {
        let row = block_on_agora(hub.pg.query_opt(
            "SELECT id, action, requested_by, risk_level, params_json, params_sha256, target, expires_at, status
             FROM hd_approvals WHERE id = $1",
            &[&id],
        ))?
        .ok_or_else(|| "Approval not found".to_string())?;
        let exp: String = row.get(7);
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&exp) {
            if dt.timestamp() < now.timestamp() {
                return Err("Approval has expired; request a new approval".into());
            }
        }
        let n = block_on_agora(hub.pg.execute(
            "UPDATE hd_approvals SET status = $1, decided_by = 'admin', decided_at = $2 WHERE id = $3 AND status = 'pending'",
            &[&st, &now_s, &id],
        ))?;
        if n == 0 {
            return Err("Approval already decided".into());
        }
        events::emit_durable_best_effort("approvals", "approval.resolved", "admin", None, json!({ "id": id, "status": st }));
        let pjson: String = row.get(4);
        WsApproval {
            id: row.get(0),
            action: row.get(1),
            requested_by: row.get(2),
            risk: row.get(3),
            payload_summary: pjson.chars().take(180).collect(),
            params_sha256: row.get(5),
            target: row.get(6),
            expires_at: exp,
            status: st.into(),
            decided_at: Some(now_s),
            created_at: String::new(),
        }
    } else {
        let mut s = mem_store().lock().map_err(|_| "lock poisoned")?;
        let a = s
            .approvals
            .iter_mut()
            .find(|x| x.id == id)
            .ok_or_else(|| "Approval not found".to_string())?;
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&a.expires_at) {
            if dt.timestamp() < now.timestamp() {
                return Err("Approval has expired; request a new approval".into());
            }
        }
        a.status = st.into();
        a.decided_at = Some(now_s);
        a.clone()
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(out)
}

pub fn ws_events_since(since_seq: Option<i64>, limit: Option<usize>) -> Result<Vec<WsEvent>, String> {
    let seq = since_seq.unwrap_or(0);
    let lim = limit.unwrap_or(100).clamp(1, 500) as i64;
    if let Some(hub) = AgoraHub::try_global() {
        let p_seq = PgInt(seq);
        let p_lim = PgInt(lim);
        let rows = block_on_agora(hub.pg.query(
            "SELECT seq, event_type, actor_id, payload_json, created_at FROM hd_events WHERE seq > $1 ORDER BY seq ASC LIMIT $2",
            &[&p_seq, &p_lim],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| WsEvent {
                seq: r.get::<_, PgInt>(0).0,
                kind: r.get(1),
                entity_id: r.get(2),
                payload_json: r.get(3),
                created_at: r.get(4),
            })
            .collect());
    }
    Ok(mem_store()
        .lock()
        .map_err(|_| "lock poisoned")?
        .events
        .iter()
        .filter(|e| e.seq > seq)
        .take(lim as usize)
        .cloned()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_claims_and_templates_work() {
        assert_eq!(ws_templates_list().unwrap().len(), 4);
        assert_eq!(parse_mentions("Hey @Claude and @Codex please check @claude"), vec!["@claude", "@codex"]);
        let app = AppHandle::new();
        let pod = ws_pod_create(app.clone(), "Release Room".into(), Some("Ship v2".into()), None).unwrap();
        assert!(pod.id.starts_with("pod-release-room"));
        assert!(ws_pods_list().unwrap().iter().any(|p| p.id == pod.id));
        let m = ws_pod_post(app.clone(), "pod-general".into(), "admin".into(), "Check @claude".into(), None).unwrap();
        assert!(ws_pod_claim(app.clone(), m.id.clone(), Some("claude".into())).unwrap());
        assert!(!ws_pod_claim(app.clone(), m.id.clone(), Some("codex".into())).unwrap(), "double claim denied");
        assert!(ws_pod_release_claim(app, m.id).unwrap());
    }
}
