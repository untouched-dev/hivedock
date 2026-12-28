//! Native Rust Port of `dtormoen/tsk-tsk` — Autonomous Sandboxed Agent Task Runner.
//!
//! Features absorbed 1:1 into HiveDock:
//! - **Markdown Task Templates (`feat`, `fix`, `refactor`, `review`, `test`, `docs` + custom):**
//!   eliminates repetitive boilerplate instructions (`{{PROMPT}}`, `{{TITLE}}`, `{{TYPE}}`,
//!   `{{BRANCH}}`, `{{VERIFY_CMD}}`).
//! - **Isolated Git-Worktree Branch per Task (`tsk/<type>/<slug>-<shortid>`):**
//!   zero interference with the host working tree; multiple agents run side-by-side on the
//!   same repository and optionally commit clean diffs onto dedicated branches for review.
//! - **Multi-Tier Sharbh Sandbox Integration:** every task runs under an explicit
//!   `SandboxTier` (`container` on `hivedock-agents:8090`, `os_native` via `bwrap`, or
//!   `worktree`) governed by a fail-closed `SandboxPolicy` and produces an immutable
//!   `SandboxReceipt`.
//! - **Parallel Background Task Server (`tsk server --workers N`):** configurable concurrency
//!   (`1..=8` workers), pause/resume, priority ordering, cancel, and retry.

use crate::sandbox::{self, SandboxTier};
use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

const UPDATED_EVENT: &str = "fleet-specs-updated";
static WORKER_LOOP_STARTED: AtomicBool = AtomicBool::new(false);
static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TskTemplate {
    pub id: String,
    pub task_type: String,
    pub name: String,
    pub description: String,
    pub markdown_template: String,
    pub default_agent: String,
    pub default_tier: String,
    pub default_policy_id: String,
    pub builtin: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TskTask {
    pub id: String,
    pub title: String,
    pub task_type: String,
    pub template_id: Option<String>,
    pub prompt: String,
    pub rendered_prompt: String,
    pub agent_kind: String,
    pub repo_path: String,
    pub tier: String,
    pub policy_id: String,
    pub verify_cmd: Option<String>,
    pub auto_commit: bool,
    pub branch_name: String,
    pub worktree_path: Option<String>,
    pub status: String,
    pub priority: String,
    /// Optional LLM model override ("auto"/empty = runner default). Persisted
    /// with `#[serde(default)]` so rows written before this field still load.
    #[serde(default)]
    pub model: Option<String>,
    /// Execution lease (unix seconds); a stale lease allows reclaim by another
    /// worker (Masterplan §5.3 / ADR-001 CAS — no `FOR UPDATE SKIP LOCKED`).
    #[serde(default)]
    pub lease_until: Option<i64>,
    #[serde(default)]
    pub lease_owner: Option<String>,
    #[serde(default)]
    pub heartbeat_at: Option<String>,
    /// Execution attempt counter; incremented by each CAS claim.
    #[serde(default)]
    pub attempt: i32,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: i32,
    /// Idempotency key — the task id itself guarantees exactly-once claim
    /// semantics (CAS on (id, attempt, status/lease)).
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub exit_code: Option<i32>,
    pub git_diff_stat: String,
    pub commit_sha: Option<String>,
    pub receipt_id: Option<String>,
    pub output_tail: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnqueueTskInput {
    pub title: String,
    #[serde(default = "default_feat")]
    pub task_type: String,
    #[serde(default)]
    pub template_id: Option<String>,
    pub prompt: String,
    #[serde(default = "default_agent")]
    pub agent_kind: String,
    pub repo_path: String,
    #[serde(default = "default_tier")]
    pub tier: String,
    #[serde(default = "default_policy")]
    pub policy_id: String,
    #[serde(default)]
    pub verify_cmd: Option<String>,
    #[serde(default = "default_true")]
    pub auto_commit: bool,
    #[serde(default)]
    pub branch_name: Option<String>,
    #[serde(default = "default_priority")]
    pub priority: String,
    /// Optional LLM model override for the executing agent ("auto" = default).
    #[serde(default)]
    pub model: Option<String>,
}

fn default_feat() -> String { "feat".into() }
fn default_agent() -> String { "claude".into() }
fn default_tier() -> String { "container".into() }
fn default_policy() -> String { "pol-standard".into() }
fn default_priority() -> String { "medium".into() }
fn default_true() -> bool { true }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TskWorkerStatus {
    pub running: bool,
    pub paused: bool,
    pub max_workers: usize,
    pub active_workers: usize,
    pub queued_tasks: usize,
    pub running_tasks: usize,
    pub completed_tasks: usize,
    pub failed_tasks: usize,
}

fn notify_channel() -> &'static tokio::sync::Notify {
    static N: OnceLock<tokio::sync::Notify> = OnceLock::new();
    N.get_or_init(tokio::sync::Notify::new)
}

fn default_max_attempts() -> i32 {
    3
}

fn open_tsk_db(path: &Path) -> Result<Connection, String> {
    let conn = sandbox::open_sandbox_db(path)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS tsk_templates (
             id TEXT PRIMARY KEY,
             data_json TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS tsk_tasks (
             id TEXT PRIMARY KEY,
             status TEXT NOT NULL,
             priority_rank INTEGER NOT NULL DEFAULT 2,
             data_json TEXT NOT NULL,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_tsk_tasks_queue ON tsk_tasks(status, priority_rank ASC, created_at ASC);
         CREATE TABLE IF NOT EXISTS tsk_worker_cfg (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             max_workers INTEGER NOT NULL DEFAULT 2,
             paused INTEGER NOT NULL DEFAULT 0
         );
         INSERT OR IGNORE INTO tsk_worker_cfg (id, max_workers, paused) VALUES (1, 2, 0);",
    )
    .map_err(|e| e.to_string())?;
    // Additive schema evolution for lease/claim semantics (idempotent on
    // databases created before these columns existed).
    for (col, ddl) in [
        ("lease_until", "ALTER TABLE tsk_tasks ADD COLUMN lease_until INTEGER"),
        ("lease_owner", "ALTER TABLE tsk_tasks ADD COLUMN lease_owner TEXT"),
        ("heartbeat_at", "ALTER TABLE tsk_tasks ADD COLUMN heartbeat_at TEXT"),
        ("attempt", "ALTER TABLE tsk_tasks ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0"),
        ("max_attempts", "ALTER TABLE tsk_tasks ADD COLUMN max_attempts INTEGER NOT NULL DEFAULT 3"),
        ("idempotency_key", "ALTER TABLE tsk_tasks ADD COLUMN idempotency_key TEXT"),
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tsk_tasks') WHERE name = ?1",
                params![col],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if exists == 0 {
            conn.execute(ddl, []).map_err(|e| e.to_string())?;
        }
    }
    seed_default_templates(&conn)?;
    Ok(conn)
}

fn builtin_templates() -> Vec<TskTemplate> {
    let now = Utc::now().to_rfc3339();
    let mk = |id: &str, kind: &str, name: &str, desc: &str, agent: &str, body: &str| TskTemplate {
        id: id.into(),
        task_type: kind.into(),
        name: name.into(),
        description: desc.into(),
        markdown_template: body.into(),
        default_agent: agent.into(),
        default_tier: "container".into(),
        default_policy_id: "pol-standard".into(),
        builtin: true,
        updated_at: now.clone(),
    };
    vec![
        mk(
            "tpl-tsk-feat",
            "feat",
            "Feature (`feat.md`)",
            "Implement a new feature cleanly on an isolated branch and run verification.",
            "claude",
            "# Task: {{TITLE}} ({{TYPE}})\nBranch: `{{BRANCH}}`\n\n## Instructions\n{{PROMPT}}\n\n## Standards\n- Match existing project conventions and types.\n- Add or update focused unit tests.\n- Run verification (`{{VERIFY_CMD}}`) before finishing.",
        ),
        mk(
            "tpl-tsk-fix",
            "fix",
            "Bugfix (`fix.md`)",
            "Identify root cause, apply minimal fix, and add regression coverage.",
            "claude",
            "# Bugfix: {{TITLE}}\nBranch: `{{BRANCH}}`\n\n## Problem\n{{PROMPT}}\n\n## Standards\n- Diagnose the exact root cause before editing.\n- Add a regression test and run `{{VERIFY_CMD}}`.",
        ),
        mk(
            "tpl-tsk-refactor",
            "refactor",
            "Refactor (`refactor.md`)",
            "Restructure code while preserving 100% behavioral parity.",
            "codex",
            "# Refactor: {{TITLE}}\nBranch: `{{BRANCH}}`\n\n## Scope\n{{PROMPT}}\n\n## Standards\n- Preserve public APIs and verify with `{{VERIFY_CMD}}`.",
        ),
        mk(
            "tpl-tsk-review",
            "review",
            "Audit & Review (`review.md`)",
            "Read-only security, correctness, and edge-case audit.",
            "codex",
            "# Code Audit: {{TITLE}}\n\n## Focus\n{{PROMPT}}\n\nReport concrete defects with file and line references.",
        ),
        mk(
            "tpl-tsk-test",
            "test",
            "Test Suite (`test.md`)",
            "Expand automated unit and integration test coverage.",
            "gemini",
            "# Test Expansion: {{TITLE}}\nBranch: `{{BRANCH}}`\n\n## Target\n{{PROMPT}}\n\nRun `{{VERIFY_CMD}}` and ensure deterministic pass.",
        ),
        mk(
            "tpl-tsk-docs",
            "docs",
            "Documentation (`docs.md`)",
            "Update technical docs and architecture guides.",
            "gemini",
            "# Documentation: {{TITLE}}\nBranch: `{{BRANCH}}`\n\n{{PROMPT}}",
        ),
    ]
}

fn seed_default_templates(conn: &Connection) -> Result<(), String> {
    for tpl in builtin_templates() {
        let raw = serde_json::to_string(&tpl).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR IGNORE INTO tsk_templates (id, data_json, updated_at) VALUES (?1, ?2, ?3)",
            params![tpl.id, raw, tpl.updated_at],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn slugify(input: &str) -> String {
    let s: String = input
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let collapsed = s
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let cut: String = collapsed.chars().take(28).collect();
    if cut.is_empty() {
        "task".into()
    } else {
        cut
    }
}

pub fn render_template(
    template_md: &str,
    title: &str,
    task_type: &str,
    branch: &str,
    prompt: &str,
    verify_cmd: Option<&str>,
) -> String {
    template_md
        .replace("{{TITLE}}", title)
        .replace("{{TYPE}}", task_type)
        .replace("{{BRANCH}}", branch)
        .replace("{{PROMPT}}", prompt)
        .replace("{{VERIFY_CMD}}", verify_cmd.unwrap_or("project test suite"))
}

fn priority_rank(priority: &str) -> i64 {
    match priority.trim().to_lowercase().as_str() {
        "urgent" => 0,
        "high" => 1,
        "low" => 3,
        _ => 2,
    }
}

pub fn list_templates_in(db_path: &Path) -> Result<Vec<TskTemplate>, String> {
    let conn = open_tsk_db(db_path)?;
    let mut stmt = conn
        // `builtin` lives inside the data_json blob, not as a SQL column —
        // ordering by it raised "no such column: builtin". Order by id only;
        // built-in ids (`tpl-tsk-*`) sort deterministically among themselves.
        .prepare("SELECT data_json FROM tsk_templates ORDER BY id ASC")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok().and_then(|s| serde_json::from_str(&s).ok()))
        .collect();
    Ok(items)
}

pub fn list_templates() -> Result<Vec<TskTemplate>, String> {
    list_templates_in(&sandbox::sandbox_db_path()?)
}

pub fn upsert_template(mut tpl: TskTemplate) -> Result<TskTemplate, String> {
    if tpl.id.trim().is_empty() {
        tpl.id = format!("tpl-tsk-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    }
    tpl.updated_at = Utc::now().to_rfc3339();
    let conn = open_tsk_db(&sandbox::sandbox_db_path()?)?;
    let raw = serde_json::to_string(&tpl).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO tsk_templates (id, data_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
        params![tpl.id, raw, tpl.updated_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(tpl)
}

pub fn delete_template(id: &str) -> Result<bool, String> {
    if id.starts_with("tpl-tsk-") && matches!(id, "tpl-tsk-feat" | "tpl-tsk-fix" | "tpl-tsk-refactor" | "tpl-tsk-review" | "tpl-tsk-test" | "tpl-tsk-docs") {
        return Err("Built-in TSK templates cannot be deleted.".into());
    }
    let conn = open_tsk_db(&sandbox::sandbox_db_path()?)?;
    let n = conn
        .execute("DELETE FROM tsk_templates WHERE id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

pub fn enqueue_task_in(db_path: &Path, input: EnqueueTskInput) -> Result<TskTask, String> {
    if input.title.trim().is_empty() {
        return Err("Task title is required.".into());
    }
    if input.prompt.trim().is_empty() {
        return Err("Task prompt/command is required.".into());
    }
    let repo = PathBuf::from(input.repo_path.trim());
    if !repo.is_dir() {
        return Err(format!("Repository directory does not exist: {}", repo.display()));
    }

    let conn = open_tsk_db(db_path)?;
    let short_id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let id = format!("tsk_{short_id}");
    let task_type = if input.task_type.trim().is_empty() {
        "feat".into()
    } else {
        slugify(&input.task_type)
    };
    let branch_name = input
        .branch_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("tsk/{task_type}/{}-{short_id}", slugify(&input.title)));

    let templates = list_templates_in(db_path)?;
    let matched_tpl = input
        .template_id
        .as_deref()
        .and_then(|tid| templates.iter().find(|t| t.id == tid))
        .or_else(|| templates.iter().find(|t| t.task_type == task_type));

    let rendered_prompt = if input.agent_kind == "shell" {
        input.prompt.trim().to_string()
    } else if let Some(tpl) = matched_tpl {
        render_template(
            &tpl.markdown_template,
            input.title.trim(),
            &task_type,
            &branch_name,
            input.prompt.trim(),
            input.verify_cmd.as_deref(),
        )
    } else {
        input.prompt.trim().to_string()
    };

    let now = Utc::now().to_rfc3339();
    let task = TskTask {
        id: id.clone(),
        title: input.title.trim().to_string(),
        task_type,
        template_id: matched_tpl.map(|t| t.id.clone()),
        prompt: input.prompt.trim().to_string(),
        rendered_prompt,
        agent_kind: input.agent_kind.trim().to_lowercase(),
        repo_path: repo.to_string_lossy().to_string(),
        tier: SandboxTier::parse(&input.tier).as_str().to_string(),
        policy_id: if input.policy_id.trim().is_empty() {
            "pol-standard".into()
        } else {
            input.policy_id.trim().to_string()
        },
        verify_cmd: input.verify_cmd.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        auto_commit: input.auto_commit,
        branch_name,
        worktree_path: None,
        status: "queued".into(),
        priority: input.priority.clone(),
        model: input
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(String::from),
        lease_until: None,
        lease_owner: None,
        heartbeat_at: None,
        attempt: 0,
        max_attempts: default_max_attempts(),
        idempotency_key: Some(id.clone()),
        exit_code: None,
        git_diff_stat: String::new(),
        commit_sha: None,
        receipt_id: None,
        output_tail: String::new(),
        created_at: now.clone(),
        started_at: None,
        finished_at: None,
    };
    save_task(&conn, &task)?;
    Ok(task)
}

pub fn enqueue_task(app: AppHandle, input: EnqueueTskInput) -> Result<TskTask, String> {
    ensure_worker_loop(app.clone());
    let task = enqueue_task_in(&sandbox::sandbox_db_path()?, input)?;
    let _ = app.emit(UPDATED_EVENT, ());
    notify_channel().notify_waiters();
    Ok(task)
}

fn save_task(conn: &Connection, task: &TskTask) -> Result<(), String> {
    let raw = serde_json::to_string(task).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO tsk_tasks (id, status, priority_rank, lease_until, lease_owner, attempt, max_attempts, data_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
           status = excluded.status,
           priority_rank = excluded.priority_rank,
           lease_until = excluded.lease_until,
           lease_owner = excluded.lease_owner,
           attempt = excluded.attempt,
           max_attempts = excluded.max_attempts,
           data_json = excluded.data_json,
           updated_at = excluded.updated_at",
        params![
            task.id,
            task.status,
            priority_rank(&task.priority),
            task.lease_until,
            task.lease_owner,
            task.attempt,
            task.max_attempts,
            raw,
            task.created_at,
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn list_tasks_in(db_path: &Path) -> Result<Vec<TskTask>, String> {
    let conn = open_tsk_db(db_path)?;
    let mut stmt = conn
        .prepare("SELECT data_json FROM tsk_tasks ORDER BY created_at DESC LIMIT 200")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok().and_then(|s| serde_json::from_str(&s).ok()))
        .collect();
    Ok(items)
}

pub fn list_tasks() -> Result<Vec<TskTask>, String> {
    list_tasks_in(&sandbox::sandbox_db_path()?)
}

pub fn get_task_in(db_path: &Path, id: &str) -> Result<TskTask, String> {
    let conn = open_tsk_db(db_path)?;
    get_task_conn(&conn, id)
}

/// Wake the background worker loop so newly enqueued tasks start immediately
/// instead of waiting for the 3-second poll tick.
pub fn notify_queue_changed() {
    notify_channel().notify_waiters();
}

pub fn cancel_task_in(db_path: &Path, id: &str) -> Result<TskTask, String> {
    let conn = open_tsk_db(db_path)?;
    let mut task = get_task_conn(&conn, id)?;
    task.status = "cancelled".into();
    task.finished_at = Some(Utc::now().to_rfc3339());
    // Release the execution lease so a cancelled running task is never
    // reclaimed by the CAS claim path.
    task.lease_until = None;
    task.lease_owner = None;
    task.heartbeat_at = None;
    save_task(&conn, &task)?;
    Ok(task)
}

pub fn cancel_task(app: AppHandle, id: &str) -> Result<TskTask, String> {
    let task = cancel_task_in(&sandbox::sandbox_db_path()?, id)?;
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(task)
}

pub fn retry_task(app: AppHandle, id: &str) -> Result<TskTask, String> {
    ensure_worker_loop(app.clone());
    let db = sandbox::sandbox_db_path()?;
    let conn = open_tsk_db(&db)?;
    let mut task = get_task_conn(&conn, id)?;
    task.status = "queued".into();
    task.exit_code = None;
    task.finished_at = None;
    // Manual retry re-enters the queue lease-free; the attempt counter is
    // kept (history) so the auto-retry budget check stays honest.
    task.lease_until = None;
    task.lease_owner = None;
    task.heartbeat_at = None;
    save_task(&conn, &task)?;
    let _ = app.emit(UPDATED_EVENT, ());
    notify_channel().notify_waiters();
    Ok(task)
}

pub fn delete_task(app: AppHandle, id: &str) -> Result<bool, String> {
    let db = sandbox::sandbox_db_path()?;
    let conn = open_tsk_db(&db)?;
    if let Ok(task) = get_task_conn(&conn, id) {
        if let Some(wt) = task.worktree_path.as_deref() {
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force", wt])
                .current_dir(&task.repo_path)
                .output();
        }
    }
    let n = conn
        .execute("DELETE FROM tsk_tasks WHERE id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(n > 0)
}

fn get_task_conn(conn: &Connection, id: &str) -> Result<TskTask, String> {
    let raw: String = conn
        .query_row("SELECT data_json FROM tsk_tasks WHERE id = ?1", params![id], |r| r.get(0))
        .map_err(|_| format!("TSK task '{id}' not found"))?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

pub fn worker_status_in(db_path: &Path) -> Result<TskWorkerStatus, String> {
    let conn = open_tsk_db(db_path)?;
    let (max_w, paused): (i64, i64) = conn
        .query_row("SELECT max_workers, paused FROM tsk_worker_cfg WHERE id = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or((2, 0));
    let count = |st: &str| -> usize {
        conn.query_row("SELECT COUNT(*) FROM tsk_tasks WHERE status = ?1", params![st], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap_or(0) as usize
    };
    Ok(TskWorkerStatus {
        running: WORKER_LOOP_STARTED.load(Ordering::Relaxed) && paused == 0,
        paused: paused != 0,
        max_workers: max_w.clamp(1, 8) as usize,
        active_workers: ACTIVE_WORKERS.load(Ordering::Relaxed),
        queued_tasks: count("queued"),
        running_tasks: count("running"),
        completed_tasks: count("succeeded"),
        failed_tasks: count("failed"),
    })
}

pub fn worker_status(app: AppHandle) -> Result<TskWorkerStatus, String> {
    ensure_worker_loop(app);
    worker_status_in(&sandbox::sandbox_db_path()?)
}

pub fn configure_worker(
    app: AppHandle,
    max_workers: Option<usize>,
    paused: Option<bool>,
) -> Result<TskWorkerStatus, String> {
    ensure_worker_loop(app.clone());
    let db = sandbox::sandbox_db_path()?;
    let conn = open_tsk_db(&db)?;
    if let Some(mw) = max_workers {
        conn.execute(
            "UPDATE tsk_worker_cfg SET max_workers = ?1 WHERE id = 1",
            params![mw.clamp(1, 8) as i64],
        )
        .map_err(|e| e.to_string())?;
    }
    if let Some(p) = paused {
        conn.execute(
            "UPDATE tsk_worker_cfg SET paused = ?1 WHERE id = 1",
            params![if p { 1 } else { 0 }],
        )
        .map_err(|e| e.to_string())?;
    }
    notify_channel().notify_waiters();
    let _ = app.emit(UPDATED_EVENT, ());
    worker_status_in(&db)
}

// ── Single-Task Isolated Execution (`tsk run`) ───────────────────────────────

fn build_agent_command(agent_kind: &str, rendered_prompt: &str, model: Option<&str>) -> (String, Vec<String>) {
    if agent_kind == "shell" {
        return ("sh".into(), vec!["-lc".into(), rendered_prompt.into()]);
    }
    // Resolve through the runner presets (built-ins + persistent custom/external
    // runners from the orchestrator registry) so user-added runners and all 8
    // CLI presets execute with their unattended flags — not just the four
    // hard-coded CLIs. Unknown kinds keep the plain-shell fallback.
    if let Some(preset) = crate::runner_engine::find_preset(agent_kind) {
        return agent_argv_for(&preset, model, rendered_prompt);
    }
    ("sh".into(), vec!["-lc".into(), rendered_prompt.into()])
}

/// Build the argv for a resolved preset: base args, optional model override
/// (`--model` for built-ins, `{{MODEL}}` placeholder substitution for custom
/// runners), then the prompt as the final positional argument.
fn agent_argv_for(preset: &crate::runner_engine::RunnerPreset, model: Option<&str>, prompt: &str) -> (String, Vec<String>) {
    let mut argv = preset.base_args.clone();
    let model = model.map(str::trim).filter(|m| !m.is_empty() && *m != "auto");
    if let Some(m) = model {
        if crate::runner_engine::is_builtin_preset(&preset.id) {
            argv.push("--model".into());
            argv.push(m.to_string());
        } else {
            // Custom runners expose a `{{MODEL}}` placeholder in base_args.
            for arg in argv.iter_mut() {
                if arg == "{{MODEL}}" {
                    *arg = m.to_string();
                }
            }
        }
    }
    argv.push(prompt.to_string());
    (preset.binary.clone(), argv)
}

fn prepare_worktree(repo_path: &Path, worktree_base: &Path, task_id: &str, branch: &str) -> PathBuf {
    let git_dir = repo_path.join(".git");
    if !git_dir.exists() {
        return repo_path.to_path_buf();
    }
    let wt_dir = worktree_base.join(task_id);
    if wt_dir.exists() {
        let _ = std::fs::remove_dir_all(&wt_dir);
    }
    let out = Command::new("git")
        .args([
            "worktree",
            "add",
            "-B",
            branch,
            &wt_dir.to_string_lossy(),
        ])
        .current_dir(repo_path)
        .output();
    if out.map(|o| o.status.success()).unwrap_or(false) && wt_dir.is_dir() {
        wt_dir
    } else {
        repo_path.to_path_buf()
    }
}

pub async fn run_claimed_task_in(
    db_path: &Path,
    wt_root: &Path,
    mut task: TskTask,
) -> Result<TskTask, String> {
    // Lease heartbeat (Masterplan §5.3): refresh the lease every 60s while the
    // task runs so a long execution is never reclaimed by another worker; the
    // loop stops as soon as execution finishes.
    let hb_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hb_flag = hb_done.clone();
    let hb_db = db_path.to_path_buf();
    let hb_id = task.id.clone();
    let hb_owner = task.lease_owner.clone().unwrap_or_default();
    let heartbeat = tokio::spawn(async move {
        while !hb_flag.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if hb_flag.load(Ordering::Relaxed) {
                break;
            }
            let _ = renew_tsk_lease(&hb_db, &hb_id, &hb_owner, 1800);
        }
    });

    let repo = PathBuf::from(&task.repo_path);
    let exec_dir = prepare_worktree(&repo, wt_root, &task.id, &task.branch_name);
    if exec_dir != repo {
        task.worktree_path = Some(exec_dir.to_string_lossy().to_string());
    }

    let (program, args) = build_agent_command(&task.agent_kind, &task.rendered_prompt, task.model.as_deref());
    let tier = SandboxTier::parse(&task.tier);

    let run_outcome = sandbox::execute_with_policy_in(
        db_path,
        Some(&task.id),
        &task.policy_id,
        tier,
        &task.agent_kind,
        &program,
        &args,
        &repo,
        &exec_dir,
        Some(task.branch_name.clone()),
        600,
        false,
        &HashMap::new(),
    )
    .await;

    match run_outcome {
        Ok((res, receipt)) => {
            let mut combined_out = format!(
                "[{} · driver={} · egress={}]\n{}",
                receipt.tier, receipt.isolation_driver, receipt.egress_mode, res.stdout_tail
            );
            if !res.stderr_tail.trim().is_empty() {
                combined_out.push_str("\n--- stderr ---\n");
                combined_out.push_str(&res.stderr_tail);
            }
            let mut final_code = res.exit_code;

            // Optional verification command inside the same sandbox tier
            if final_code == 0 {
                if let Some(vcmd) = task.verify_cmd.clone() {
                    if let Ok((vres, _)) = sandbox::execute_with_policy_in(
                        db_path,
                        Some(&task.id),
                        &task.policy_id,
                        tier,
                        "shell",
                        "sh",
                        &["-lc".into(), vcmd.clone()],
                        &repo,
                        &exec_dir,
                        Some(task.branch_name.clone()),
                        300,
                        false,
                        &HashMap::new(),
                    )
                    .await
                    {
                        final_code = vres.exit_code;
                        combined_out.push_str(&format!(
                            "\n--- verify ({vcmd}) exit={} ---\n{}",
                            vres.exit_code, vres.stdout_tail
                        ));
                        if !vres.stderr_tail.trim().is_empty() {
                            combined_out.push('\n');
                            combined_out.push_str(&vres.stderr_tail);
                        }
                    }
                }
            }

            // Optional auto-commit onto the isolated task branch
            if final_code == 0 && task.auto_commit && exec_dir != repo {
                let dirty = Command::new("git")
                    .args(["status", "--porcelain"])
                    .current_dir(&exec_dir)
                    .output()
                    .ok()
                    .map(|o| !o.stdout.is_empty())
                    .unwrap_or(false);
                if dirty {
                    let _ = Command::new("git")
                        .args(["add", "-A"])
                        .current_dir(&exec_dir)
                        .output();
                    let msg = format!("tsk({}): {}", task.task_type, task.title);
                    let _ = Command::new("git")
                        .args([
                            "-c", "user.name=HiveDock TSK",
                            "-c", "user.email=tsk@hive.untouched.dev",
                            "commit", "-m", &msg,
                        ])
                        .current_dir(&exec_dir)
                        .output();
                    task.commit_sha = Command::new("git")
                        .args(["rev-parse", "--short", "HEAD"])
                        .current_dir(&exec_dir)
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
                }
            }

            task.exit_code = Some(final_code);
            task.git_diff_stat = receipt.git_diff_stat;
            task.receipt_id = Some(receipt.id);
            task.output_tail = combined_out;
            task.status = if final_code == 0 && !res.timed_out {
                "succeeded".into()
            } else {
                "failed".into()
            };
        }
        Err(err) => {
            task.exit_code = Some(-1);
            task.status = "failed".into();
            task.output_tail = format!("Sandbox policy / execution rejected: {err}");
        }
    }

    hb_done.store(true, Ordering::Relaxed);
    heartbeat.abort();

    // Lease release + bounded auto-retry (Masterplan §5.3): a failed attempt
    // with budget left returns to the queue for another CAS claim; only the
    // final failure dead-letters. Success clears the lease.
    let actor = task.lease_owner.clone().unwrap_or_else(|| "worker".into());
    let event = if task.status == "succeeded" {
        "tsk.succeeded"
    } else if task.attempt < task.max_attempts {
        task.status = "queued".into();
        task.finished_at = None;
        "tsk.requeued"
    } else {
        "tsk.failed"
    };
    task.lease_until = None;
    task.lease_owner = None;
    task.heartbeat_at = None;
    if task.status != "queued" && task.finished_at.is_none() {
        task.finished_at = Some(Utc::now().to_rfc3339());
    }
    let conn = open_tsk_db(db_path)?;
    save_task(&conn, &task)?;
    crate::events::emit_durable_best_effort(
        "execution",
        event,
        &actor,
        None,
        serde_json::json!({
            "task_id": task.id,
            "attempt": task.attempt,
            "status": task.status,
        }),
    );
    Ok(task)
}

/// Refresh a running task's lease (heartbeat). Owner-guarded: only the current
/// owner while still running can extend it, so a reclaimed task's old worker
/// can never resurrect its lease.
fn renew_tsk_lease(
    db_path: &Path,
    task_id: &str,
    owner: &str,
    lease_secs: i64,
) -> Result<(), String> {
    let conn = open_tsk_db(db_path)?;
    let now_ts = Utc::now().timestamp();
    let now_rfc = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE tsk_tasks SET lease_until = ?1, heartbeat_at = ?2, updated_at = ?2
         WHERE id = ?3 AND status = 'running' AND lease_owner = ?4",
        params![now_ts + lease_secs, now_rfc, task_id, owner],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// CAS queue claim (Masterplan §5.3 / ADR-001 pattern): candidates are queued
/// tasks plus running tasks whose lease expired (crashed-worker recovery).
/// The conditional UPDATE with `rows_affected == 1` guarantees exactly one
/// winner per attempt — no `FOR UPDATE SKIP LOCKED` (Agora strips it), no
/// double execution. The task id doubles as the idempotency key (unique PK +
/// attempt guard).
fn claim_next_queued(db_path: &Path) -> Result<Option<TskTask>, String> {
    let conn = open_tsk_db(db_path)?;
    let (max_w, paused): (i64, i64) = conn
        .query_row("SELECT max_workers, paused FROM tsk_worker_cfg WHERE id = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or((2, 0));
    if paused != 0 || ACTIVE_WORKERS.load(Ordering::Relaxed) >= max_w.clamp(1, 8) as usize {
        return Ok(None);
    }
    let now_ts = Utc::now().timestamp();
    let now_rfc = Utc::now().to_rfc3339();
    let lease_secs: i64 = 1800;
    let worker_id = format!(
        "worker-{}-{}",
        std::process::id(),
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    );
    // The typed `attempt` COLUMN is the CAS source of truth (data_json can
    // lag behind raw column updates); the JSON payload is overwritten by
    // save_task on every state transition.
    let candidates: Vec<(String, String, i32)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, data_json, attempt FROM tsk_tasks
                 WHERE status = 'queued'
                    OR (status = 'running' AND lease_until IS NOT NULL AND lease_until < ?1)
                 ORDER BY priority_rank ASC, created_at ASC LIMIT 5",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![now_ts], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i32>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.filter_map(Result::ok).collect()
    };
    for (id, raw, col_attempt) in &candidates {
        let Ok(task) = serde_json::from_str::<TskTask>(raw) else {
            continue;
        };
        let old_attempt = *col_attempt;
        let new_attempt = old_attempt + 1;
        let lease_until = now_ts + lease_secs;
        let updated = conn
            .execute(
                "UPDATE tsk_tasks
                 SET status = 'running', lease_owner = ?1, lease_until = ?2, attempt = ?3, updated_at = ?4
                 WHERE id = ?5 AND attempt = ?6
                   AND (status = 'queued'
                        OR (status = 'running' AND lease_until IS NOT NULL AND lease_until < ?7))",
                params![worker_id, lease_until, new_attempt, now_rfc, id, old_attempt, now_ts],
            )
            .map_err(|e| e.to_string())?;
        if updated == 1 {
            let mut claimed = task;
            claimed.status = "running".into();
            claimed.lease_owner = Some(worker_id.clone());
            claimed.lease_until = Some(lease_until);
            claimed.heartbeat_at = Some(now_rfc.clone());
            claimed.attempt = new_attempt;
            claimed.started_at = Some(now_rfc);
            save_task(&conn, &claimed)?;
            crate::events::emit_durable_best_effort(
                "execution",
                "tsk.claimed",
                &worker_id,
                None,
                serde_json::json!({
                    "task_id": claimed.id,
                    "attempt": new_attempt,
                    "lease_until": lease_until,
                }),
            );
            return Ok(Some(claimed));
        }
        // CAS lost to a concurrent claimant — try the next candidate.
    }
    Ok(None)
}

pub fn ensure_worker_loop(app: AppHandle) {
    if WORKER_LOOP_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::web_runtime::async_runtime::spawn(async move {
        loop {
            let db_ok = sandbox::sandbox_db_path();
            let wt_ok = sandbox::worktree_root();
            if let (Ok(db_path), Ok(wt_root)) = (db_ok, wt_ok) {
                while let Ok(Some(task)) = claim_next_queued(&db_path) {
                    ACTIVE_WORKERS.fetch_add(1, Ordering::SeqCst);
                    let _ = app.emit(UPDATED_EVENT, ());
                    let app_cl = app.clone();
                    let db_cl = db_path.clone();
                    let wt_cl = wt_root.clone();
                    crate::web_runtime::async_runtime::spawn(async move {
                        let _ = run_claimed_task_in(&db_cl, &wt_cl, task).await;
                        ACTIVE_WORKERS.fetch_sub(1, Ordering::SeqCst);
                        let _ = app_cl.emit(UPDATED_EVENT, ());
                        notify_channel().notify_waiters();
                    });
                }
            }
            tokio::select! {
                _ = notify_channel().notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(3)) => {},
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_argv_model_override_and_custom_runner_placeholders() {
        // Built-in preset: --model override + prompt as final positional arg,
        // unattended flags preserved from the preset.
        let claude = crate::runner_engine::find_preset("claude").expect("claude preset");
        let (bin, argv) = agent_argv_for(&claude, Some("opus"), "do the thing");
        assert_eq!(bin, "claude");
        assert!(argv.contains(&"--dangerously-skip-permissions".to_string()));
        let mpos = argv.iter().position(|a| a == "--model").expect("--model");
        assert_eq!(argv[mpos + 1], "opus");
        assert_eq!(argv.last().unwrap(), "do the thing");

        // "auto"/empty models are no-ops.
        let (_, argv_auto) = agent_argv_for(&claude, Some("auto"), "p");
        assert!(!argv_auto.contains(&"--model".to_string()));

        // Custom runner: {{MODEL}} placeholder substitution, no --model flag added.
        let custom = crate::runner_engine::RunnerPreset {
            id: "runner-x".into(),
            label: "X".into(),
            binary: "x".into(),
            base_args: vec!["run".into(), "--model".into(), "{{MODEL}}".into()],
            resume_flag: None,
            mcp_config_hint: String::new(),
            installed: true,
            binary_path: Some("x".into()),
        };
        let (cbin, argv_c) = agent_argv_for(&custom, Some("gpt-x"), "p");
        assert_eq!(cbin, "x");
        assert!(argv_c.contains(&"gpt-x".to_string()));
        assert!(!argv_c.iter().any(|a| a == "{{MODEL}}"));

        // shell + unknown kinds fall back to a plain shell command.
        let (sbin, savg) = build_agent_command("shell", "echo hi", None);
        assert_eq!(sbin, "sh");
        assert_eq!(savg, vec!["-lc".to_string(), "echo hi".to_string()]);
        let (ubin, _) = build_agent_command("no-such-runner-xyz", "echo hi", None);
        assert_eq!(ubin, "sh");
    }

    #[tokio::test]
    async fn tsk_template_worktree_isolation_and_auto_commit_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tsk.sqlite3");
        let wt_root = dir.path().join("worktrees");
        std::fs::create_dir_all(&wt_root).unwrap();

        // Initialize real temporary Git repo
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        Command::new("git").arg("init").current_dir(&repo).output().unwrap();
        std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
        Command::new("git").args(["add", "-A"]).current_dir(&repo).output().unwrap();
        Command::new("git")
            .args([
                "-c", "user.name=Test",
                "-c", "user.email=test@example.com",
                "commit", "-m", "init",
            ])
            .current_dir(&repo)
            .output()
            .unwrap();

        let queued = enqueue_task_in(
            &db,
            EnqueueTskInput {
                title: "Add feature file".into(),
                task_type: "feat".into(),
                template_id: None,
                prompt: "echo 'pub fn ok() {}' > feature.rs".into(),
                agent_kind: "shell".into(),
                repo_path: repo.to_string_lossy().to_string(),
                tier: "worktree".into(),
                policy_id: "pol-standard".into(),
                verify_cmd: Some("test -f feature.rs".into()),
                auto_commit: true,
                branch_name: None,
                priority: "high".into(),
                model: None,
            },
        )
        .unwrap();
        assert!(queued.branch_name.starts_with("tsk/feat/add-feature-file-"));

        let claimed = claim_next_queued(&db).unwrap().unwrap();
        let done = run_claimed_task_in(&db, &wt_root, claimed).await.unwrap();
        assert_eq!(done.status, "succeeded", "task failed: {}", done.output_tail);
        assert!(done.commit_sha.is_some(), "expected auto-commit on isolated branch");
        assert!(!repo.join("feature.rs").exists(), "host repo working tree must remain untouched!");
        assert!(done.receipt_id.is_some());
    }

    #[test]
    fn cas_claim_takes_lease_and_recovers_expired_lease() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tsk.sqlite3");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let queued = enqueue_task_in(
            &db,
            EnqueueTskInput {
                title: "CAS claim".into(),
                task_type: "feat".into(),
                template_id: None,
                prompt: "echo ok".into(),
                agent_kind: "shell".into(),
                repo_path: repo.to_string_lossy().to_string(),
                tier: "worktree".into(),
                policy_id: "pol-standard".into(),
                verify_cmd: None,
                auto_commit: false,
                branch_name: None,
                priority: "medium".into(),
                model: None,
            },
        )
        .unwrap();
        // The task id doubles as the idempotency key.
        assert_eq!(queued.idempotency_key.as_deref(), Some(queued.id.as_str()));

        // First claim wins the CAS and takes a fresh lease.
        let claimed = claim_next_queued(&db).unwrap().unwrap();
        assert_eq!(claimed.id, queued.id);
        assert_eq!(claimed.attempt, 1);
        assert!(claimed.lease_until.unwrap() > 0);
        assert!(claimed.lease_owner.is_some());

        // Queue empty: no double claim while the lease is fresh.
        assert!(claim_next_queued(&db).unwrap().is_none());

        // Simulate a crashed worker: expire the lease → reclaim bumps attempt.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "UPDATE tsk_tasks SET lease_until = 1 WHERE id = ?1",
                params![queued.id],
            )
            .unwrap();
        }
        let reclaimed = claim_next_queued(&db).unwrap().unwrap();
        assert_eq!(reclaimed.id, queued.id);
        assert_eq!(reclaimed.attempt, 2);
    }

    #[tokio::test]
    async fn failed_task_requeues_until_attempt_budget_exhausted() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tsk.sqlite3");
        let wt_root = dir.path().join("worktrees");
        std::fs::create_dir_all(&wt_root).unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        Command::new("git").arg("init").current_dir(&repo).output().unwrap();
        std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
        Command::new("git").args(["add", "-A"]).current_dir(&repo).output().unwrap();
        Command::new("git")
            .args([
                "-c", "user.name=Test",
                "-c", "user.email=test@example.com",
                "commit", "-m", "init",
            ])
            .current_dir(&repo)
            .output()
            .unwrap();

        let queued = enqueue_task_in(
            &db,
            EnqueueTskInput {
                title: "Failing verify".into(),
                task_type: "fix".into(),
                template_id: None,
                prompt: "echo hi".into(),
                agent_kind: "shell".into(),
                repo_path: repo.to_string_lossy().to_string(),
                tier: "worktree".into(),
                policy_id: "pol-standard".into(),
                verify_cmd: Some("exit 7".into()),
                auto_commit: false,
                branch_name: None,
                priority: "medium".into(),
                model: None,
            },
        )
        .unwrap();

        // Attempt 1 fails verification but budget remains → requeued.
        let claimed = claim_next_queued(&db).unwrap().unwrap();
        let done = run_claimed_task_in(&db, &wt_root, claimed).await.unwrap();
        assert_eq!(
            done.status, "queued",
            "failed attempt must requeue while budget remains: {}",
            done.output_tail
        );
        assert_eq!(done.attempt, 1);
        assert!(done.lease_until.is_none(), "lease must be released on requeue");

        // Burn the remaining budget: attempt set to max-1 → next failure dead-letters.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "UPDATE tsk_tasks SET attempt = max_attempts - 1 WHERE id = ?1",
                params![queued.id],
            )
            .unwrap();
        }
        let claimed2 = claim_next_queued(&db).unwrap().unwrap();
        assert_eq!(claimed2.attempt, 3);
        let done2 = run_claimed_task_in(&db, &wt_root, claimed2).await.unwrap();
        assert_eq!(done2.status, "failed", "final failure must dead-letter");
        assert!(done2.lease_until.is_none());
    }
}
