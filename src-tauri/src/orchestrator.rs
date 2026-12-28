//! Production-ready multi-agent orchestrator foundation.
//!
//! Persistent (SQLite) agent roster + custom/external runner registry — the data
//! model the operator/team/task/review/push pipeline builds on. This replaces the
//! ephemeral in-memory MVP scaffolding: every agent config and custom runner is
//! stored on disk and survives restarts.
//!
//! Design notes:
//! - `AgentConfig` is the unit the operator assembles into a team and assigns to
//!   tasks. It carries role, model, skills, system prompt, memory binding, the
//!   runner it uses, and permission scopes — everything a runner needs to act as
//!   a first-class team member.
//! - `CustomRunner` makes external runners addable: `kind == "cli"` runs a local
//!   binary (merged into the runner presets), `kind == "remote"` targets an HTTP
//!   MCP endpoint.
//! - Core functions take an explicit DB path so tests exercise the real code
//!   against a temp DB; the public wrappers bind the default on-disk location.
//! - Storage follows the existing sandbox/tsk convention (rusqlite + WAL +
//!   `data_json` blobs) for consistency with the rest of the engine.

use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A persistent agent definition: role, model, skills, system prompt, memory
/// binding, runner and permissions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentConfig {
    pub id: String,
    pub name: String,
    /// operator | planner | worker | reviewer | pusher | custom
    pub role: String,
    /// LLM model id routed through the gateway ("auto" or a concrete model).
    pub model: String,
    /// Runner id: a built-in preset (claude/codex/gemini/opencode/…) or a custom
    /// runner registered here.
    pub runner: String,
    /// Assigned shared-skill names the agent may use.
    pub skills: Vec<String>,
    /// Per-agent system prompt injected on top of the runner default.
    pub system_prompt: String,
    /// Whether this agent reads/writes the shared HiveDock memory.
    pub memory_enabled: bool,
    /// Permission scopes (e.g. ["mcp:read","memory:read","memory:write"]).
    pub permissions: Vec<String>,
    /// active | idle | archived
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Input for creating/updating an agent. `id` is optional (generated when empty).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertAgentInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_runner")]
    pub runner: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default = "default_true")]
    pub memory_enabled: bool,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_role() -> String {
    "worker".into()
}
fn default_model() -> String {
    "auto".into()
}
fn default_runner() -> String {
    "claude".into()
}
fn default_true() -> bool {
    true
}
fn default_status() -> String {
    "active".into()
}

/// A persistent custom/external runner. `cli` runs a local binary and is merged
/// into the runner presets; `remote` targets an HTTP MCP endpoint.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomRunner {
    pub id: String,
    pub label: String,
    /// cli | remote
    pub kind: String,
    /// Binary name/path for cli runners.
    pub binary: String,
    pub base_args: Vec<String>,
    pub resume_flag: Option<String>,
    /// HTTP(S) MCP endpoint for remote runners.
    pub endpoint: Option<String>,
    pub mcp_config_hint: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Input for creating/updating a custom runner.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertRunnerInput {
    #[serde(default)]
    pub id: Option<String>,
    pub label: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub binary: String,
    #[serde(default)]
    pub base_args: Vec<String>,
    #[serde(default)]
    pub resume_flag: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub mcp_config_hint: String,
}

fn default_kind() -> String {
    "cli".into()
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for c in input.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!("x{}", Utc::now().timestamp_millis())
    } else {
        trimmed
    }
}

pub fn orchestrator_db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::data_root()?.join("orchestrator.sqlite3"))
}

fn open_db(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS orch_agents (
             id TEXT PRIMARY KEY,
             data_json TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS orch_runners (
             id TEXT PRIMARY KEY,
             data_json TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS orch_teams (
             id TEXT PRIMARY KEY,
             data_json TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS orch_tasks (
             id TEXT PRIMARY KEY,
             data_json TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn row_to_agent(raw: &str) -> Result<AgentConfig, String> {
    serde_json::from_str::<AgentConfig>(raw).map_err(|e| e.to_string())
}

fn row_to_runner(raw: &str) -> Result<CustomRunner, String> {
    serde_json::from_str::<CustomRunner>(raw).map_err(|e| e.to_string())
}

// ---------- Agents (core, path-explicit) ----------

pub fn list_agents_in(path: &Path) -> Result<Vec<AgentConfig>, String> {
    let conn = open_db(path)?;
    let mut stmt = conn
        .prepare("SELECT data_json FROM orch_agents ORDER BY updated_at ASC")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter_map(|raw| row_to_agent(&raw).ok())
        .collect();
    Ok(items)
}

pub fn get_agent_in(path: &Path, id: &str) -> Result<Option<AgentConfig>, String> {
    let conn = open_db(path)?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT data_json FROM orch_agents WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .ok();
    raw.map(|s| row_to_agent(&s)).transpose()
}

pub fn upsert_agent_in(path: &Path, input: UpsertAgentInput) -> Result<AgentConfig, String> {
    let conn = open_db(path)?;
    let ts = now();
    let id = match input.id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => format!("agent-{}", slugify(&input.name)),
    };
    let existing = get_agent_in(path, &id)?;
    let agent = AgentConfig {
        id: id.clone(),
        name: input.name.trim().to_string(),
        role: input.role.trim().to_string(),
        model: input.model.trim().to_string(),
        runner: input.runner.trim().to_string(),
        skills: input.skills,
        system_prompt: input.system_prompt,
        memory_enabled: input.memory_enabled,
        permissions: input.permissions,
        status: input.status.trim().to_string(),
        created_at: existing
            .as_ref()
            .map(|a| a.created_at.clone())
            .unwrap_or_else(|| ts.clone()),
        updated_at: ts,
    };
    let raw = serde_json::to_string(&agent).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO orch_agents (id, data_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
        params![agent.id, raw, agent.updated_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(agent)
}

pub fn delete_agent_in(path: &Path, id: &str) -> Result<bool, String> {
    let conn = open_db(path)?;
    let n = conn
        .execute("DELETE FROM orch_agents WHERE id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

// ---------- Agents (public, default DB) ----------

pub fn list_agents() -> Result<Vec<AgentConfig>, String> {
    list_agents_in(&orchestrator_db_path()?)
}

pub fn get_agent(id: &str) -> Result<Option<AgentConfig>, String> {
    get_agent_in(&orchestrator_db_path()?, id)
}

pub fn upsert_agent(input: UpsertAgentInput) -> Result<AgentConfig, String> {
    upsert_agent_in(&orchestrator_db_path()?, input)
}

pub fn delete_agent(id: &str) -> Result<bool, String> {
    delete_agent_in(&orchestrator_db_path()?, id)
}

// ---------- Custom runners (core, path-explicit) ----------

pub fn list_custom_runners_in(path: &Path) -> Result<Vec<CustomRunner>, String> {
    let conn = open_db(path)?;
    let mut stmt = conn
        .prepare("SELECT data_json FROM orch_runners ORDER BY updated_at ASC")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter_map(|raw| row_to_runner(&raw).ok())
        .collect();
    Ok(items)
}

pub fn upsert_custom_runner_in(path: &Path, input: UpsertRunnerInput) -> Result<CustomRunner, String> {
    let kind = input.kind.trim().to_lowercase();
    if kind != "cli" && kind != "remote" {
        return Err(format!("unknown runner kind '{kind}' (expected cli or remote)"));
    }
    if kind == "cli" && input.binary.trim().is_empty() {
        return Err("cli runner requires a binary".into());
    }
    if kind == "remote" && input.endpoint.as_deref().unwrap_or("").trim().is_empty() {
        return Err("remote runner requires an endpoint".into());
    }
    let conn = open_db(path)?;
    let ts = now();
    let id = match input.id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => format!("runner-{}", slugify(&input.label)),
    };
    let existing: Option<CustomRunner> = conn
        .query_row(
            "SELECT data_json FROM orch_runners WHERE id = ?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|raw| row_to_runner(&raw).ok());
    let runner = CustomRunner {
        id: id.clone(),
        label: input.label.trim().to_string(),
        kind,
        binary: input.binary.trim().to_string(),
        base_args: input.base_args,
        resume_flag: input.resume_flag,
        endpoint: input.endpoint,
        mcp_config_hint: input.mcp_config_hint,
        created_at: existing.map(|r| r.created_at).unwrap_or_else(|| ts.clone()),
        updated_at: ts,
    };
    let raw = serde_json::to_string(&runner).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO orch_runners (id, data_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
        params![runner.id, raw, runner.updated_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(runner)
}

pub fn delete_custom_runner_in(path: &Path, id: &str) -> Result<bool, String> {
    let conn = open_db(path)?;
    let n = conn
        .execute("DELETE FROM orch_runners WHERE id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

/// Map a persistent custom CLI runner into a `RunnerPreset` so it merges with the
/// built-in presets and is consumable everywhere (hub tool, WebUI, task engine).
pub fn custom_runner_presets_in(path: &Path) -> Vec<crate::runner_engine::RunnerPreset> {
    list_custom_runners_in(path)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.kind == "cli")
        .map(|r| crate::runner_engine::RunnerPreset {
            id: r.id.clone(),
            label: if r.label.trim().is_empty() {
                r.id.clone()
            } else {
                r.label.clone()
            },
            binary: r.binary.clone(),
            base_args: r.base_args.clone(),
            resume_flag: r.resume_flag.clone(),
            mcp_config_hint: r.mcp_config_hint.clone(),
            installed: true,
            binary_path: Some(r.binary.clone()),
        })
        .collect()
}

// ---------- Custom runners (public, default DB) ----------

pub fn list_custom_runners() -> Result<Vec<CustomRunner>, String> {
    list_custom_runners_in(&orchestrator_db_path()?)
}

pub fn upsert_custom_runner(input: UpsertRunnerInput) -> Result<CustomRunner, String> {
    upsert_custom_runner_in(&orchestrator_db_path()?, input)
}

pub fn delete_custom_runner(id: &str) -> Result<bool, String> {
    delete_custom_runner_in(&orchestrator_db_path()?, id)
}

pub fn custom_runner_presets() -> Vec<crate::runner_engine::RunnerPreset> {
    custom_runner_presets_in(&orchestrator_db_path().unwrap_or_else(|_| PathBuf::from(":memory:")))
}

/// JSON view of the whole orchestrator roster (agents + custom runners).
pub fn orchestrator_status() -> Result<Value, String> {
    let agents = list_agents()?;
    let runners = list_custom_runners()?;
    Ok(json!({
        "agents": agents,
        "custom_runners": runners,
        "agent_count": agents.len(),
        "custom_runner_count": runners.len(),
    }))
}

// ---------- Teams ----------

/// A persistent team: the unit the operator assembles (or auto-builds from a
/// repo/plan) and runs the task pipeline against.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
    /// repo | plan | manual
    pub source: String,
    pub repo_path: Option<String>,
    pub plan: Option<String>,
    pub agent_ids: Vec<String>,
    /// Default sandbox tier for this team's tasks (container | os_native | worktree).
    pub tier: String,
    pub policy_id: String,
    /// Whether the pusher step may `git push` the task branch to the remote.
    /// Default false: reviewed commits stay local until the operator opts in.
    pub push_branch: bool,
    /// active | archived
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertTeamInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub repo_path: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default = "default_tier")]
    pub tier: String,
    #[serde(default = "default_policy_id")]
    pub policy_id: String,
    #[serde(default)]
    pub push_branch: bool,
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_tier() -> String {
    "container".into()
}
fn default_policy_id() -> String {
    "pol-standard".into()
}
fn default_workers() -> usize {
    2
}
fn default_feat() -> String {
    "feat".into()
}
fn default_priority() -> String {
    "medium".into()
}

pub fn list_teams_in(path: &Path) -> Result<Vec<Team>, String> {
    let conn = open_db(path)?;
    let mut stmt = conn
        .prepare("SELECT data_json FROM orch_teams ORDER BY updated_at ASC")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter_map(|raw| serde_json::from_str::<Team>(&raw).ok())
        .collect();
    Ok(items)
}

pub fn get_team_in(path: &Path, id: &str) -> Result<Option<Team>, String> {
    let conn = open_db(path)?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT data_json FROM orch_teams WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .ok();
    raw.map(|s| serde_json::from_str::<Team>(&s).map_err(|e| e.to_string()))
        .transpose()
}

pub fn upsert_team_in(path: &Path, input: UpsertTeamInput) -> Result<Team, String> {
    let conn = open_db(path)?;
    let ts = now();
    let id = match input.id.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => format!("team-{}", slugify(&input.name)),
    };
    if input.name.trim().is_empty() {
        return Err("team name is required".into());
    }
    let existing = get_team_in(path, &id)?;
    let source = if !input.source.trim().is_empty() {
        input.source.trim().to_string()
    } else if input.repo_path.is_some() {
        "repo".into()
    } else if input.plan.is_some() {
        "plan".into()
    } else {
        "manual".into()
    };
    let team = Team {
        id: id.clone(),
        name: input.name.trim().to_string(),
        source,
        repo_path: input.repo_path.filter(|s| !s.trim().is_empty()),
        plan: input.plan.filter(|s| !s.trim().is_empty()),
        agent_ids: input.agent_ids,
        tier: if input.tier.trim().is_empty() {
            default_tier()
        } else {
            input.tier.trim().to_string()
        },
        policy_id: if input.policy_id.trim().is_empty() {
            default_policy_id()
        } else {
            input.policy_id.trim().to_string()
        },
        push_branch: input.push_branch,
        status: input.status.trim().to_string(),
        created_at: existing.map(|t| t.created_at).unwrap_or_else(|| ts.clone()),
        updated_at: ts,
    };
    let raw = serde_json::to_string(&team).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO orch_teams (id, data_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
        params![team.id, raw, team.updated_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(team)
}

pub fn delete_team_in(path: &Path, id: &str) -> Result<bool, String> {
    let tasks = list_tasks_in(path)?;
    if let Some(active) = tasks
        .iter()
        .find(|t| t.team_id == id && !matches!(t.status.as_str(), "pushed" | "cancelled"))
    {
        return Err(format!(
            "team '{id}' still has live pipeline task '{}' ({}); cancel or delete it first",
            active.id, active.status
        ));
    }
    // Terminal task rows (pushed/cancelled) are dead history — the pushed
    // commits live on in git regardless — so deleting the team cascades them.
    let conn = open_db(path)?;
    for task in tasks.iter().filter(|t| t.team_id == id) {
        conn.execute("DELETE FROM orch_tasks WHERE id = ?1", params![task.id])
            .map_err(|e| e.to_string())?;
    }
    let n = conn
        .execute("DELETE FROM orch_teams WHERE id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

pub fn list_teams() -> Result<Vec<Team>, String> {
    list_teams_in(&orchestrator_db_path()?)
}
pub fn get_team(id: &str) -> Result<Option<Team>, String> {
    get_team_in(&orchestrator_db_path()?, id)
}
pub fn upsert_team(input: UpsertTeamInput) -> Result<Team, String> {
    upsert_team_in(&orchestrator_db_path()?, input)
}
pub fn delete_team(id: &str) -> Result<bool, String> {
    delete_team_in(&orchestrator_db_path()?, id)
}

// ---------- Auto team build (repo or plan → roster) ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildTeamInput {
    /// Team name; defaults to the repo directory name or the plan's first line.
    #[serde(default)]
    pub name: Option<String>,
    /// Repository the team works on (must exist when given).
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Plan text the team is built from (required when no repo_path).
    #[serde(default)]
    pub plan: Option<String>,
    /// Number of worker agents (1..=8).
    #[serde(default = "default_workers")]
    pub workers: usize,
    /// Default runner for generated agents (preset id or custom runner id).
    #[serde(default = "default_runner")]
    pub runner: String,
    /// Default model for generated agents ("auto" or a concrete model id).
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_tier")]
    pub tier: String,
    #[serde(default = "default_policy_id")]
    pub policy_id: String,
}

/// Deterministic role blueprint the auto-build stamps onto every agent:
/// role, system prompt, clean skill set and permission scopes.
fn role_blueprint(role: &str) -> (&'static str, &'static [&'static str], &'static [&'static str]) {
    match role {
        "planner" => (
            "You are the planner agent of a HiveDock team. Decompose the repository or plan into \
             concrete tasks with acceptance criteria and create them via the `task_create` hub tool. \
             Do not implement code yourself; assign work to workers and keep the pipeline moving.",
            &["planning", "architecture"],
            &["mcp:read", "workspace:write", "memory:read", "memory:write"],
        ),
        "worker" => (
            "You are a worker agent of a HiveDock team. You execute exactly one assigned task at a \
             time: implement it precisely, honour the acceptance criteria, run verification, and \
             never push or merge — a reviewer approves and the pusher commits. Report blockers \
             clearly in your output.",
            &[],
            &["mcp:read", "workspace:write", "runner:exec", "memory:read", "memory:write"],
        ),
        "reviewer" => (
            "You are the reviewer agent of a HiveDock team. You verify completed work against the \
             acceptance criteria: inspect the diff, report concrete defects with file and line, \
             then record the verdict via the `task_review` hub tool (approved=true/false with a \
             note). You never modify code yourself.",
            &["code-review"],
            &["mcp:read", "workspace:write", "memory:read"],
        ),
        "pusher" => (
            "You are the pusher agent of a HiveDock team. You commit only work that passed review: \
             verify the review verdict, commit the reviewed changes cleanly, and push the task \
             branch only when the team's push_branch policy allows it. You never start new work.",
            &["git"],
            &["mcp:read", "workspace:write", "memory:read", "memory:write"],
        ),
        _ => (
            "You are a custom agent of a HiveDock team. Follow the operator's instructions.",
            &[],
            &["mcp:read"],
        ),
    }
}

fn agent_id_for(team_slug: &str, role: &str, index: Option<usize>) -> String {
    match index {
        Some(i) => format!("agent-{team_slug}-{role}-{i}"),
        None => format!("agent-{team_slug}-{role}"),
    }
}

/// Auto-build a team from a repo path and/or plan text: creates the full
/// deterministic roster (planner, N workers, reviewer, pusher) as persistent
/// agent configs — each with role, model, runner, skills, system prompt,
/// memory binding and permissions — and persists the team binding them.
pub fn build_team_in(path: &Path, input: BuildTeamInput) -> Result<Team, String> {
    let repo = input
        .repo_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let plan = input.plan.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if repo.is_none() && plan.is_none() {
        return Err("build_team requires a repo_path or plan text".into());
    }
    if let Some(r) = repo {
        if !Path::new(r).is_dir() {
            return Err(format!("repo_path is not a directory: {r}"));
        }
    }
    let workers = input.workers.clamp(1, 8);
    let runner = if input.runner.trim().is_empty() {
        default_runner()
    } else {
        input.runner.trim().to_string()
    };
    let model = if input.model.trim().is_empty() {
        default_model()
    } else {
        input.model.trim().to_string()
    };

    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| match repo {
            Some(r) => Path::new(r)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "untouched".into()),
            None => plan
                .unwrap_or("plan")
                .lines()
                .next()
                .unwrap_or("plan")
                .trim_start_matches('#')
                .trim()
                .chars()
                .take(48)
                .collect(),
        });
    let team_slug = slugify(&name);
    let team_id = format!("team-{team_slug}");

    let mut agent_ids = Vec::new();
    let mut roster: Vec<(String, Option<usize>)> = vec![("planner".into(), None)];
    for i in 1..=workers {
        roster.push(("worker".into(), Some(i)));
    }
    roster.push(("reviewer".into(), None));
    roster.push(("pusher".into(), None));

    for (role, index) in &roster {
        let (prompt, skills, perms) = role_blueprint(role);
        let label = match index {
            Some(i) => format!("{name} {role} {i}"),
            None => format!("{name} {role}"),
        };
        let agent = upsert_agent_in(
            path,
            UpsertAgentInput {
                id: Some(agent_id_for(&team_slug, role, *index)),
                name: label,
                role: role.to_string(),
                model: model.clone(),
                runner: runner.clone(),
                skills: skills.iter().map(|s| s.to_string()).collect(),
                system_prompt: prompt.to_string(),
                memory_enabled: true,
                permissions: perms.iter().map(|s| s.to_string()).collect(),
                status: "active".into(),
            },
        )?;
        agent_ids.push(agent.id);
    }

    upsert_team_in(
        path,
        UpsertTeamInput {
            id: Some(team_id.clone()),
            name: name.clone(),
            source: if repo.is_some() { "repo" } else { "plan" }.into(),
            repo_path: repo.map(String::from),
            plan: plan.map(String::from),
            agent_ids: agent_ids.clone(),
            tier: if input.tier.trim().is_empty() {
                default_tier()
            } else {
                input.tier.trim().to_string()
            },
            policy_id: if input.policy_id.trim().is_empty() {
                default_policy_id()
            } else {
                input.policy_id.trim().to_string()
            },
            push_branch: false,
            status: "active".into(),
        },
    )
}

pub fn build_team(input: BuildTeamInput) -> Result<Team, String> {
    build_team_in(&orchestrator_db_path()?, input)
}

// ---------- Pipeline tasks ----------

/// A pipeline task inside a team. Lifecycle:
/// open → assigned → running → in_review → approved → pushed,
/// with rejected/failed re-assignable (rework) and cancelled as the off-ramp.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PipelineTask {
    pub id: String,
    pub team_id: String,
    pub title: String,
    pub description: String,
    pub acceptance: String,
    /// feat | fix | refactor | review | test | docs
    pub task_type: String,
    pub priority: String,
    pub status: String,
    pub assigned_agent: Option<String>,
    pub reviewer_agent: Option<String>,
    /// Worker execution task in the tsk engine queue.
    pub tsk_task_id: Option<String>,
    /// Review execution task in the tsk engine queue (auto-created on completion).
    pub review_tsk_task_id: Option<String>,
    pub review_note: Option<String>,
    pub commit_sha: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateTaskInput {
    pub team_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default = "default_feat")]
    pub task_type: String,
    #[serde(default = "default_priority")]
    pub priority: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReviewTaskInput {
    pub approved: bool,
    #[serde(default)]
    pub note: String,
    /// Reviewer agent recording the verdict; defaults to the team's reviewer.
    #[serde(default)]
    pub reviewer_id: Option<String>,
}

/// Statuses in which an agent is considered to hold a task (one-task invariant).
fn is_holding(status: &str) -> bool {
    matches!(status, "assigned" | "running" | "in_review")
}

/// Statuses a task may be (re-)assigned from.
fn is_assignable(status: &str) -> bool {
    matches!(status, "open" | "rejected" | "failed")
}

pub fn list_tasks_in(path: &Path) -> Result<Vec<PipelineTask>, String> {
    let conn = open_db(path)?;
    // `created_at` lives inside the data_json blob, not as a SQL column —
    // order by the indexed updated_at column instead (newest activity first).
    let mut stmt = conn
        .prepare("SELECT data_json FROM orch_tasks ORDER BY updated_at DESC LIMIT 500")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter_map(|raw| serde_json::from_str::<PipelineTask>(&raw).ok())
        .collect();
    Ok(items)
}

pub fn get_task_in(path: &Path, id: &str) -> Result<Option<PipelineTask>, String> {
    let conn = open_db(path)?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT data_json FROM orch_tasks WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .ok();
    raw.map(|s| serde_json::from_str::<PipelineTask>(&s).map_err(|e| e.to_string()))
        .transpose()
}

fn save_task_row(conn: &rusqlite::Connection, task: &PipelineTask) -> Result<(), String> {
    let raw = serde_json::to_string(task).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO orch_tasks (id, data_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
        params![task.id, raw, task.updated_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The task creator writes a task: it lands `open`, unassigned.
pub fn create_task_in(path: &Path, input: CreateTaskInput) -> Result<PipelineTask, String> {
    if input.title.trim().is_empty() {
        return Err("task title is required".into());
    }
    let team = get_team_in(path, &input.team_id.trim())?
        .ok_or_else(|| format!("team '{}' not found", input.team_id))?;
    if team.status != "active" {
        return Err(format!("team '{}' is not active", team.id));
    }
    let ts = now();
    let short = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let task = PipelineTask {
        id: format!("ptask-{}-{}", slugify(&input.title), short),
        team_id: team.id,
        title: input.title.trim().to_string(),
        description: input.description.trim().to_string(),
        acceptance: input.acceptance.trim().to_string(),
        task_type: crate::tsk_engine::slugify(&input.task_type),
        priority: input.priority.trim().to_lowercase(),
        status: "open".into(),
        assigned_agent: None,
        reviewer_agent: None,
        tsk_task_id: None,
        review_tsk_task_id: None,
        review_note: None,
        commit_sha: None,
        created_at: ts.clone(),
        updated_at: ts,
    };
    let conn = open_db(path)?;
    save_task_row(&conn, &task)?;
    Ok(task)
}

/// Compose the worker prompt from the agent config: system prompt, skills,
/// memory binding and the task spec. This is what makes every agent run with
/// its clean role, skills and shared-memory access.
pub fn build_agent_prompt(agent: &AgentConfig, task: &PipelineTask, team: &Team) -> String {
    let mut out = String::new();
    if !agent.system_prompt.trim().is_empty() {
        out.push_str(agent.system_prompt.trim());
        out.push_str("\n\n");
    }
    out.push_str(&format!(
        "# Assigned task: {} ({})\n\n",
        task.title, task.task_type
    ));
    if !task.description.trim().is_empty() {
        out.push_str(&format!("## Description\n{}\n\n", task.description.trim()));
    }
    if !task.acceptance.trim().is_empty() {
        out.push_str(&format!(
            "## Acceptance criteria\n{}\n\n",
            task.acceptance.trim()
        ));
    }
    out.push_str("## Working agreements\n");
    if let Some(repo) = team.repo_path.as_deref() {
        out.push_str(&format!("- Repository: {repo}\n"));
    }
    if !agent.skills.is_empty() {
        out.push_str(&format!(
            "- Assigned skills: {} — use them where relevant.\n",
            agent.skills.join(", ")
        ));
    }
    if agent.memory_enabled {
        out.push_str("- HiveDock shared memory is enabled: recall relevant memories before \
                     starting (`recall_memory`) and save durable decisions/learnings afterwards \
                     (`save_memory`).\n");
    }
    out.push_str("- Work only on this task. Do not push or merge: a reviewer approves, \
                  then the pusher commits.\n");
    out
}

fn reviewer_agent_for(team: &Team, agents: &[AgentConfig]) -> Option<AgentConfig> {
    team.agent_ids
        .iter()
        .filter_map(|id| agents.iter().find(|a| &a.id == id))
        .find(|a| a.role == "reviewer" && a.status == "active")
        .cloned()
}

fn pusher_agent_for(team: &Team, agents: &[AgentConfig]) -> Option<AgentConfig> {
    team.agent_ids
        .iter()
        .filter_map(|id| agents.iter().find(|a| &a.id == id))
        .find(|a| a.role == "pusher" && a.status == "active")
        .cloned()
}

/// Operator assigns exactly one task per agent. Enforces the invariant: an
/// agent may hold no other assigned/running/in-review task. Enqueues the work
/// on the tsk engine with the agent's runner, model and composed prompt.
pub fn assign_task_in(
    orch_path: &Path,
    tsk_path: &Path,
    task_id: &str,
    agent_id: &str,
) -> Result<PipelineTask, String> {
    let mut task = get_task_in(orch_path, task_id)?
        .ok_or_else(|| format!("task '{task_id}' not found"))?;
    if !is_assignable(&task.status) {
        return Err(format!(
            "task '{task_id}' is in status '{}'; only open/rejected/failed tasks can be assigned",
            task.status
        ));
    }
    let agent = get_agent_in(orch_path, agent_id)?
        .ok_or_else(|| format!("agent '{agent_id}' not found"))?;
    if agent.status != "active" {
        return Err(format!("agent '{agent_id}' is not active"));
    }
    let team = get_team_in(orch_path, &task.team_id)?
        .ok_or_else(|| format!("team '{}' not found", task.team_id))?;
    let repo = team
        .repo_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("team '{}' has no repo_path; pipeline tasks need a repository", team.id))?;

    // One-task-per-agent invariant.
    let all = list_tasks_in(orch_path)?;
    if let Some(busy) = all
        .iter()
        .find(|t| t.assigned_agent.as_deref() == Some(agent_id) && is_holding(&t.status))
    {
        return Err(format!(
            "agent '{agent_id}' already holds task '{}' ({}); exactly one task per agent",
            busy.id, busy.status
        ));
    }

    let prompt = build_agent_prompt(&agent, &task, &team);
    let queued = crate::tsk_engine::enqueue_task_in(
        tsk_path,
        crate::tsk_engine::EnqueueTskInput {
            title: task.title.clone(),
            task_type: task.task_type.clone(),
            template_id: None,
            prompt,
            agent_kind: agent.runner.clone(),
            repo_path: repo.to_string(),
            tier: team.tier.clone(),
            policy_id: team.policy_id.clone(),
            verify_cmd: None,
            auto_commit: true,
            branch_name: None,
            priority: if task.priority.is_empty() {
                default_priority()
            } else {
                task.priority.clone()
            },
            // The agent's model rides along: built-ins get `--model <m>`,
            // custom runners get their `{{MODEL}}` placeholder filled.
            model: if agent.model.trim().is_empty() {
                None
            } else {
                Some(agent.model.clone())
            },
        },
    )?;

    let reviewer = reviewer_agent_for(&team, &list_agents_in(orch_path)?);
    task.status = "assigned".into();
    task.assigned_agent = Some(agent.id);
    task.reviewer_agent = reviewer.map(|r| r.id);
    task.tsk_task_id = Some(queued.id);
    task.review_note = None;
    task.updated_at = now();
    let conn = open_db(orch_path)?;
    save_task_row(&conn, &task)?;
    // Wake the worker loop so the assigned task starts right away.
    crate::tsk_engine::notify_queue_changed();
    Ok(task)
}

/// Compose the reviewer prompt: inspect the worker's branch/diff against the
/// acceptance criteria and record the verdict via the `task_review` hub tool.
fn build_review_prompt(reviewer: &AgentConfig, task: &PipelineTask, team: &Team, tsk: &crate::tsk_engine::TskTask) -> String {
    let mut out = String::new();
    if !reviewer.system_prompt.trim().is_empty() {
        out.push_str(reviewer.system_prompt.trim());
        out.push_str("\n\n");
    }
    out.push_str(&format!("# Review assignment: {} ({})\n\n", task.title, task.id));
    if !task.acceptance.trim().is_empty() {
        out.push_str(&format!("## Acceptance criteria\n{}\n\n", task.acceptance.trim()));
    }
    out.push_str("## How to review\n");
    if let Some(repo) = team.repo_path.as_deref() {
        out.push_str(&format!("- Repository: {repo}\n"));
    }
    out.push_str(&format!("- Task branch: `{}`\n", tsk.branch_name));
    if let Some(wt) = tsk.worktree_path.as_deref() {
        out.push_str(&format!("- Worktree: {wt}\n"));
    }
    out.push_str("- Inspect the committed changes (`git log`, `git diff`) and verify every \
                  acceptance criterion.\n");
    out.push_str("- Report concrete defects with file and line references, or confirm the work \
                  is complete.\n");
    out.push_str("- Record your verdict: call the HiveDock hub tool `task_review` with \
                  approved=true/false and a note — or state APPROVED/REJECTED clearly at the \
                  end of your output.\n");
    if reviewer.memory_enabled {
        out.push_str("- Save durable review learnings via `save_memory`.\n");
    }
    out
}

/// Sync pipeline state from the tsk engine. `assigned`→`running` while the
/// worker executes, `succeeded`→`in_review` (and auto-enqueues the reviewer's
/// own task), `failed`→`failed`, `cancelled`→`cancelled`.
pub fn sync_task_in(
    orch_path: &Path,
    tsk_path: &Path,
    task_id: &str,
) -> Result<PipelineTask, String> {
    let mut task = get_task_in(orch_path, task_id)?
        .ok_or_else(|| format!("task '{task_id}' not found"))?;
    if !matches!(task.status.as_str(), "assigned" | "running") {
        return Ok(task);
    }
    let tsk_id = task
        .tsk_task_id
        .as_deref()
        .ok_or_else(|| format!("task '{task_id}' has no tsk execution"))?;
    let tsk = crate::tsk_engine::get_task_in(tsk_path, tsk_id)?;
    match tsk.status.as_str() {
        "queued" => task.status = "assigned".into(),
        "running" => task.status = "running".into(),
        "succeeded" => {
            task.status = "in_review".into();
            // Auto-dispatch the reviewer: enqueue the review execution unless one
            // already exists or the team has no active reviewer.
            if task.review_tsk_task_id.is_none() {
                if let (Some(reviewer_id), Some(team)) = (
                    task.reviewer_agent.as_deref(),
                    get_team_in(orch_path, &task.team_id)?,
                ) {
                    if let Ok(Some(reviewer)) = get_agent_in(orch_path, reviewer_id) {
                        let prompt = build_review_prompt(&reviewer, &task, &team, &tsk);
                        let review_queued = crate::tsk_engine::enqueue_task_in(
                            tsk_path,
                            crate::tsk_engine::EnqueueTskInput {
                                title: format!("Review: {}", task.title),
                                task_type: "review".into(),
                                template_id: None,
                                prompt,
                                agent_kind: reviewer.runner.clone(),
                                repo_path: team
                                    .repo_path
                                    .clone()
                                    .unwrap_or_else(|| ".".into()),
                                tier: team.tier.clone(),
                                policy_id: team.policy_id.clone(),
                                verify_cmd: None,
                                auto_commit: false,
                                branch_name: None,
                                priority: task.priority.clone(),
                                model: None,
                            },
                        );
                        if let Ok(q) = review_queued {
                            task.review_tsk_task_id = Some(q.id);
                        }
                    }
                }
            }
        }
        "failed" => task.status = "failed".into(),
        "cancelled" => task.status = "cancelled".into(),
        other => {
            return Err(format!("unknown tsk task status '{other}' for task '{task_id}'"))
        }
    }
    task.updated_at = now();
    let conn = open_db(orch_path)?;
    save_task_row(&conn, &task)?;
    Ok(task)
}

/// Reviewer verdict gate. Only `in_review` tasks can be approved/rejected;
/// approval unlocks the pusher, rejection sends the task back for rework.
pub fn review_task_in(
    orch_path: &Path,
    task_id: &str,
    input: ReviewTaskInput,
) -> Result<PipelineTask, String> {
    let mut task = get_task_in(orch_path, task_id)?
        .ok_or_else(|| format!("task '{task_id}' not found"))?;
    if task.status != "in_review" {
        return Err(format!(
            "task '{task_id}' is in status '{}'; only in_review tasks can be reviewed",
            task.status
        ));
    }
    let reviewer_id = input
        .reviewer_id
        .filter(|s| !s.trim().is_empty())
        .or_else(|| task.reviewer_agent.clone())
        .unwrap_or_else(|| "operator".into());
    if get_agent_in(orch_path, &reviewer_id)?.is_none() && reviewer_id != "operator" {
        return Err(format!("reviewer '{reviewer_id}' not found"));
    }
    task.status = if input.approved { "approved" } else { "rejected" }.into();
    task.reviewer_agent = Some(reviewer_id);
    task.review_note = Some(input.note.trim().to_string());
    task.updated_at = now();
    let conn = open_db(orch_path)?;
    save_task_row(&conn, &task)?;
    Ok(task)
}

/// Pusher step — hard-gated: only `approved` tasks may be committed/pushed.
/// Commits any remaining reviewed changes on the task branch, records the
/// commit sha, and pushes to the remote only when the team's `push_branch`
/// policy is enabled.
pub fn push_task_in(
    orch_path: &Path,
    tsk_path: &Path,
    task_id: &str,
    pusher_id: Option<&str>,
) -> Result<PipelineTask, String> {
    let mut task = get_task_in(orch_path, task_id)?
        .ok_or_else(|| format!("task '{task_id}' not found"))?;
    if task.status != "approved" {
        return Err(format!(
            "task '{task_id}' is in status '{}'; the pusher only commits approved work (review gate)",
            task.status
        ));
    }
    let team = get_team_in(orch_path, &task.team_id)?
        .ok_or_else(|| format!("team '{}' not found", task.team_id))?;
    let agents = list_agents_in(orch_path)?;
    let pusher = match pusher_id.filter(|s| !s.trim().is_empty()) {
        Some(pid) => Some(
            get_agent_in(orch_path, pid)?
                .ok_or_else(|| format!("pusher agent '{pid}' not found"))?,
        ),
        None => pusher_agent_for(&team, &agents),
    };
    let tsk_id = task
        .tsk_task_id
        .as_deref()
        .ok_or_else(|| format!("task '{task_id}' has no tsk execution"))?;
    let tsk = crate::tsk_engine::get_task_in(tsk_path, tsk_id)?;
    let workdir = PathBuf::from(
        tsk.worktree_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&tsk.repo_path),
    );
    if !workdir.join(".git").exists() && !Path::new(&tsk.repo_path).join(".git").exists() {
        return Err("repository is not a git repo; nothing to commit/push".into());
    }

    // Commit any remaining reviewed changes (worker auto-commit may have missed
    // files written outside the agent's exit path).
    let dirty = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&workdir)
        .output()
        .ok()
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false);
    if dirty {
        let _ = std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(&workdir)
            .output();
        let msg = format!("push({}): {}", team.name, task.title);
        let out = std::process::Command::new("git")
            .args([
                "-c", "user.name=HiveDock Pusher",
                "-c", "user.email=pusher@hive.untouched.dev",
                "commit", "-m", &msg,
            ])
            .current_dir(&workdir)
            .output()
            .map_err(|e| format!("pusher commit failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "pusher commit failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&workdir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let Some(sha) = sha else {
        return Err("no commit found on the task branch; nothing to push".into());
    };

    if team.push_branch {
        let out = std::process::Command::new("git")
            .args(["push", "origin", &tsk.branch_name])
            .current_dir(&workdir)
            .output()
            .map_err(|e| format!("git push failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git push failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    task.status = "pushed".into();
    task.commit_sha = Some(sha);
    if let Some(p) = &pusher {
        task.review_note = Some(match task.review_note.take() {
            Some(note) => format!("{note} · pushed by {}", p.name),
            None => format!("pushed by {}", p.name),
        });
    }
    task.updated_at = now();
    let conn = open_db(orch_path)?;
    save_task_row(&conn, &task)?;
    Ok(task)
}

/// Cancel a task (off-ramp). Non-terminal tasks only; also cancels the tsk
/// execution when it has not finished yet.
pub fn cancel_task_in(
    orch_path: &Path,
    tsk_path: &Path,
    task_id: &str,
) -> Result<PipelineTask, String> {
    let mut task = get_task_in(orch_path, task_id)?
        .ok_or_else(|| format!("task '{task_id}' not found"))?;
    if matches!(task.status.as_str(), "pushed" | "cancelled") {
        return Err(format!("task '{task_id}' is already {}", task.status));
    }
    if let Some(tsk_id) = task.tsk_task_id.as_deref() {
        let _ = crate::tsk_engine::cancel_task_in(tsk_path, tsk_id);
    }
    crate::tsk_engine::notify_queue_changed();
    task.status = "cancelled".into();
    task.updated_at = now();
    let conn = open_db(orch_path)?;
    save_task_row(&conn, &task)?;
    Ok(task)
}

/// Delete a pipeline task row. Any pending runner execution is cancelled
/// first so no orphaned tsk task keeps running.
pub fn delete_task_in(
    orch_path: &Path,
    tsk_path: &Path,
    task_id: &str,
) -> Result<bool, String> {
    if let Some(task) = get_task_in(orch_path, task_id)? {
        if task.status != "pushed" {
            if let Some(tsk_id) = task.tsk_task_id.as_deref() {
                let _ = crate::tsk_engine::cancel_task_in(tsk_path, tsk_id);
            }
            crate::tsk_engine::notify_queue_changed();
        }
    }
    let conn = open_db(orch_path)?;
    let n = conn
        .execute("DELETE FROM orch_tasks WHERE id = ?1", params![task_id])
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

/// Live pipeline snapshot: syncs assigned/running tasks from the tsk engine
/// first, then reports teams, tasks, per-status counts, agent load and the
/// worker queue state.
pub fn pipeline_status_in(orch_path: &Path, tsk_path: &Path) -> Result<Value, String> {
    let mut tasks = list_tasks_in(orch_path)?;
    for task in tasks.iter_mut() {
        if matches!(task.status.as_str(), "assigned" | "running") {
            if let Ok(synced) = sync_task_in(orch_path, &tsk_path, &task.id) {
                *task = synced;
            }
        }
    }
    let teams = list_teams_in(orch_path)?;
    let agents = list_agents_in(orch_path)?;
    let mut counts = serde_json::Map::new();
    for st in [
        "open",
        "assigned",
        "running",
        "in_review",
        "approved",
        "rejected",
        "pushed",
        "failed",
        "cancelled",
    ] {
        counts.insert(st.to_string(), json!(tasks.iter().filter(|t| t.status == st).count()));
    }
    let agent_load: Vec<Value> = agents
        .iter()
        .map(|a| {
            let active = tasks
                .iter()
                .filter(|t| t.assigned_agent.as_deref() == Some(a.id.as_str()) && is_holding(&t.status))
                .count();
            json!({
                "id": a.id,
                "name": a.name,
                "role": a.role,
                "runner": a.runner,
                "model": a.model,
                "status": a.status,
                "active_tasks": active,
            })
        })
        .collect();
    let worker = crate::tsk_engine::worker_status_in(&tsk_path).ok();
    Ok(json!({
        "teams": teams,
        "team_count": teams.len(),
        "tasks": tasks,
        "task_count": tasks.len(),
        "task_counts": Value::Object(counts),
        "agent_load": agent_load,
        "worker": worker,
    }))
}

// ---------- Public wrappers (default DBs) ----------

pub fn create_task(input: CreateTaskInput) -> Result<PipelineTask, String> {
    create_task_in(&orchestrator_db_path()?, input)
}
pub fn assign_task(task_id: &str, agent_id: &str) -> Result<PipelineTask, String> {
    assign_task_in(
        &orchestrator_db_path()?,
        &crate::sandbox::sandbox_db_path()?,
        task_id,
        agent_id,
    )
}
pub fn sync_task(task_id: &str) -> Result<PipelineTask, String> {
    sync_task_in(
        &orchestrator_db_path()?,
        &crate::sandbox::sandbox_db_path()?,
        task_id,
    )
}
pub fn review_task(task_id: &str, input: ReviewTaskInput) -> Result<PipelineTask, String> {
    review_task_in(&orchestrator_db_path()?, task_id, input)
}
pub fn push_task(task_id: &str, pusher_id: Option<&str>) -> Result<PipelineTask, String> {
    push_task_in(
        &orchestrator_db_path()?,
        &crate::sandbox::sandbox_db_path()?,
        task_id,
        pusher_id,
    )
}
pub fn cancel_task(task_id: &str) -> Result<PipelineTask, String> {
    cancel_task_in(
        &orchestrator_db_path()?,
        &crate::sandbox::sandbox_db_path()?,
        task_id,
    )
}
pub fn delete_task(task_id: &str) -> Result<bool, String> {
    delete_task_in(
        &orchestrator_db_path()?,
        &crate::sandbox::sandbox_db_path()?,
        task_id,
    )
}
pub fn pipeline_status() -> Result<Value, String> {
    pipeline_status_in(
        &orchestrator_db_path()?,
        &crate::sandbox::sandbox_db_path()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_upsert_list_get_delete_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");

        let created = upsert_agent_in(
            &db,
            UpsertAgentInput {
                name: "Backend Worker".into(),
                role: "worker".into(),
                model: "qwen/qwen4-35b-a3b".into(),
                runner: "opencode".into(),
                skills: vec!["rust-architect".into()],
                system_prompt: "You are a backend specialist.".into(),
                memory_enabled: true,
                permissions: vec!["memory:read".into(), "memory:write".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(created.id.starts_with("agent-backend-worker"));
        assert!(created.memory_enabled);
        assert_eq!(created.skills, vec!["rust-architect".to_string()]);

        let listed = list_agents_in(&db).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].model, "qwen/qwen4-35b-a3b");

        let fetched = get_agent_in(&db, &created.id).unwrap().unwrap();
        assert_eq!(fetched.id, created.id);

        // Update in place (same id) keeps created_at, changes model.
        let updated = upsert_agent_in(
            &db,
            UpsertAgentInput {
                id: Some(created.id.clone()),
                name: "Backend Worker".into(),
                model: "auto".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.model, "auto");
        assert_eq!(updated.created_at, created.created_at);
        assert_eq!(list_agents_in(&db).unwrap().len(), 1);

        assert!(delete_agent_in(&db, &created.id).unwrap());
        assert!(list_agents_in(&db).unwrap().is_empty());
        assert!(!delete_agent_in(&db, &created.id).unwrap());
    }

    #[test]
    fn custom_runner_validation_and_preset_merge() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");

        // cli runner requires a binary
        let err = upsert_custom_runner_in(
            &db,
            UpsertRunnerInput {
                label: "Broken".into(),
                kind: "cli".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("binary"));

        // remote runner requires an endpoint
        let err = upsert_custom_runner_in(
            &db,
            UpsertRunnerInput {
                label: "Remote".into(),
                kind: "remote".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("endpoint"));

        // unknown kind rejected
        let err = upsert_custom_runner_in(
            &db,
            UpsertRunnerInput {
                label: "X".into(),
                kind: "carrier-pigeon".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("unknown runner kind"));

        let runner = upsert_custom_runner_in(
            &db,
            UpsertRunnerInput {
                label: "My Agent".into(),
                kind: "cli".into(),
                binary: "myagent".into(),
                base_args: vec!["run".into()],
                resume_flag: Some("--resume".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(runner.id, "runner-my-agent");

        let runners = list_custom_runners_in(&db).unwrap();
        assert_eq!(runners.len(), 1);

        // The persisted CLI runner is exposed for preset merging.
        let presets = custom_runner_presets_in(&db);
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].binary, "myagent");
        assert_eq!(presets[0].label, "My Agent");
        assert_eq!(presets[0].resume_flag.as_deref(), Some("--resume"));

        // remote runners are NOT turned into cli presets
        upsert_custom_runner_in(
            &db,
            UpsertRunnerInput {
                label: "Remote Hub".into(),
                kind: "remote".into(),
                endpoint: Some("https://example.test/mcp".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(custom_runner_presets_in(&db).len(), 1);

        assert!(delete_custom_runner_in(&db, &runner.id).unwrap());
        assert_eq!(list_custom_runners_in(&db).unwrap().len(), 1);
    }

    // ---------- Pipeline ----------

    fn init_git_repo(dir: &Path) -> PathBuf {
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::process::Command::new("git").arg("init").current_dir(&repo).output().unwrap();
        std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
        std::process::Command::new("git").args(["add", "-A"]).current_dir(&repo).output().unwrap();
        std::process::Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        repo
    }

    /// Simulate the tsk worker finishing (or failing) a task without running
    /// the sandbox — the pipeline only reads the tsk task state.
    fn mark_tsk_status(tsk_db: &Path, tsk_id: &str, status: &str) {
        let conn = rusqlite::Connection::open(tsk_db).unwrap();
        let raw: String = conn
            .query_row(
                "SELECT data_json FROM tsk_tasks WHERE id = ?1",
                params![tsk_id],
                |r| r.get(0),
            )
            .unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        value["status"] = serde_json::json!(status);
        conn.execute(
            "UPDATE tsk_tasks SET data_json = ?2, status = ?3 WHERE id = ?1",
            params![tsk_id, serde_json::to_string(&value).unwrap(), status],
        )
        .unwrap();
    }

    #[test]
    fn build_team_from_plan_creates_deterministic_roster() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");
        let team = build_team_in(
            &db,
            BuildTeamInput {
                plan: Some("# My Project\nBuild the thing".into()),
                workers: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(team.source, "plan");
        assert_eq!(team.id, "team-my-project");
        // planner + 2 workers + reviewer + pusher
        assert_eq!(team.agent_ids.len(), 5);
        assert!(team.agent_ids.contains(&"agent-my-project-planner".to_string()));

        let agents = list_agents_in(&db).unwrap();
        assert_eq!(agents.len(), 5);
        let roles: Vec<&str> = agents.iter().map(|a| a.role.as_str()).collect();
        assert_eq!(roles, vec!["planner", "worker", "worker", "reviewer", "pusher"]);
        // Every agent uses the shared memory and carries a clean role prompt.
        assert!(agents.iter().all(|a| a.memory_enabled));
        assert!(agents.iter().all(|a| !a.system_prompt.trim().is_empty()));
        let reviewer = agents.iter().find(|a| a.role == "reviewer").unwrap();
        assert!(reviewer.skills.contains(&"code-review".to_string()));
        assert!(reviewer.permissions.contains(&"mcp:read".to_string()));
        let worker = agents.iter().find(|a| a.role == "worker").unwrap();
        assert!(worker.permissions.contains(&"runner:exec".to_string()));

        // Rebuild is idempotent: same ids, no duplicate agents.
        build_team_in(
            &db,
            BuildTeamInput {
                plan: Some("# My Project\nBuild the thing".into()),
                workers: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(list_agents_in(&db).unwrap().len(), 5);
    }

    #[test]
    fn build_team_requires_repo_or_valid_repo() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");
        let err = build_team_in(&db, BuildTeamInput::default()).unwrap_err();
        assert!(err.contains("requires"), "{err}");
        let err = build_team_in(
            &db,
            BuildTeamInput {
                repo_path: Some("/no/such/dir/at/all".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("not a directory"), "{err}");

        let repo = init_git_repo(dir.path());
        let team = build_team_in(
            &db,
            BuildTeamInput {
                repo_path: Some(repo.to_string_lossy().to_string()),
                workers: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(team.source, "repo");
        // planner + 1 worker + reviewer + pusher
        assert_eq!(team.agent_ids.len(), 4);
    }

    #[test]
    fn pipeline_full_lifecycle_with_review_gate_and_pusher() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");
        let tsk_db = dir.path().join("tsk.sqlite3");
        let repo = init_git_repo(dir.path());

        let team = build_team_in(
            &db,
            BuildTeamInput {
                repo_path: Some(repo.to_string_lossy().to_string()),
                workers: 1,
                model: "test-model".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let worker_id = team
            .agent_ids
            .iter()
            .find(|id| id.contains("-worker-"))
            .cloned()
            .expect("worker agent");

        // Task creator writes the task: open + unassigned.
        let task = create_task_in(
            &db,
            CreateTaskInput {
                team_id: team.id.clone(),
                title: "Add health endpoint".into(),
                description: "GET /health returns 200".into(),
                acceptance: "curl /health → 200; a test covers it".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(task.status, "open");
        // Review/push gates hold before anything else.
        assert!(review_task_in(&db, &task.id, ReviewTaskInput::default())
            .unwrap_err()
            .contains("only in_review"));
        assert!(push_task_in(&db, &tsk_db, &task.id, None)
            .unwrap_err()
            .contains("review gate"));

        // Assignment enqueues the worker run with the agent's runner, model and
        // composed prompt (system prompt + skills + memory + task spec).
        let assigned = assign_task_in(&db, &tsk_db, &task.id, &worker_id).unwrap();
        assert_eq!(assigned.status, "assigned");
        assert_eq!(assigned.assigned_agent.as_deref(), Some(worker_id.as_str()));
        assert!(assigned.reviewer_agent.is_some());
        let tsk_task = crate::tsk_engine::get_task_in(
            &tsk_db,
            assigned.tsk_task_id.as_deref().unwrap(),
        )
        .unwrap();
        assert_eq!(tsk_task.model.as_deref(), Some("test-model"));
        assert!(tsk_task.rendered_prompt.contains("GET /health returns 200"));
        assert!(tsk_task.rendered_prompt.contains("recall_memory"));
        assert_eq!(tsk_task.repo_path, repo.to_string_lossy());

        // One-task-per-agent invariant.
        let task2 = create_task_in(
            &db,
            CreateTaskInput {
                team_id: team.id.clone(),
                title: "Second task".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let err = assign_task_in(&db, &tsk_db, &task2.id, &worker_id).unwrap_err();
        assert!(err.contains("already holds"), "{err}");

        // Worker runs → sync maps tsk state onto the pipeline.
        mark_tsk_status(&tsk_db, &tsk_task.id, "running");
        assert_eq!(sync_task_in(&db, &tsk_db, &task.id).unwrap().status, "running");
        mark_tsk_status(&tsk_db, &tsk_task.id, "succeeded");
        let in_review = sync_task_in(&db, &tsk_db, &task.id).unwrap();
        assert_eq!(in_review.status, "in_review");
        // Reviewer execution is auto-enqueued with the review mission.
        let review_tsk_id = in_review
            .review_tsk_task_id
            .clone()
            .expect("review task enqueued");
        let review_tsk = crate::tsk_engine::get_task_in(&tsk_db, &review_tsk_id).unwrap();
        assert_eq!(review_tsk.task_type, "review");
        assert!(review_tsk.rendered_prompt.contains("task_review"));
        assert!(review_tsk.rendered_prompt.contains("Acceptance criteria"));

        // Reviewer rejects → rework; the task becomes assignable again.
        let rejected = review_task_in(
            &db,
            &task.id,
            ReviewTaskInput {
                approved: false,
                note: "missing regression test".into(),
                reviewer_id: None,
            },
        )
        .unwrap();
        assert_eq!(rejected.status, "rejected");
        let reassigned = assign_task_in(&db, &tsk_db, &task.id, &worker_id).unwrap();
        assert_eq!(reassigned.status, "assigned");
        mark_tsk_status(
            &tsk_db,
            reassigned.tsk_task_id.as_deref().unwrap(),
            "succeeded",
        );
        sync_task_in(&db, &tsk_db, &task.id).unwrap();

        // Approved review unlocks the pusher.
        let approved = review_task_in(
            &db,
            &task.id,
            ReviewTaskInput {
                approved: true,
                note: "lgtm".into(),
                reviewer_id: None,
            },
        )
        .unwrap();
        assert_eq!(approved.status, "approved");
        let pushed = push_task_in(&db, &tsk_db, &task.id, None).unwrap();
        assert_eq!(pushed.status, "pushed");
        assert!(pushed.commit_sha.is_some());
        assert!(pushed
            .review_note
            .as_deref()
            .unwrap()
            .contains("lgtm"));

        // Live snapshot + team-delete guard (live tasks block, terminal ones cascade).
        let status = pipeline_status_in(&db, &tsk_db).unwrap();
        assert_eq!(status["task_counts"]["pushed"], 1);
        assert_eq!(status["team_count"], 1);
        assert!(delete_team_in(&db, &team.id)
            .unwrap_err()
            .contains("live pipeline task"));
        // Cancel the open second task, then the team goes and takes the
        // terminal task rows (pushed + cancelled) with it.
        cancel_task_in(&db, &tsk_db, &task2.id).unwrap();
        assert!(delete_team_in(&db, &team.id).unwrap());
        assert!(list_tasks_in(&db).unwrap().is_empty());
    }

    #[test]
    fn cancel_is_the_off_ramp_and_frees_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");
        let tsk_db = dir.path().join("tsk.sqlite3");
        let repo = init_git_repo(dir.path());
        let team = build_team_in(
            &db,
            BuildTeamInput {
                repo_path: Some(repo.to_string_lossy().to_string()),
                workers: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let worker_id = team
            .agent_ids
            .iter()
            .find(|id| id.contains("-worker-"))
            .cloned()
            .unwrap();

        let task = create_task_in(
            &db,
            CreateTaskInput {
                team_id: team.id.clone(),
                title: "Doomed task".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assign_task_in(&db, &tsk_db, &task.id, &worker_id).unwrap();
        let cancelled = cancel_task_in(&db, &tsk_db, &task.id).unwrap();
        assert_eq!(cancelled.status, "cancelled");
        // Cancelling twice is rejected …
        assert!(cancel_task_in(&db, &tsk_db, &task.id).unwrap_err().contains("already"));
        // … and the agent is free again for new work.
        let next = create_task_in(
            &db,
            CreateTaskInput {
                team_id: team.id.clone(),
                title: "Fresh task".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(assign_task_in(&db, &tsk_db, &next.id, &worker_id).unwrap().status, "assigned");
        // Terminal tasks can be cleaned up, then the team goes too.
        assert!(delete_task_in(&db, &tsk_db, &cancelled.id).unwrap());
        assert!(delete_task_in(&db, &tsk_db, &next.id).is_ok());
    }
}