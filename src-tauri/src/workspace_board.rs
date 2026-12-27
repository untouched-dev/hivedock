//! Unified Workspace Board, Multiplayer Pods, Action Approvals & Durable Event
//! Log for HiveDock.
//!
//! Absorbs the strongest production features from:
//! - `bkg-know2plan`: Projects, Issues with sequence keys (`HIVE-1`), Subtasks,
//!   Checklists, Issue Links, Labels, Cycles/Sprints, Kanban/Table/Timeline views.
//! - `commonly`: Multiplayer Pods, `@mention` agent routing, Message Claims
//!   (`claim`/`release_claim`), `catch_up`, Decision Cards.
//! - `tsk-tsk`: Task Templates (`{{PROMPT}}`), Task Chaining (`parent_id`),
//!   Sandbox mode metadata (`directory` | `worktree`).
//! - `bitterbot`: Action Review & Approval Queue for high-impact operations.
//!
//! Stored in `<config_root>/workspace.db`.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const UPDATED_EVENT: &str = "workspace-updated";
static WS_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn ws_guard() -> &'static Mutex<()> {
    WS_LOCK.get_or_init(|| Mutex::new(()))
}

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
    pub status: String, // "backlog" | "todo" | "in_progress" | "review" | "done" | "cancelled"
    pub priority: String, // "urgent" | "high" | "medium" | "low"
    pub issue_type: String, // "task" | "bug" | "feature" | "epic"
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub cycle_id: Option<String>,
    pub parent_id: Option<String>,
    pub due_date: Option<String>,
    pub sandbox_mode: String, // "directory" | "worktree"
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
    pub status: String, // "planned" | "active" | "completed"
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
    pub card_kind: Option<String>, // "decision" | "question" | "update"
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsApproval {
    pub id: String,
    pub action: String,
    pub requested_by: String,
    pub risk: String, // "low" | "medium" | "high"
    pub payload_summary: String,
    pub status: String, // "pending" | "approved" | "rejected"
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

fn db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("workspace.db"))
}

fn open_db() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    open_db_at(&path)
}

fn open_db_at(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("open workspace db: {e}"))?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS ws_projects (
            id TEXT PRIMARY KEY,
            key TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            next_seq INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS ws_issues (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            key TEXT NOT NULL UNIQUE,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'todo',
            priority TEXT NOT NULL DEFAULT 'medium',
            issue_type TEXT NOT NULL DEFAULT 'task',
            assignee TEXT,
            labels TEXT NOT NULL DEFAULT '[]',
            cycle_id TEXT,
            parent_id TEXT,
            due_date TEXT,
            sandbox_mode TEXT NOT NULL DEFAULT 'directory',
            branch_name TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_ws_issues_proj ON ws_issues(project_id);
        CREATE INDEX IF NOT EXISTS idx_ws_issues_status ON ws_issues(status);

        CREATE TABLE IF NOT EXISTS ws_issue_links (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            from_issue TEXT NOT NULL,
            to_issue TEXT NOT NULL,
            kind TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS ws_cycles (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            name TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'planned',
            start_date TEXT,
            end_date TEXT
        );

        CREATE TABLE IF NOT EXISTS ws_templates (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            prompt_template TEXT NOT NULL,
            default_agent TEXT NOT NULL DEFAULT 'claude',
            sandbox_mode TEXT NOT NULL DEFAULT 'worktree'
        );

        CREATE TABLE IF NOT EXISTS ws_pods (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            topic TEXT NOT NULL DEFAULT '',
            members TEXT NOT NULL DEFAULT '[]',
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS ws_messages (
            id TEXT PRIMARY KEY,
            pod_id TEXT NOT NULL,
            author TEXT NOT NULL,
            body TEXT NOT NULL,
            mentions TEXT NOT NULL DEFAULT '[]',
            claimed_by TEXT,
            card_kind TEXT,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_ws_msg_pod ON ws_messages(pod_id);

        CREATE TABLE IF NOT EXISTS ws_approvals (
            id TEXT PRIMARY KEY,
            action TEXT NOT NULL,
            requested_by TEXT NOT NULL,
            risk TEXT NOT NULL DEFAULT 'medium',
            payload_summary TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending',
            decided_at TEXT,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS ws_events (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        "#,
    )
    .map_err(|e| format!("init workspace schema: {e}"))?;

    // Seed default project, pod, and tsk-tsk templates on first run.
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT OR IGNORE INTO ws_projects (id, key, name, description, next_seq, created_at)
         VALUES ('proj-hive', 'HIVE', 'HiveDock Core', 'Default workspace for issues, agent tasks, and verification', 1, ?1)",
        params![&now],
    ).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR IGNORE INTO ws_pods (id, name, topic, members, created_at)
         VALUES ('pod-general', 'general', 'Team & connected agents collaboration room', '[\"admin\",\"@claude\",\"@codex\"]', ?1)",
        params![&now],
    ).map_err(|e| e.to_string())?;

    let templates = [
        ("tpl-bugfix", "Bugfix", "Reproduce, fix, add regression test, verify.", "Reproduce and fix the following bug. Add a regression test and run the test suite:\n\n{{PROMPT}}", "claude", "worktree"),
        ("tpl-feature", "Feature", "Implement feature matching repository conventions.", "Implement the following feature cleanly following existing conventions and verify with tests:\n\n{{PROMPT}}", "claude", "worktree"),
        ("tpl-review", "Code Review", "Review diff for correctness, security, and edge cases.", "Review the following change carefully for bugs, security risks, and missing tests:\n\n{{PROMPT}}", "codex", "directory"),
        ("tpl-docs", "Docs & AOCI", "Update Markdown documentation and AOCI index.", "Update documentation and AOCI FRAS entries for:\n\n{{PROMPT}}", "claude", "worktree"),
    ];
    for (id, name, desc, prompt, agent, sb) in templates {
        conn.execute(
            "INSERT OR IGNORE INTO ws_templates (id, name, description, prompt_template, default_agent, sandbox_mode) VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, name, desc, prompt, agent, sb],
        ).map_err(|e| e.to_string())?;
    }
    Ok(conn)
}

fn record_event(conn: &Connection, kind: &str, entity_id: &str, payload: serde_json::Value) {
    let _ = conn.execute(
        "INSERT INTO ws_events (kind, entity_id, payload_json, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![kind, entity_id, payload.to_string(), Utc::now().to_rfc3339()],
    );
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

fn row_to_issue(r: &rusqlite::Row<'_>) -> rusqlite::Result<WsIssue> {
    let labels_s: String = r.get(9)?;
    Ok(WsIssue {
        id: r.get(0)?,
        project_id: r.get(1)?,
        key: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        status: r.get(5)?,
        priority: r.get(6)?,
        issue_type: r.get(7)?,
        assignee: r.get(8)?,
        labels: serde_json::from_str(&labels_s).unwrap_or_default(),
        cycle_id: r.get(10)?,
        parent_id: r.get(11)?,
        due_date: r.get(12)?,
        sandbox_mode: r.get(13)?,
        branch_name: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn ws_projects_list() -> Result<Vec<WsProject>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut stmt = conn.prepare("SELECT id, key, name, description, next_seq, created_at FROM ws_projects ORDER BY created_at ASC").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(WsProject {
                id: r.get(0)?, key: r.get(1)?, name: r.get(2)?, description: r.get(3)?, next_seq: r.get(4)?, created_at: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn ws_project_create(app: AppHandle, key: String, name: String, description: Option<String>) -> Result<WsProject, String> {
    let k = key.trim().to_uppercase();
    if k.is_empty() || name.trim().is_empty() {
        return Err("Project key and name are required".into());
    }
    let proj = {
        let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
        let conn = open_db()?;
        let id = format!("proj-{}", k.to_lowercase());
        let now = Utc::now().to_rfc3339();
        let desc = description.unwrap_or_default();
        conn.execute(
            "INSERT INTO ws_projects (id, key, name, description, next_seq, created_at) VALUES (?1,?2,?3,?4,1,?5)",
            params![&id, &k, name.trim(), &desc, &now],
        ).map_err(|e| e.to_string())?;
        record_event(&conn, "project.created", &id, serde_json::json!({ "key": k, "name": name.trim() }));
        WsProject { id, key: k, name: name.trim().to_string(), description: desc, next_seq: 1, created_at: now }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(proj)
}

pub fn ws_issues_list(project_id: Option<String>, status: Option<String>) -> Result<Vec<WsIssue>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut clauses = Vec::new();
    let mut bind: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(pid) = project_id.filter(|s| !s.is_empty() && s != "all") {
        clauses.push("project_id = ?".to_string());
        bind.push(pid.into());
    }
    if let Some(st) = status.filter(|s| !s.is_empty() && s != "all") {
        clauses.push("status = ?".to_string());
        bind.push(st.into());
    }
    let where_sql = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
    let sql = format!("SELECT id, project_id, key, title, description, status, priority, issue_type, assignee, labels, cycle_id, parent_id, due_date, sandbox_mode, branch_name, created_at, updated_at FROM ws_issues {where_sql} ORDER BY updated_at DESC LIMIT 300");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind.iter()), row_to_issue)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn ws_issue_create(app: AppHandle, input: CreateIssueInput) -> Result<WsIssue, String> {
    if input.title.trim().is_empty() {
        return Err("Issue title is required".into());
    }
    let issue = {
        let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
        let conn = open_db()?;
        let (pkey, seq): (String, i64) = conn
            .query_row("SELECT key, next_seq FROM ws_projects WHERE id = ?1", params![&input.project_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|_| format!("Project '{}' not found", input.project_id))?;
        let key = format!("{pkey}-{seq}");
        conn.execute("UPDATE ws_projects SET next_seq = next_seq + 1 WHERE id = ?1", params![&input.project_id]).map_err(|e| e.to_string())?;
        let id = format!("iss-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let now = Utc::now().to_rfc3339();
        let branch = format!("hive/{}", key.to_lowercase());
        let labels_json = serde_json::to_string(&input.labels).unwrap_or_else(|_| "[]".into());
        conn.execute(
            "INSERT INTO ws_issues (id, project_id, key, title, description, status, priority, issue_type, assignee, labels, cycle_id, parent_id, due_date, sandbox_mode, branch_name, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?16)",
            params![&id, &input.project_id, &key, input.title.trim(), input.description.trim(), input.status, input.priority, input.issue_type, input.assignee, labels_json, input.cycle_id, input.parent_id, input.due_date, input.sandbox_mode, &branch, &now],
        ).map_err(|e| e.to_string())?;
        record_event(&conn, "issue.created", &id, serde_json::json!({ "key": key, "title": input.title.trim() }));
        conn.query_row("SELECT id, project_id, key, title, description, status, priority, issue_type, assignee, labels, cycle_id, parent_id, due_date, sandbox_mode, branch_name, created_at, updated_at FROM ws_issues WHERE id = ?1", params![&id], row_to_issue).map_err(|e| e.to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(issue)
}

pub fn ws_issue_update_status(app: AppHandle, id: String, status: String, assignee: Option<String>) -> Result<WsIssue, String> {
    let issue = {
        let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
        let conn = open_db()?;
        let now = Utc::now().to_rfc3339();
        if let Some(ref a) = assignee {
            conn.execute("UPDATE ws_issues SET status = ?2, assignee = ?3, updated_at = ?4 WHERE id = ?1", params![&id, &status, a, &now]).map_err(|e| e.to_string())?;
        } else {
            conn.execute("UPDATE ws_issues SET status = ?2, updated_at = ?3 WHERE id = ?1", params![&id, &status, &now]).map_err(|e| e.to_string())?;
        }
        record_event(&conn, "issue.moved", &id, serde_json::json!({ "status": status }));
        conn.query_row("SELECT id, project_id, key, title, description, status, priority, issue_type, assignee, labels, cycle_id, parent_id, due_date, sandbox_mode, branch_name, created_at, updated_at FROM ws_issues WHERE id = ?1", params![&id], row_to_issue).map_err(|e| e.to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(issue)
}

pub fn ws_templates_list() -> Result<Vec<WsTaskTemplate>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut stmt = conn.prepare("SELECT id, name, description, prompt_template, default_agent, sandbox_mode FROM ws_templates ORDER BY name").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(WsTaskTemplate {
                id: r.get(0)?, name: r.get(1)?, description: r.get(2)?, prompt_template: r.get(3)?, default_agent: r.get(4)?, sandbox_mode: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn ws_pods_list() -> Result<Vec<WsPod>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut stmt = conn.prepare("SELECT id, name, topic, members, created_at FROM ws_pods ORDER BY created_at ASC").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let m: String = r.get(3)?;
            Ok(WsPod { id: r.get(0)?, name: r.get(1)?, topic: r.get(2)?, members: serde_json::from_str(&m).unwrap_or_default(), created_at: r.get(4)? })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn ws_pod_messages(pod_id: String, since_id: Option<String>) -> Result<Vec<WsMessage>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut stmt = conn
        .prepare("SELECT id, pod_id, author, body, mentions, claimed_by, card_kind, created_at FROM ws_messages WHERE pod_id = ?1 ORDER BY created_at ASC LIMIT 200")
        .map_err(|e| e.to_string())?;
    let rows: Vec<WsMessage> = stmt
        .query_map(params![&pod_id], |r| {
            let m: String = r.get(4)?;
            Ok(WsMessage {
                id: r.get(0)?, pod_id: r.get(1)?, author: r.get(2)?, body: r.get(3)?,
                mentions: serde_json::from_str(&m).unwrap_or_default(), claimed_by: r.get(5)?, card_kind: r.get(6)?, created_at: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if let Some(after) = since_id.filter(|s| !s.is_empty()) {
        if let Some(pos) = rows.iter().position(|m| m.id == after) {
            return Ok(rows[pos + 1..].to_vec());
        }
    }
    Ok(rows)
}

pub fn ws_pod_post(app: AppHandle, pod_id: String, author: String, body: String, card_kind: Option<String>) -> Result<WsMessage, String> {
    if body.trim().is_empty() {
        return Err("Message body cannot be empty".into());
    }
    let msg = {
        let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
        let conn = open_db()?;
        let id = format!("msg-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let mentions = parse_mentions(&body);
        let mentions_json = serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".into());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO ws_messages (id, pod_id, author, body, mentions, claimed_by, card_kind, created_at) VALUES (?1,?2,?3,?4,?5,NULL,?6,?7)",
            params![&id, &pod_id, author.trim(), body.trim(), &mentions_json, &card_kind, &now],
        ).map_err(|e| e.to_string())?;
        record_event(&conn, "pod.message", &id, serde_json::json!({ "pod_id": pod_id, "mentions": mentions }));
        WsMessage { id, pod_id, author: author.trim().to_string(), body: body.trim().to_string(), mentions, claimed_by: None, card_kind, created_at: now }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(msg)
}

pub fn ws_pod_claim(app: AppHandle, message_id: String, agent: Option<String>) -> Result<bool, String> {
    let ok = {
        let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
        let conn = open_db()?;
        let existing: Option<Option<String>> = conn
            .query_row("SELECT claimed_by FROM ws_messages WHERE id = ?1", params![&message_id], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        match existing {
            Some(None) if agent.is_some() => {
                conn.execute("UPDATE ws_messages SET claimed_by = ?2 WHERE id = ?1", params![&message_id, &agent]).map_err(|e| e.to_string())?;
                record_event(&conn, "pod.claimed", &message_id, serde_json::json!({ "agent": agent }));
                true
            }
            Some(Some(_)) if agent.is_none() => {
                conn.execute("UPDATE ws_messages SET claimed_by = NULL WHERE id = ?1", params![&message_id]).map_err(|e| e.to_string())?;
                true
            }
            _ => false,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(ok)
}

pub fn ws_approvals_list(status: Option<String>) -> Result<Vec<WsApproval>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let (sql, p) = match status.filter(|s| !s.is_empty() && s != "all") {
        Some(st) => ("SELECT id, action, requested_by, risk, payload_summary, status, decided_at, created_at FROM ws_approvals WHERE status = ?1 ORDER BY created_at DESC LIMIT 100", Some(st)),
        None => ("SELECT id, action, requested_by, risk, payload_summary, status, decided_at, created_at FROM ws_approvals ORDER BY created_at DESC LIMIT 100", None),
    };
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mapper = |r: &rusqlite::Row<'_>| {
        Ok(WsApproval {
            id: r.get(0)?, action: r.get(1)?, requested_by: r.get(2)?, risk: r.get(3)?, payload_summary: r.get(4)?, status: r.get(5)?, decided_at: r.get(6)?, created_at: r.get(7)?,
        })
    };
    let rows = match p {
        Some(v) => stmt.query_map(params![v], mapper).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
        None => stmt.query_map([], mapper).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
    }.map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn ws_approval_resolve(app: AppHandle, id: String, approve: bool) -> Result<WsApproval, String> {
    let out = {
        let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
        let conn = open_db()?;
        let now = Utc::now().to_rfc3339();
        let st = if approve { "approved" } else { "rejected" };
        conn.execute("UPDATE ws_approvals SET status = ?2, decided_at = ?3 WHERE id = ?1", params![&id, st, &now]).map_err(|e| e.to_string())?;
        record_event(&conn, "approval.resolved", &id, serde_json::json!({ "status": st }));
        conn.query_row("SELECT id, action, requested_by, risk, payload_summary, status, decided_at, created_at FROM ws_approvals WHERE id = ?1", params![&id], |r| {
            Ok(WsApproval { id: r.get(0)?, action: r.get(1)?, requested_by: r.get(2)?, risk: r.get(3)?, payload_summary: r.get(4)?, status: r.get(5)?, decided_at: r.get(6)?, created_at: r.get(7)? })
        }).map_err(|e| e.to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(out)
}

pub fn ws_events_since(since_seq: Option<i64>, limit: Option<usize>) -> Result<Vec<WsEvent>, String> {
    let _g = ws_guard().lock().map_err(|_| "ws lock poisoned".to_string())?;
    let conn = open_db()?;
    let seq = since_seq.unwrap_or(0);
    let lim = limit.unwrap_or(100).clamp(1, 500) as i64;
    let mut stmt = conn.prepare("SELECT seq, kind, entity_id, payload_json, created_at FROM ws_events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![seq, lim], |r| {
            Ok(WsEvent { seq: r.get(0)?, kind: r.get(1)?, entity_id: r.get(2)?, payload_json: r.get(3)?, created_at: r.get(4)? })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_and_schema_work() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db_at(&dir.path().join("ws.db")).unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM ws_templates", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 4);
        assert_eq!(parse_mentions("Hey @Claude and @Codex please check @claude"), vec!["@claude", "@codex"]);
    }
}
