//! Spec Engine & Independent Verification Fleet for HiveDock.
//!
//! Absorbs the core workflow strengths of structured multi-agent engineering:
//! - Explicit **Specs** with scope, dependencies, acceptance criteria, and a
//!   verification command before agents touch code.
//! - **Dependency gating**: surfaces blocked specs until prerequisite specs pass.
//! - **Independent Verification Runner**: executes checks in the target workspace
//!   with captured output, exit code, and git branch/drift snapshot.
//! - **Crash-resumable SQLite run ledger** persisted across server restarts.
//!
//! Zero external code copied; implemented natively in Rust.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const UPDATED_EVENT: &str = "fleet-specs-updated";
const MAX_OUTPUT_CHARS: usize = 8000;

static SPEC_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn spec_guard() -> &'static Mutex<()> {
    SPEC_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetSpec {
    pub id: String,
    pub title: String,
    pub scope: String,
    pub acceptance_criteria: Vec<String>,
    pub depends_on: Vec<String>,
    pub workspace_path: String,
    pub verification_cmd: Option<String>,
    pub agent_kind: String, // "claude" | "codex" | "opencode" | "hermes" | "custom"
    pub status: String,     // "draft" | "ready" | "running" | "verifying" | "passed" | "failed" | "blocked"
    pub branch_hint: Option<String>,
    pub last_verified_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub blocked_by: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertSpecInput {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub workspace_path: String,
    #[serde(default)]
    pub verification_cmd: Option<String>,
    #[serde(default = "default_agent")]
    pub agent_kind: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub branch_hint: Option<String>,
}

fn default_agent() -> String { "claude".into() }
fn default_status() -> String { "draft".into() }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerificationRun {
    pub run_id: String,
    pub spec_id: String,
    pub command: String,
    pub status: String, // "passed" | "failed"
    pub exit_code: i32,
    pub git_branch: Option<String>,
    pub git_head: Option<String>,
    pub git_dirty: bool,
    pub output_tail: String,
    pub started_at: String,
    pub finished_at: String,
}

fn db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("fleet-specs.db"))
}

fn open_db() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    open_db_at(&path)
}

fn open_db_at(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("open fleet-specs db: {e}"))?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS fleet_specs (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            scope TEXT NOT NULL DEFAULT '',
            acceptance_criteria TEXT NOT NULL DEFAULT '[]',
            depends_on TEXT NOT NULL DEFAULT '[]',
            workspace_path TEXT NOT NULL,
            verification_cmd TEXT,
            agent_kind TEXT NOT NULL DEFAULT 'claude',
            status TEXT NOT NULL DEFAULT 'draft',
            branch_hint TEXT,
            last_verified_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS fleet_runs (
            run_id TEXT PRIMARY KEY,
            spec_id TEXT NOT NULL,
            command TEXT NOT NULL,
            status TEXT NOT NULL,
            exit_code INTEGER NOT NULL,
            git_branch TEXT,
            git_head TEXT,
            git_dirty INTEGER NOT NULL DEFAULT 0,
            output_tail TEXT NOT NULL DEFAULT '',
            started_at TEXT NOT NULL,
            finished_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_fleet_runs_spec ON fleet_runs(spec_id);
        "#,
    )
    .map_err(|e| format!("init fleet-specs schema: {e}"))?;
    Ok(conn)
}

fn git_snapshot(workspace: &str) -> (Option<String>, Option<String>, bool) {
    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(workspace)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let head = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(workspace)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(workspace)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false);
    (branch, head, dirty)
}

fn load_specs_with_conn(conn: &Connection) -> Result<Vec<FleetSpec>, String> {
    let mut stmt = conn
        .prepare("SELECT id, title, scope, acceptance_criteria, depends_on, workspace_path, verification_cmd, agent_kind, status, branch_hint, last_verified_at, created_at, updated_at FROM fleet_specs ORDER BY updated_at DESC")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query_map([], |r| {
            let ac: String = r.get(3)?;
            let deps: String = r.get(4)?;
            Ok(FleetSpec {
                id: r.get(0)?,
                title: r.get(1)?,
                scope: r.get(2)?,
                acceptance_criteria: serde_json::from_str(&ac).unwrap_or_default(),
                depends_on: serde_json::from_str(&deps).unwrap_or_default(),
                workspace_path: r.get(5)?,
                verification_cmd: r.get(6)?,
                agent_kind: r.get(7)?,
                status: r.get(8)?,
                branch_hint: r.get(9)?,
                last_verified_at: r.get(10)?,
                created_at: r.get(11)?,
                updated_at: r.get(12)?,
                blocked_by: vec![],
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    let status_map: std::collections::HashMap<String, String> = rows
        .iter()
        .map(|s| (s.id.clone(), s.status.clone()))
        .collect();
    for spec in &mut rows {
        spec.blocked_by = spec
            .depends_on
            .iter()
            .filter(|dep| status_map.get(*dep).map(|s| s.as_str()) != Some("passed"))
            .cloned()
            .collect();
    }
    Ok(rows)
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn fleet_specs_list() -> Result<Vec<FleetSpec>, String> {
    let _g = spec_guard().lock().map_err(|_| "fleet specs lock poisoned".to_string())?;
    let conn = open_db()?;
    load_specs_with_conn(&conn)
}

pub fn fleet_spec_upsert(app: AppHandle, input: UpsertSpecInput) -> Result<FleetSpec, String> {
    if input.title.trim().is_empty() {
        return Err("Spec title is required".into());
    }
    let spec = {
        let _g = spec_guard().lock().map_err(|_| "fleet specs lock poisoned".to_string())?;
        let conn = open_db()?;
        let id = input
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("spec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let now = Utc::now().to_rfc3339();
        let ac_json = serde_json::to_string(&input.acceptance_criteria).unwrap_or_else(|_| "[]".into());
        let deps_json = serde_json::to_string(&input.depends_on).unwrap_or_else(|_| "[]".into());
        conn.execute(
            r#"INSERT INTO fleet_specs (id, title, scope, acceptance_criteria, depends_on, workspace_path, verification_cmd, agent_kind, status, branch_hint, created_at, updated_at)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
               ON CONFLICT(id) DO UPDATE SET
                 title = excluded.title,
                 scope = excluded.scope,
                 acceptance_criteria = excluded.acceptance_criteria,
                 depends_on = excluded.depends_on,
                 workspace_path = excluded.workspace_path,
                 verification_cmd = excluded.verification_cmd,
                 agent_kind = excluded.agent_kind,
                 status = excluded.status,
                 branch_hint = excluded.branch_hint,
                 updated_at = excluded.updated_at"#,
            params![
                id,
                input.title.trim(),
                input.scope.trim(),
                ac_json,
                deps_json,
                input.workspace_path.trim(),
                input.verification_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                input.agent_kind.trim(),
                input.status.trim(),
                input.branch_hint.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                now,
                now,
            ],
        )
        .map_err(|e| e.to_string())?;
        load_specs_with_conn(&conn)?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| "Spec missing after save".to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(spec)
}

pub fn fleet_spec_delete(app: AppHandle, id: String) -> Result<(), String> {
    {
        let _g = spec_guard().lock().map_err(|_| "fleet specs lock poisoned".to_string())?;
        let conn = open_db()?;
        conn.execute("DELETE FROM fleet_specs WHERE id = ?1", params![&id]).map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM fleet_runs WHERE spec_id = ?1", params![&id]).map_err(|e| e.to_string())?;
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

pub fn fleet_spec_runs(spec_id: Option<String>) -> Result<Vec<VerificationRun>, String> {
    let _g = spec_guard().lock().map_err(|_| "fleet specs lock poisoned".to_string())?;
    let conn = open_db()?;
    let (sql, param): (&str, Option<String>) = match spec_id.filter(|s| !s.is_empty()) {
        Some(id) => (
            "SELECT run_id, spec_id, command, status, exit_code, git_branch, git_head, git_dirty, output_tail, started_at, finished_at FROM fleet_runs WHERE spec_id = ?1 ORDER BY finished_at DESC LIMIT 50",
            Some(id),
        ),
        None => (
            "SELECT run_id, spec_id, command, status, exit_code, git_branch, git_head, git_dirty, output_tail, started_at, finished_at FROM fleet_runs ORDER BY finished_at DESC LIMIT 50",
            None,
        ),
    };
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mapper = |r: &rusqlite::Row<'_>| {
        Ok(VerificationRun {
            run_id: r.get(0)?,
            spec_id: r.get(1)?,
            command: r.get(2)?,
            status: r.get(3)?,
            exit_code: r.get(4)?,
            git_branch: r.get(5)?,
            git_head: r.get(6)?,
            git_dirty: r.get::<_, i32>(7)? != 0,
            output_tail: r.get(8)?,
            started_at: r.get(9)?,
            finished_at: r.get(10)?,
        })
    };
    let rows = match param {
        Some(p) => stmt.query_map(params![p], mapper).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
        None => stmt.query_map([], mapper).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>(),
    }
    .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub async fn fleet_spec_verify(app: AppHandle, spec_id: String) -> Result<VerificationRun, String> {
    let spec = {
        let _g = spec_guard().lock().map_err(|_| "fleet specs lock poisoned".to_string())?;
        let conn = open_db()?;
        load_specs_with_conn(&conn)?
            .into_iter()
            .find(|s| s.id == spec_id)
            .ok_or_else(|| format!("Spec '{spec_id}' not found"))?
    };

    let cmd = spec
        .verification_cmd
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "This spec has no verification command configured".to_string())?;
    let workspace = spec.workspace_path.clone();
    if !Path::new(&workspace).is_dir() {
        return Err(format!("Workspace directory does not exist: {workspace}"));
    }

    let run = tokio::task::spawn_blocking(move || -> Result<VerificationRun, String> {
        let started_at = Utc::now().to_rfc3339();
        let (git_branch, git_head, git_dirty) = git_snapshot(&workspace);
        #[cfg(windows)]
        let output = Command::new("cmd").args(["/C", &cmd]).current_dir(&workspace).output();
        #[cfg(not(windows))]
        let output = Command::new("sh").args(["-c", &cmd]).current_dir(&workspace).output();

        let (exit_code, combined) = match output {
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                let mut text = String::from_utf8_lossy(&out.stdout).to_string();
                let err = String::from_utf8_lossy(&out.stderr);
                if !err.is_empty() {
                    if !text.is_empty() { text.push('\n'); }
                    text.push_str(&err);
                }
                (code, text)
            }
            Err(e) => (-1, format!("Failed to spawn verification command: {e}")),
        };

        let tail = if combined.chars().count() > MAX_OUTPUT_CHARS {
            let skip = combined.chars().count() - MAX_OUTPUT_CHARS;
            format!("... (truncated)\n{}", combined.chars().skip(skip).collect::<String>())
        } else {
            combined
        };
        let status = if exit_code == 0 { "passed" } else { "failed" }.to_string();
        let finished_at = Utc::now().to_rfc3339();
        let run_id = format!("vrun-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);

        let _g = spec_guard().lock().map_err(|_| "fleet specs lock poisoned".to_string())?;
        let conn = open_db()?;
        conn.execute(
            "INSERT INTO fleet_runs (run_id, spec_id, command, status, exit_code, git_branch, git_head, git_dirty, output_tail, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![run_id, spec.id, cmd, status, exit_code, git_branch, git_head, if git_dirty { 1 } else { 0 }, tail, started_at, finished_at],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE fleet_specs SET status = ?2, last_verified_at = ?3, updated_at = ?3 WHERE id = ?1",
            params![spec.id, status, finished_at],
        )
        .map_err(|e| e.to_string())?;

        Ok(VerificationRun {
            run_id,
            spec_id: spec.id,
            command: cmd,
            status,
            exit_code,
            git_branch,
            git_head,
            git_dirty,
            output_tail: tail,
            started_at,
            finished_at,
        })
    })
    .await
    .map_err(|_| "Verification task interrupted".to_string())??;

    let _ = app.emit(UPDATED_EVENT, ());
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_dependency_blockers_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db_at(&dir.path().join("fs.db")).unwrap();
        conn.execute(
            "INSERT INTO fleet_specs (id, title, workspace_path, status, created_at, updated_at) VALUES ('a', 'Base', '.', 'running', '1', '1')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO fleet_specs (id, title, depends_on, workspace_path, status, created_at, updated_at) VALUES ('b', 'Dependent', '[\"a\"]', '.', 'ready', '2', '2')",
            [],
        ).unwrap();
        let specs = load_specs_with_conn(&conn).unwrap();
        let b = specs.iter().find(|s| s.id == "b").unwrap();
        assert_eq!(b.blocked_by, vec!["a"]);
    }
}
