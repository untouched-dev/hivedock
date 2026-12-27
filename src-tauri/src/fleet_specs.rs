//! Spec Engine & Independent Verification Fleet (Agora-native, zero `rusqlite`).
//!
//! Persisted in Agora PostgreSQL (`hd_specs`, `hd_spec_runs`) when connected,
//! or an in-memory store for offline unit tests. Verification commands and
//! queued tasks execute through `crate::sandbox::run_isolated_command` with
//! stripped secrets, hard timeouts, bounded output, and optional git worktree
//! isolation.

use crate::agora::{block_on_agora, AgoraHub, PgInt};
use crate::sandbox;
use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "fleet-specs-updated";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetSpec {
    pub id: String,
    pub title: String,
    pub scope: String,
    pub acceptance_criteria: Vec<String>,
    pub depends_on: Vec<String>,
    pub workspace_path: String,
    pub verification_cmd: Option<String>,
    pub agent_kind: String,
    pub status: String,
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
    pub status: String,
    pub exit_code: i32,
    pub git_branch: Option<String>,
    pub git_head: Option<String>,
    pub git_dirty: bool,
    pub output_tail: String,
    pub started_at: String,
    pub finished_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetTask {
    pub id: String,
    pub title: String,
    pub description: String,
    pub agent_kind: String,
    pub workspace_path: String,
    pub sandbox_mode: String,
    pub branch_name: Option<String>,
    pub command: String,
    pub status: String,
    pub priority: String,
    pub spec_id: Option<String>,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertTaskInput {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_agent")]
    pub agent_kind: String,
    pub workspace_path: String,
    #[serde(default = "default_sandbox")]
    pub sandbox_mode: String,
    #[serde(default)]
    pub branch_name: Option<String>,
    pub command: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default)]
    pub spec_id: Option<String>,
}

fn default_sandbox() -> String { "directory".into() }
fn default_priority() -> String { "medium".into() }

#[derive(Default)]
struct MemFleet {
    specs: Vec<FleetSpec>,
    runs: Vec<VerificationRun>,
    tasks: Vec<FleetTask>,
}

fn mem() -> &'static Mutex<MemFleet> {
    static S: OnceLock<Mutex<MemFleet>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(MemFleet::default()))
}

fn compute_blockers(specs: &mut [FleetSpec]) {
    let status_map: HashMap<String, String> = specs
        .iter()
        .map(|s| (s.id.clone(), s.status.clone()))
        .collect();
    for spec in specs.iter_mut() {
        spec.blocked_by = spec
            .depends_on
            .iter()
            .filter(|dep| status_map.get(*dep).map(|s| s.as_str()) != Some("passed"))
            .cloned()
            .collect();
    }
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

// ── Public Spec API ──────────────────────────────────────────────────────────

pub fn fleet_specs_list() -> Result<Vec<FleetSpec>, String> {
    let mut specs = if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, title, scope, acceptance_criteria_json, depends_on_json, workspace_path, verify_cmd, branch, status, last_verified_at, created_at, updated_at
             FROM hd_specs ORDER BY updated_at DESC",
            &[],
        ))?;
        rows.into_iter()
            .map(|r| FleetSpec {
                id: r.get(0),
                title: r.get(1),
                scope: r.get(2),
                acceptance_criteria: serde_json::from_str(&r.get::<_, String>(3)).unwrap_or_default(),
                depends_on: serde_json::from_str(&r.get::<_, String>(4)).unwrap_or_default(),
                workspace_path: r.get(5),
                verification_cmd: Some(r.get::<_, String>(6)).filter(|s| !s.is_empty()),
                agent_kind: "claude".into(),
                branch_hint: r.get(7),
                status: r.get(8),
                last_verified_at: r.get(9),
                created_at: r.get(10),
                updated_at: r.get(11),
                blocked_by: vec![],
            })
            .collect::<Vec<_>>()
    } else {
        mem().lock().map_err(|_| "lock poisoned")?.specs.clone()
    };
    compute_blockers(&mut specs);
    Ok(specs)
}

pub fn fleet_spec_upsert(app: AppHandle, input: UpsertSpecInput) -> Result<FleetSpec, String> {
    if input.title.trim().is_empty() {
        return Err("Spec title is required".into());
    }
    let id = input
        .id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("spec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    let now = Utc::now().to_rfc3339();
    let ac_json = serde_json::to_string(&input.acceptance_criteria).unwrap_or_else(|_| "[]".into());
    let deps_json = serde_json::to_string(&input.depends_on).unwrap_or_else(|_| "[]".into());
    let vcmd = input.verification_cmd.clone().unwrap_or_default();

    let spec = FleetSpec {
        id: id.clone(),
        title: input.title.trim().into(),
        scope: input.scope.trim().into(),
        acceptance_criteria: input.acceptance_criteria,
        depends_on: input.depends_on,
        workspace_path: input.workspace_path.trim().into(),
        verification_cmd: input.verification_cmd.filter(|s| !s.trim().is_empty()),
        agent_kind: input.agent_kind.trim().into(),
        status: input.status.trim().into(),
        branch_hint: input.branch_hint,
        last_verified_at: None,
        created_at: now.clone(),
        updated_at: now.clone(),
        blocked_by: vec![],
    };

    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_specs (id, project_id, title, scope, acceptance_criteria_json, workspace_path, verify_cmd, branch, depends_on_json, status, last_verified_at, created_at, updated_at)
             VALUES ($1,NULL,$2,$3,$4,$5,$6,$7,$8,$9,NULL,$10,$11)
             ON CONFLICT (id) DO UPDATE SET title=$2, scope=$3, acceptance_criteria_json=$4, workspace_path=$5, verify_cmd=$6, branch=$7, depends_on_json=$8, status=$9, updated_at=$11",
            &[&id, &spec.title, &spec.scope, &ac_json, &spec.workspace_path, &vcmd, &spec.branch_hint, &deps_json, &spec.status, &now, &now],
        ))?;
    } else {
        let mut s = mem().lock().map_err(|_| "lock poisoned")?;
        s.specs.retain(|x| x.id != id);
        s.specs.push(spec);
    }

    let _ = app.emit(UPDATED_EVENT, ());
    fleet_specs_list()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "Spec missing after save".into())
}

pub fn fleet_spec_delete(app: AppHandle, id: String) -> Result<(), String> {
    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute("DELETE FROM hd_specs WHERE id = $1", &[&id]))?;
        block_on_agora(hub.pg.execute("DELETE FROM hd_spec_runs WHERE spec_id = $1", &[&id]))?;
    } else {
        let mut s = mem().lock().map_err(|_| "lock poisoned")?;
        s.specs.retain(|x| x.id != id);
        s.runs.retain(|r| r.spec_id != id);
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

pub fn fleet_spec_runs(spec_id: Option<String>) -> Result<Vec<VerificationRun>, String> {
    let filter = spec_id.filter(|s| !s.is_empty());
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, spec_id, exit_code, passed, output_tail, git_branch, git_head, git_dirty, created_at
             FROM hd_spec_runs ORDER BY created_at DESC LIMIT 50",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| {
                let passed = r.get::<_, PgInt>(3).0 != 0;
                let ts: String = r.get(8);
                VerificationRun {
                    run_id: r.get(0),
                    spec_id: r.get(1),
                    command: String::new(),
                    status: if passed { "passed" } else { "failed" }.into(),
                    exit_code: r.get::<_, PgInt>(2).0 as i32,
                    output_tail: r.get(4),
                    git_branch: r.get(5),
                    git_head: r.get(6),
                    git_dirty: r.get::<_, PgInt>(7).0 != 0,
                    started_at: ts.clone(),
                    finished_at: ts,
                }
            })
            .filter(|r| filter.as_deref().map_or(true, |id| r.spec_id == id))
            .collect());
    }
    Ok(mem()
        .lock()
        .map_err(|_| "lock poisoned")?
        .runs
        .iter()
        .filter(|r| filter.as_deref().map_or(true, |id| r.spec_id == id))
        .cloned()
        .collect())
}

pub async fn fleet_spec_verify(app: AppHandle, spec_id: String) -> Result<VerificationRun, String> {
    let spec = fleet_specs_list()?
        .into_iter()
        .find(|s| s.id == spec_id)
        .ok_or_else(|| format!("Spec '{spec_id}' not found"))?;
    let cmd = spec
        .verification_cmd
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "This spec has no verification command configured".to_string())?;
    let ws = Path::new(&spec.workspace_path);
    if !ws.is_dir() {
        return Err(format!("Workspace directory does not exist: {}", spec.workspace_path));
    }

    let started_at = Utc::now().to_rfc3339();
    let (git_branch, git_head, git_dirty) = git_snapshot(&spec.workspace_path);

    let res = sandbox::run_isolated_command(
        "sh",
        &["-c".into(), cmd.clone()],
        ws,
        sandbox::DEFAULT_TIMEOUT_SECS,
        &HashMap::new(),
    )
    .await?;

    let combined = if res.stderr_tail.is_empty() {
        res.stdout_tail
    } else if res.stdout_tail.is_empty() {
        res.stderr_tail
    } else {
        format!("{}\n{}", res.stdout_tail, res.stderr_tail)
    };
    let passed = res.exit_code == 0 && !res.timed_out;
    let status = if passed { "passed" } else { "failed" }.to_string();
    let finished_at = Utc::now().to_rfc3339();
    let run_id = format!("vrun-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);

    let run = VerificationRun {
        run_id: run_id.clone(),
        spec_id: spec.id.clone(),
        command: cmd,
        status: status.clone(),
        exit_code: res.exit_code,
        git_branch: git_branch.clone(),
        git_head: git_head.clone(),
        git_dirty,
        output_tail: combined.clone(),
        started_at,
        finished_at: finished_at.clone(),
    };

    if let Some(hub) = AgoraHub::try_global() {
        let code_p = PgInt(res.exit_code as i64);
        let pass_p = PgInt(if passed { 1 } else { 0 });
        let dirty_p = PgInt(if git_dirty { 1 } else { 0 });
        let dur_p = PgInt(res.duration_ms);
        hub.pg
            .execute(
                "INSERT INTO hd_spec_runs (id, spec_id, exit_code, passed, output_tail, git_branch, git_head, git_dirty, duration_ms, created_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
                &[&run_id, &spec.id, &code_p, &pass_p, &combined, &git_branch, &git_head, &dirty_p, &dur_p, &finished_at],
            )
            .await?;
        hub.pg
            .execute(
                "UPDATE hd_specs SET status = $1, last_verified_at = $2, updated_at = $2 WHERE id = $3",
                &[&status, &finished_at, &spec.id],
            )
            .await?;
    } else {
        let mut s = mem().lock().map_err(|_| "lock poisoned")?;
        if let Some(sp) = s.specs.iter_mut().find(|x| x.id == spec.id) {
            sp.status = status;
            sp.last_verified_at = Some(finished_at.clone());
            sp.updated_at = finished_at;
        }
        s.runs.insert(0, run.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(run)
}

// ── Public Task API (backed by in-mem or Agora `hd_jobs`) ────────────────────

pub fn fleet_tasks_list() -> Result<Vec<FleetTask>, String> {
    Ok(mem().lock().map_err(|_| "lock poisoned")?.tasks.clone())
}

pub fn fleet_task_upsert(app: AppHandle, input: UpsertTaskInput) -> Result<FleetTask, String> {
    if input.title.trim().is_empty() || input.command.trim().is_empty() {
        return Err("Task title and command are required".into());
    }
    let id = input
        .id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    let now = Utc::now().to_rfc3339();
    let task = FleetTask {
        id: id.clone(),
        title: input.title.trim().into(),
        description: input.description.trim().into(),
        agent_kind: input.agent_kind.trim().into(),
        workspace_path: input.workspace_path.trim().into(),
        sandbox_mode: input.sandbox_mode.trim().into(),
        branch_name: input.branch_name,
        command: input.command.trim().into(),
        status: "queued".into(),
        priority: input.priority.trim().into(),
        spec_id: input.spec_id,
        exit_code: None,
        output_tail: String::new(),
        created_at: now.clone(),
        updated_at: now,
    };
    {
        let mut s = mem().lock().map_err(|_| "lock poisoned")?;
        s.tasks.retain(|x| x.id != id);
        s.tasks.insert(0, task.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(task)
}

pub fn fleet_task_delete(app: AppHandle, id: String) -> Result<(), String> {
    mem().lock().map_err(|_| "lock poisoned")?.tasks.retain(|x| x.id != id);
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

pub async fn fleet_task_run(app: AppHandle, task_id: String) -> Result<FleetTask, String> {
    let task = fleet_tasks_list()?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| format!("Task '{task_id}' not found"))?;
    if !Path::new(&task.workspace_path).is_dir() {
        return Err(format!("Workspace directory does not exist: {}", task.workspace_path));
    }

    let mut run_dir = Path::new(&task.workspace_path).to_path_buf();
    let mut worktree_created = false;
    if task.sandbox_mode == "worktree" {
        if let Ok(wt_root) = sandbox::worktree_root() {
            let wt_dir = wt_root.join(format!("wt-{}", task.id));
            let branch = task
                .branch_name
                .clone()
                .unwrap_or_else(|| format!("hivedock/{}", task.id));
            let _ = fs::remove_dir_all(&wt_dir);
            if let Ok(o) = Command::new("git")
                .args(["worktree", "add", "-B", &branch, wt_dir.to_str().unwrap_or("")])
                .current_dir(&task.workspace_path)
                .output()
            {
                if o.status.success() {
                    run_dir = wt_dir;
                    worktree_created = true;
                }
            }
        }
    }

    let res = sandbox::run_isolated_command(
        "sh",
        &["-c".into(), task.command.clone()],
        &run_dir,
        sandbox::DEFAULT_TIMEOUT_SECS,
        &HashMap::new(),
    )
    .await?;

    if worktree_created {
        let _ = Command::new("git")
            .args(["worktree", "remove", "--force", run_dir.to_str().unwrap_or("")])
            .current_dir(&task.workspace_path)
            .output();
    }

    let tail = if res.stderr_tail.is_empty() {
        res.stdout_tail
    } else if res.stdout_tail.is_empty() {
        res.stderr_tail
    } else {
        format!("{}\n{}", res.stdout_tail, res.stderr_tail)
    };
    let status = if res.exit_code == 0 && !res.timed_out {
        "completed"
    } else {
        "failed"
    };
    let now = Utc::now().to_rfc3339();
    let out = {
        let mut s = mem().lock().map_err(|_| "lock poisoned")?;
        let t = s
            .tasks
            .iter_mut()
            .find(|x| x.id == task_id)
            .ok_or_else(|| "Task disappeared".to_string())?;
        t.status = status.into();
        t.exit_code = Some(res.exit_code);
        t.output_tail = tail;
        t.updated_at = now;
        t.clone()
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_dependency_blockers_accurately() {
        let mut specs = vec![
            FleetSpec {
                id: "a".into(),
                title: "Base".into(),
                scope: String::new(),
                acceptance_criteria: vec![],
                depends_on: vec![],
                workspace_path: ".".into(),
                verification_cmd: None,
                agent_kind: "claude".into(),
                status: "running".into(),
                branch_hint: None,
                last_verified_at: None,
                created_at: "1".into(),
                updated_at: "1".into(),
                blocked_by: vec![],
            },
            FleetSpec {
                id: "b".into(),
                title: "Dependent".into(),
                scope: String::new(),
                acceptance_criteria: vec![],
                depends_on: vec!["a".into()],
                workspace_path: ".".into(),
                verification_cmd: None,
                agent_kind: "claude".into(),
                status: "ready".into(),
                branch_hint: None,
                last_verified_at: None,
                created_at: "2".into(),
                updated_at: "2".into(),
                blocked_by: vec![],
            },
        ];
        compute_blockers(&mut specs);
        assert_eq!(specs[1].blocked_by, vec!["a"]);
    }
}
