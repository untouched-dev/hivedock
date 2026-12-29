//! Production-ready multi-agent orchestrator — Agora-native persistence.
//!
//! Masterplan v2 compliance (§0.1, ADR-001): Agora PostgreSQL is the single
//! canonical store for the orchestrator domain. No SQLite, no dual-write.
//! Entity payloads are JSON-in-TEXT with Rust-side validation; every state
//! change commits its durable event in the same transaction (hd_events,
//! monotonic seq). Job claims use compare-and-swap semantics; tasks carry
//! lease/heartbeat/attempt/idempotency columns per §5.3.
//!
//! Layout:
//! - Types + pure logic (prompts, role blueprints, repo-scan extraction) —
//!   unit-testable without any database.
//! - Agora store helpers — async, take `&AgoraPg` explicitly (integration
//!   tests can pass their own instance).
//! - Public sync API — resolves the global hub and bridges via
//!   `block_on_agora` so hub MCP / WebUI callers stay unchanged.

use crate::agora::{block_on_agora, AgoraHub, PgInt};
use crate::events;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio_postgres::types::ToSql;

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

// ---------- Pure logic (unit-testable, storage-free) ----------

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

/// Compose the reviewer prompt: inspect the worker's branch/diff against the
/// acceptance criteria and record the verdict via the `task_review` hub tool.
pub fn build_review_prompt(
    reviewer: &AgentConfig,
    task: &PipelineTask,
    team: &Team,
    tsk: &crate::tsk_engine::TskTask,
) -> String {
    let mut out = String::new();
    if !reviewer.system_prompt.trim().is_empty() {
        out.push_str(reviewer.system_prompt.trim());
        out.push_str("\n\n");
    }
    out.push_str(&format!(
        "# Review assignment: {} ({})\n\n",
        task.title, task.id
    ));
    if !task.acceptance.trim().is_empty() {
        out.push_str(&format!(
            "## Acceptance criteria\n{}\n\n",
            task.acceptance.trim()
        ));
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

/// Statuses in which an agent is considered to hold a task (one-task invariant).
fn is_holding(status: &str) -> bool {
    matches!(status, "assigned" | "running" | "in_review")
}

/// Statuses a task may be (re-)assigned from.
fn is_assignable(status: &str) -> bool {
    matches!(status, "open" | "rejected" | "failed")
}

// ---------- Repo scan → task proposals (pure extraction) ----------

/// A task proposal extracted from a repository's markdown files. The scan is
/// rule-based and deterministic: checkbox items, list items under TODO-ish
/// headings/markers, and inline `TODO:`/`FIXME:` markers — never inside code
/// fences. The operator reviews proposals and converts the approved ones into
/// pipeline tasks ("the real plan, ready for production").
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoProposal {
    pub id: String,
    #[serde(default)]
    pub repo_id: Option<String>,
    pub repo_path: String,
    pub title: String,
    pub snippet: String,
    pub source_file: String,
    pub source_line: usize,
    /// Checkbox `[x]` items arrive flagged done.
    pub done: bool,
    /// proposed | approved | rejected | converted
    pub status: String,
    pub task_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScanRepoInput {
    pub repo_path: String,
    #[serde(default)]
    pub max_proposals: Option<usize>,
}

const SCAN_SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "dist", "build", "coverage", "vendor",
    ".next", ".venv", "__pycache__", ".cache", "out",
];

const TODO_PHRASES: &[&str] = &[
    "noch umzusetz", "was bisher fehlt", "fehlende", "fehlt", "todo", "offene",
    "offen", "missing", "pending", "ausstehend", "to do", "next steps", "auszubauen",
];

fn clean_title(raw: &str) -> String {
    let cleaned: String = raw.replace("**", "").replace('`', "").trim().chars().collect();
    let collapsed: Vec<&str> = cleaned.split_whitespace().collect();
    let joined = collapsed.join(" ");
    joined.chars().take(120).collect()
}

fn is_todo_marker(line: &str) -> bool {
    let lower = line.to_lowercase();
    TODO_PHRASES.iter().any(|p| lower.contains(p))
}

fn is_list_item(trimmed: &str) -> bool {
    trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || (trimmed
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
            && trimmed.contains(". "))
}

fn parse_checkbox(trimmed: &str) -> Option<(bool, String)> {
    // "- [x] title" / "* [ ] title"
    if !(trimmed.starts_with("- [") || trimmed.starts_with("* [")) {
        return None;
    }
    let bytes: Vec<char> = trimmed.chars().collect();
    if bytes.len() < 6 || bytes[4] != ']' {
        return None;
    }
    let mark = bytes[3];
    if mark != ' ' && mark != 'x' && mark != 'X' {
        return None;
    }
    let title: String = bytes[5..].iter().collect();
    let title = clean_title(&title);
    if title.chars().count() < 3 {
        return None;
    }
    Some((mark == 'x' || mark == 'X', title))
}

fn collect_md_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 || out.len() >= 400 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        if out.len() >= 400 {
            return;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.starts_with('.') || SCAN_SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        if path.is_dir() {
            collect_md_files(&path, depth + 1, out);
        } else if path.is_file() {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext == "md" || ext == "markdown" {
                out.push(path);
            }
        }
    }
}

fn context_snippet<'a>(lines: impl Iterator<Item = &'a str>, idx: usize) -> String {
    let mut out = String::new();
    for line in lines.skip(idx + 1).take(2) {
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&t.chars().take(140).collect::<String>());
    }
    out
}

/// One extracted proposal candidate before persistence.
#[derive(Clone, Debug)]
struct ExtractedProposal {
    source_file: String,
    source_line: usize,
    done: bool,
    title: String,
    snippet: String,
}

/// Pure markdown extraction: walk the repo's .md files and pull out checkbox
/// items, TODO-section list items and inline TODO/FIXME markers (code fences
/// excluded). Deterministic order (file path, then line).
fn extract_proposals(repo: &Path, max_proposals: usize) -> Vec<ExtractedProposal> {
    let mut files = Vec::new();
    collect_md_files(repo, 0, &mut files);
    files.sort();

    let mut extracted: Vec<ExtractedProposal> = Vec::new();
    for file in &files {
        let Ok(content) = std::fs::read_to_string(file) else {
            continue;
        };
        let rel = file
            .strip_prefix(repo)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let mut in_fence = false;
        let mut todo_active = false;
        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw_line.trim();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                in_fence = !in_fence;
                todo_active = false;
                continue;
            }
            if in_fence || trimmed.is_empty() {
                if trimmed.is_empty() {
                    todo_active = false;
                }
                continue;
            }
            // Headings reset or (re-)arm the TODO section.
            if trimmed.starts_with('#') {
                todo_active = is_todo_marker(trimmed);
                continue;
            }
            // Checkbox items anywhere (outside fences).
            if let Some((done, title)) = parse_checkbox(trimmed) {
                if extracted.len() < max_proposals {
                    let snippet = context_snippet(content.lines(), idx);
                    extracted.push(ExtractedProposal {
                        source_file: rel.clone(),
                        source_line: line_no,
                        done,
                        title,
                        snippet,
                    });
                }
                continue;
            }
            // Inline TODO/FIXME markers.
            let upper = trimmed.to_uppercase();
            if upper.starts_with("TODO:")
                || upper.starts_with("TODO ")
                || upper.starts_with("FIXME:")
            {
                let title = clean_title(
                    trimmed
                        .trim_start_matches(|c| c == '-' || c == '*' || c == ' ')
                        .trim_start(),
                );
                if title.chars().count() >= 3 && extracted.len() < max_proposals {
                    let snippet = context_snippet(content.lines(), idx);
                    extracted.push(ExtractedProposal {
                        source_file: rel.clone(),
                        source_line: line_no,
                        done: false,
                        title,
                        snippet,
                    });
                }
                continue;
            }
            // Marker lines ("**Noch umzusetzen:**", "- Was bisher fehlt:").
            if is_todo_marker(trimmed) && trimmed.chars().count() < 100 {
                todo_active = true;
                continue;
            }
            // List items inside an active TODO section.
            if todo_active && is_list_item(trimmed) {
                let title = clean_title(
                    trimmed
                        .trim_start_matches(|c: char| {
                            c == '-' || c == '*' || c.is_ascii_digit() || c == '.' || c == ' '
                        })
                        .trim(),
                );
                if title.chars().count() >= 3 && extracted.len() < max_proposals {
                    let snippet = context_snippet(content.lines(), idx);
                    extracted.push(ExtractedProposal {
                        source_file: rel.clone(),
                        source_line: line_no,
                        done: false,
                        title,
                        snippet,
                    });
                }
                continue;
            }
            todo_active = false;
        }
    }
    extracted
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

// ---------- Pipeline tasks ----------

/// A pipeline task inside a team. Lifecycle:
/// open → assigned → running → in_review → approved → pushed,
/// with rejected/failed re-assignable (rework) and cancelled as the off-ramp.
/// Lease/heartbeat/attempt/idempotency columns follow Masterplan §5.3.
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
    /// Upstream task ids this task depends on (task chaining, Masterplan §5.3).
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Plan this task belongs to (set by plan conversion).
    #[serde(default)]
    pub plan_id: Option<String>,
    /// Execution lease (unix seconds); a stale lease allows reclaim.
    #[serde(default)]
    pub lease_until: Option<i64>,
    #[serde(default)]
    pub heartbeat_at: Option<String>,
    #[serde(default)]
    pub attempt: i32,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: i32,
    /// Idempotency key (defaults to the task id) for exactly-once claims.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn default_max_attempts() -> i32 {
    3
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
    /// Upstream task ids (task chaining). Dependencies must be pushed/cancelled
    /// before this task can be assigned.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Plan this task belongs to (approval gate: the plan must be released
    /// before this task can be assigned).
    #[serde(default)]
    pub plan_id: Option<String>,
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConvertPlanInput {
    pub team_id: String,
    /// Specific proposals; omit to convert all approved (or all, when
    /// `only_approved` is false).
    #[serde(default)]
    pub proposal_ids: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub only_approved: bool,
    /// Optional plan to attach the created tasks to (approval gate applies:
    /// the plan must be released before those tasks can be assigned).
    #[serde(default)]
    pub plan_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConvertPlanResult {
    pub created: Vec<PipelineTask>,
    pub skipped: usize,
    pub plan_markdown: String,
}

// ---------- Repo registration & plan versioning (Mission steps 1 & 7) ----------

/// A registered repository the pipeline builds teams/tasks against. Captures
/// URL, branch and current commit so the operator sees exactly which revision
/// the workflow targets (Mission step 1: repository registration).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoRegistration {
    pub id: String,
    pub name: String,
    pub url: Option<String>,
    pub local_path: String,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    /// registered | active | archived
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegisterRepoInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    pub local_path: String,
    #[serde(default)]
    pub branch: Option<String>,
}

/// A versioned implementation plan. `plan_json` carries phases, milestones,
/// tasks with dependencies, acceptance criteria, QA, security,
/// integration/deployment, docs and the production-readiness criteria. Plans
/// are versioned (hd_plan_versions) and must be `released` before their tasks
/// can run (approval gate, Mission steps 6-7).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectPlan {
    pub id: String,
    pub repo_id: Option<String>,
    pub team_id: Option<String>,
    /// draft | confirmed | released | rejected
    pub status: String,
    pub current_version: i64,
    pub plan_json: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpsertPlanInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub repo_id: Option<String>,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(default)]
    pub plan_json: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanVersion {
    pub id: String,
    pub plan_id: String,
    pub version: i64,
    pub plan_json: Value,
    pub created_by: String,
    pub note: String,
    pub created_at: String,
}

// ---------- Production readiness (Mission step 11) ----------

/// One checked production-readiness criterion.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReadinessCriterion {
    pub name: String,
    pub met: bool,
    pub detail: String,
}

/// Verifiable production-readiness assessment for a team's pipeline. The
/// deployment itself still requires a separate explicit approval (Mission
/// step 11 / Masterplan §0.7); this report is the evidence base for it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReadinessReport {
    pub team_id: String,
    pub ready: bool,
    pub criteria: Vec<ReadinessCriterion>,
    pub task_counts: Value,
    pub report_markdown: String,
    pub generated_at: String,
}

// ---------- Agora store ----------

fn hub() -> Result<&'static AgoraHub, String> {
    AgoraHub::try_global().ok_or_else(|| {
        "Agora is not connected — set HIVEDOCK_AGORA_* environment variables \
         (Masterplan v2: Agora is the single persistence platform)"
            .to_string()
    })
}

/// Transient connection-level failure (server dropped the socket). Such an
/// error is safe to retry: every orchestrator write is idempotent
/// (ON CONFLICT) and the transaction rolled back with the dead connection.
fn conn_err(e: &str) -> bool {
    let l = e.to_lowercase();
    l.contains("connection closed")
        || l.contains("error communicating")
        || l.contains("broken pipe")
        || l.contains("connection reset")
}

/// Single-attempt transactional write (split out so the retry wrapper can
/// re-run the whole thing on a transient connection death).
async fn state_with_event_once(
    pg: &crate::agora::AgoraPg,
    state_sql: &str,
    state_params: &[&(dyn ToSql + Sync)],
    event_type: &str,
    actor: &str,
    payload: Value,
) -> Result<u64, String> {
    let seq = pg.next_event_seq().await?;
    let mut c = pg.acquire().await.map_err(|e| e.to_string())?;
    let tx = c.transaction().await.map_err(|e| format!("agora tx start: {e}"))?;
    let n = tx
        .execute(state_sql, state_params)
        .await
        .map_err(|e| format!("agora state write: {e}"))?;
    let ev =
        events::insert_event_row_tx(&tx, seq, "orchestrator", event_type, actor, None, payload)
            .await?;
    tx.commit().await.map_err(|e| format!("agora tx commit: {e}"))?;
    events::broadcast_event(&ev);
    Ok(n)
}

/// Execute a single state-changing statement together with its durable event
/// in ONE Agora PostgreSQL transaction (Masterplan §0.1 outbox rule), then
/// broadcast the event to in-process SSE subscribers. Dead-connection retry:
/// a transient socket death re-runs the whole transaction.
async fn state_with_event(
    pg: &crate::agora::AgoraPg,
    state_sql: &str,
    state_params: &[&(dyn ToSql + Sync)],
    event_type: &str,
    actor: &str,
    payload: Value,
) -> Result<u64, String> {
    for attempt in 0..3u32 {
        // Clone per attempt: a failed attempt consumes its payload, and the
        // retry needs the event payload again.
        match state_with_event_once(pg, state_sql, state_params, event_type, actor, payload.clone()).await {
            Ok(n) => return Ok(n),
            Err(e) if conn_err(&e) && attempt < 2 => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("retry loop always returns")
}

fn parse_agent(raw: &str) -> Option<AgentConfig> {
    serde_json::from_str::<AgentConfig>(raw).ok()
}

fn parse_runner(raw: &str) -> Option<CustomRunner> {
    serde_json::from_str::<CustomRunner>(raw).ok()
}

fn parse_team(raw: &str) -> Option<Team> {
    serde_json::from_str::<Team>(raw).ok()
}

fn parse_task(raw: &str) -> Option<PipelineTask> {
    serde_json::from_str::<PipelineTask>(raw).ok()
}

fn parse_proposal(raw: &str) -> Option<RepoProposal> {
    serde_json::from_str::<RepoProposal>(raw).ok()
}

fn opt_str(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !v.is_empty())
}

// ----- agents -----

async fn agent_upsert(
    pg: &crate::agora::AgoraPg,
    agent: &AgentConfig,
    emit: bool,
) -> Result<(), String> {
    let raw = serde_json::to_string(agent).map_err(|e| e.to_string())?;
    let sql = "INSERT INTO hd_orch_agents (id, name, role, model, runner, status, data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
               ON CONFLICT(id) DO UPDATE SET name=$2, role=$3, model=$4, runner=$5, status=$6,
                 data_json=$7, updated_at=$9";
    let params: &[&(dyn ToSql + Sync)] = &[
        &agent.id,
        &agent.name,
        &agent.role,
        &agent.model,
        &agent.runner,
        &agent.status,
        &raw,
        &agent.created_at,
        &agent.updated_at,
    ];
    if emit {
        state_with_event(
            pg,
            sql,
            params,
            "agent.upserted",
            "orchestrator",
            json!({ "id": agent.id, "role": agent.role, "status": agent.status }),
        )
        .await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn agent_list(pg: &crate::agora::AgoraPg) -> Result<Vec<AgentConfig>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_orch_agents ORDER BY updated_at ASC", &[])
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| parse_agent(&r.get::<_, String>(0)))
        .collect())
}

async fn agent_get(pg: &crate::agora::AgoraPg, id: &str) -> Result<Option<AgentConfig>, String> {
    let row = pg
        .query_opt(
            "SELECT data_json FROM hd_orch_agents WHERE id = $1",
            &[&id],
        )
        .await?;
    Ok(row.map(|r| parse_agent(&r.get::<_, String>(0))).flatten())
}

async fn agent_delete(pg: &crate::agora::AgoraPg, id: &str) -> Result<bool, String> {
    let n = state_with_event(
        pg,
        "DELETE FROM hd_orch_agents WHERE id = $1",
        &[&id],
        "agent.deleted",
        "orchestrator",
        json!({ "id": id }),
    )
    .await?;
    Ok(n > 0)
}

// ----- custom runners -----

async fn runner_upsert(
    pg: &crate::agora::AgoraPg,
    runner: &CustomRunner,
    emit: bool,
) -> Result<(), String> {
    let raw = serde_json::to_string(runner).map_err(|e| e.to_string())?;
    let sql = "INSERT INTO hd_orch_runners (id, label, kind, data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6)
               ON CONFLICT(id) DO UPDATE SET label=$2, kind=$3, data_json=$4, updated_at=$6";
    let params: &[&(dyn ToSql + Sync)] =
        &[&runner.id, &runner.label, &runner.kind, &raw, &runner.created_at, &runner.updated_at];
    if emit {
        state_with_event(
            pg,
            sql,
            params,
            "runner.upserted",
            "orchestrator",
            json!({ "id": runner.id, "kind": runner.kind }),
        )
        .await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn runner_list(pg: &crate::agora::AgoraPg) -> Result<Vec<CustomRunner>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_orch_runners ORDER BY updated_at ASC", &[])
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| parse_runner(&r.get::<_, String>(0)))
        .collect())
}

async fn runner_delete(pg: &crate::agora::AgoraPg, id: &str) -> Result<bool, String> {
    let n = state_with_event(
        pg,
        "DELETE FROM hd_orch_runners WHERE id = $1",
        &[&id],
        "runner.deleted",
        "orchestrator",
        json!({ "id": id }),
    )
    .await?;
    Ok(n > 0)
}

// ----- teams -----

async fn team_upsert(
    pg: &crate::agora::AgoraPg,
    team: &Team,
    emit: bool,
    event_type: &str,
) -> Result<(), String> {
    let raw = serde_json::to_string(team).map_err(|e| e.to_string())?;
    let sql = "INSERT INTO hd_orch_teams (id, name, source, status, data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7)
               ON CONFLICT(id) DO UPDATE SET name=$2, source=$3, status=$4, data_json=$5, updated_at=$7";
    let params: &[&(dyn ToSql + Sync)] =
        &[&team.id, &team.name, &team.source, &team.status, &raw, &team.created_at, &team.updated_at];
    if emit {
        state_with_event(
            pg,
            sql,
            params,
            event_type,
            "orchestrator",
            json!({ "id": team.id, "source": team.source, "agents": team.agent_ids.len() }),
        )
        .await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn team_list(pg: &crate::agora::AgoraPg) -> Result<Vec<Team>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_orch_teams ORDER BY updated_at ASC", &[])
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| parse_team(&r.get::<_, String>(0)))
        .collect())
}

async fn team_get(pg: &crate::agora::AgoraPg, id: &str) -> Result<Option<Team>, String> {
    let row = pg
        .query_opt("SELECT data_json FROM hd_orch_teams WHERE id = $1", &[&id])
        .await?;
    Ok(row.map(|r| parse_team(&r.get::<_, String>(0))).flatten())
}

// ----- tasks -----

async fn task_upsert(pg: &crate::agora::AgoraPg, task: &PipelineTask, emit: bool, event_type: &str, payload: Value) -> Result<(), String> {
    let raw = serde_json::to_string(task).map_err(|e| e.to_string())?;
    let depends = serde_json::to_string(&task.depends_on).unwrap_or_else(|_| "[]".into());
    let lease_p = task.lease_until.map(PgInt);
    let attempt_p = PgInt(task.attempt as i64);
    let max_p = PgInt(task.max_attempts as i64);
    let assigned = opt_str(&task.assigned_agent);
    let reviewer = opt_str(&task.reviewer_agent);
    let heartbeat = opt_str(&task.heartbeat_at);
    let idem = opt_str(&task.idempotency_key);
    let plan = opt_str(&task.plan_id);
    let sql = "INSERT INTO hd_orch_tasks (id, team_id, status, priority, assigned_agent, reviewer_agent,
                 lease_until, heartbeat_at, attempt, max_attempts, idempotency_key, depends_on_json, plan_id,
                 data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
               ON CONFLICT(id) DO UPDATE SET team_id=$2, status=$3, priority=$4, assigned_agent=$5,
                 reviewer_agent=$6, lease_until=$7, heartbeat_at=$8, attempt=$9, max_attempts=$10,
                 idempotency_key=$11, depends_on_json=$12, plan_id=$13, data_json=$14, updated_at=$16";
    let params: &[&(dyn ToSql + Sync)] = &[
        &task.id,
        &task.team_id,
        &task.status,
        &task.priority,
        &assigned,
        &reviewer,
        &lease_p,
        &heartbeat,
        &attempt_p,
        &max_p,
        &idem,
        &depends,
        &plan,
        &raw,
        &task.created_at,
        &task.updated_at,
    ];
    if emit {
        state_with_event(pg, sql, params, event_type, "orchestrator", payload).await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn task_list(pg: &crate::agora::AgoraPg) -> Result<Vec<PipelineTask>, String> {
    let rows = pg
        .query(
            "SELECT data_json FROM hd_orch_tasks ORDER BY updated_at DESC LIMIT 500",
            &[],
        )
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| parse_task(&r.get::<_, String>(0)))
        .collect())
}

async fn task_get(pg: &crate::agora::AgoraPg, id: &str) -> Result<Option<PipelineTask>, String> {
    let row = pg
        .query_opt("SELECT data_json FROM hd_orch_tasks WHERE id = $1", &[&id])
        .await?;
    Ok(row.map(|r| parse_task(&r.get::<_, String>(0))).flatten())
}

// ----- proposals -----

async fn proposal_upsert(
    pg: &crate::agora::AgoraPg,
    prop: &RepoProposal,
    emit: bool,
    event_type: &str,
    payload: Value,
) -> Result<(), String> {
    let raw = serde_json::to_string(prop).map_err(|e| e.to_string())?;
    let repo_id_p = opt_str(&prop.repo_id);
    let sql = "INSERT INTO hd_orch_proposals (id, repo_id, repo_path, status, data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7)
               ON CONFLICT(id) DO UPDATE SET repo_id=$2, repo_path=$3, status=$4, data_json=$5, updated_at=$7";
    let params: &[&(dyn ToSql + Sync)] = &[
        &prop.id,
        &repo_id_p,
        &prop.repo_path,
        &prop.status,
        &raw,
        &prop.created_at,
        &prop.updated_at,
    ];
    if emit {
        state_with_event(pg, sql, params, event_type, "orchestrator", payload).await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn proposal_list(
    pg: &crate::agora::AgoraPg,
    repo_path: Option<&str>,
) -> Result<Vec<RepoProposal>, String> {
    let rows = match repo_path {
        Some(r) => pg
            .query(
                "SELECT data_json FROM hd_orch_proposals WHERE repo_path = $1 ORDER BY updated_at DESC LIMIT 1000",
                &[&r],
            )
            .await?,
        None => pg
            .query(
                "SELECT data_json FROM hd_orch_proposals ORDER BY updated_at DESC LIMIT 1000",
                &[],
            )
            .await?,
    };
    Ok(rows
        .iter()
        .filter_map(|r| parse_proposal(&r.get::<_, String>(0)))
        .collect())
}

// ---------- Repo & plan store helpers ----------

fn parse_repo(raw: &str) -> Option<RepoRegistration> {
    serde_json::from_str::<RepoRegistration>(raw).ok()
}
fn parse_plan(raw: &str) -> Option<ProjectPlan> {
    serde_json::from_str::<ProjectPlan>(raw).ok()
}

async fn repo_upsert(
    pg: &crate::agora::AgoraPg,
    repo: &RepoRegistration,
    emit: bool,
    event_type: &str,
    payload: Value,
) -> Result<(), String> {
    let raw = serde_json::to_string(repo).map_err(|e| e.to_string())?;
    let url_p = opt_str(&repo.url);
    let branch_p = opt_str(&repo.branch);
    let commit_p = opt_str(&repo.commit_sha);
    let sql = "INSERT INTO hd_repos (id, name, url, local_path, branch, commit_sha, status, data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
               ON CONFLICT(id) DO UPDATE SET name=$2, url=$3, local_path=$4, branch=$5, commit_sha=$6, status=$7, data_json=$8, updated_at=$10";
    let params: &[&(dyn ToSql + Sync)] = &[
        &repo.id,
        &repo.name,
        &url_p,
        &repo.local_path,
        &branch_p,
        &commit_p,
        &repo.status,
        &raw,
        &repo.created_at,
        &repo.updated_at,
    ];
    if emit {
        state_with_event(pg, sql, params, event_type, "orchestrator", payload).await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn repo_list(pg: &crate::agora::AgoraPg) -> Result<Vec<RepoRegistration>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_repos ORDER BY updated_at DESC LIMIT 500", &[])
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| parse_repo(&r.get::<_, String>(0)))
        .collect())
}

async fn repo_get(
    pg: &crate::agora::AgoraPg,
    id: &str,
) -> Result<Option<RepoRegistration>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_repos WHERE id = $1", &[&id])
        .await?;
    Ok(rows.first().and_then(|r| parse_repo(&r.get::<_, String>(0))))
}

async fn repo_delete(pg: &crate::agora::AgoraPg, id: &str) -> Result<bool, String> {
    let n = state_with_event(
        pg,
        "DELETE FROM hd_repos WHERE id = $1",
        &[&id],
        "repo.deleted",
        "orchestrator",
        json!({ "id": id }),
    )
    .await?;
    Ok(n > 0)
}

async fn plan_upsert(
    pg: &crate::agora::AgoraPg,
    plan: &ProjectPlan,
    emit: bool,
    event_type: &str,
    payload: Value,
) -> Result<(), String> {
    let raw = serde_json::to_string(plan).map_err(|e| e.to_string())?;
    let repo_id_p = opt_str(&plan.repo_id);
    let team_id_p = opt_str(&plan.team_id);
    let version = PgInt(plan.current_version);
    let sql = "INSERT INTO hd_plans (id, repo_id, team_id, status, current_version, data_json, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
               ON CONFLICT(id) DO UPDATE SET repo_id=$2, team_id=$3, status=$4, current_version=$5, data_json=$6, updated_at=$8";
    let params: &[&(dyn ToSql + Sync)] = &[
        &plan.id,
        &repo_id_p,
        &team_id_p,
        &plan.status,
        &version,
        &raw,
        &plan.created_at,
        &plan.updated_at,
    ];
    if emit {
        state_with_event(pg, sql, params, event_type, "orchestrator", payload).await?;
    } else {
        pg.execute(sql, params).await?;
    }
    Ok(())
}

async fn plan_list(pg: &crate::agora::AgoraPg) -> Result<Vec<ProjectPlan>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_plans ORDER BY updated_at DESC LIMIT 500", &[])
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| parse_plan(&r.get::<_, String>(0)))
        .collect())
}

async fn plan_get(pg: &crate::agora::AgoraPg, id: &str) -> Result<Option<ProjectPlan>, String> {
    let rows = pg
        .query("SELECT data_json FROM hd_plans WHERE id = $1", &[&id])
        .await?;
    Ok(rows.first().and_then(|r| parse_plan(&r.get::<_, String>(0))))
}

async fn plan_version_list(
    pg: &crate::agora::AgoraPg,
    plan_id: &str,
) -> Result<Vec<PlanVersion>, String> {
    let rows = pg
        .query(
            "SELECT id, plan_id, version, plan_json, created_by, note, created_at
             FROM hd_plan_versions WHERE plan_id = $1 ORDER BY version ASC",
            &[&plan_id],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| PlanVersion {
            id: r.get(0),
            plan_id: r.get(1),
            version: r.get::<_, PgInt>(2).0,
            plan_json: serde_json::from_str(&r.get::<_, String>(3)).unwrap_or(Value::Null),
            created_by: r.get(4),
            note: r.get(5),
            created_at: r.get(6),
        })
        .collect())
}

// ---------- Repo registration & plan versioning (public) ----------

/// Read the current branch + commit of a git checkout (best-effort).
fn git_head(path: &Path) -> (Option<String>, Option<String>) {
    let branch = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty() && s != "HEAD");
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    (branch, commit)
}

/// Register (or refresh) a repository the pipeline works against. Idempotent
/// by id; captures branch + commit when the path is a git checkout.
pub fn register_repo(input: RegisterRepoInput) -> Result<RepoRegistration, String> {
    let hub = hub()?;
    block_on_agora(async {
        if input.name.trim().is_empty() {
            return Err("repo name is required".into());
        }
        let local = input.local_path.trim();
        if local.is_empty() {
            return Err("repo local_path is required".into());
        }
        let path = Path::new(local);
        if !path.is_dir() {
            return Err(format!("local_path is not a directory: {local}"));
        }
        let (branch, commit) = git_head(path);
        let ts = now();
        let id = match input.id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!("repo-{}", slugify(&input.name)),
        };
        let existing = repo_get(&hub.pg, &id).await?;
        let repo = RepoRegistration {
            id: id.clone(),
            name: input.name.trim().to_string(),
            url: input.url.filter(|s| !s.trim().is_empty()),
            local_path: local.to_string(),
            branch: branch.or_else(|| input.branch.filter(|s| !s.trim().is_empty())),
            commit_sha: commit.or_else(|| existing.as_ref().and_then(|r| r.commit_sha.clone())),
            status: existing
                .as_ref()
                .map(|r| r.status.clone())
                .unwrap_or_else(|| "registered".into()),
            created_at: existing
                .as_ref()
                .map(|r| r.created_at.clone())
                .unwrap_or_else(|| ts.clone()),
            updated_at: ts,
        };
        repo_upsert(
            &hub.pg,
            &repo,
            true,
            "repo.registered",
            json!({ "id": repo.id, "name": repo.name, "commit": repo.commit_sha }),
        )
        .await?;
        Ok(repo)
    })
}

pub fn list_repos() -> Result<Vec<RepoRegistration>, String> {
    let hub = hub()?;
    block_on_agora(async { repo_list(&hub.pg).await })
}

pub fn get_repo(id: &str) -> Result<Option<RepoRegistration>, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { repo_get(&hub.pg, &id).await })
}

pub fn delete_repo(id: &str) -> Result<bool, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { repo_delete(&hub.pg, &id).await })
}

/// Create or update a plan (draft by default). Versions are saved separately
/// via [`save_plan_version`].
pub fn upsert_plan(input: UpsertPlanInput) -> Result<ProjectPlan, String> {
    let hub = hub()?;
    block_on_agora(async {
        let ts = now();
        let id = match input.id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!("plan-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        };
        let existing = plan_get(&hub.pg, &id).await?;
        let plan = ProjectPlan {
            id: id.clone(),
            repo_id: input.repo_id.or_else(|| existing.as_ref().and_then(|p| p.repo_id.clone())),
            team_id: input.team_id.or_else(|| existing.as_ref().and_then(|p| p.team_id.clone())),
            status: existing
                .as_ref()
                .map(|p| p.status.clone())
                .unwrap_or_else(|| "draft".into()),
            current_version: existing.as_ref().map(|p| p.current_version).unwrap_or(0),
            plan_json: input.plan_json.unwrap_or_else(|| {
                existing
                    .as_ref()
                    .map(|p| p.plan_json.clone())
                    .unwrap_or_else(|| json!({}))
            }),
            created_at: existing
                .as_ref()
                .map(|p| p.created_at.clone())
                .unwrap_or_else(|| ts.clone()),
            updated_at: ts,
        };
        plan_upsert(&hub.pg, &plan, true, "plan.upserted", json!({ "id": plan.id })).await?;
        Ok(plan)
    })
}

pub fn get_plan(id: &str) -> Result<Option<ProjectPlan>, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { plan_get(&hub.pg, &id).await })
}

pub fn list_plans() -> Result<Vec<ProjectPlan>, String> {
    let hub = hub()?;
    block_on_agora(async { plan_list(&hub.pg).await })
}

/// Save a new immutable version of a plan (Mission step 7: every plan version
/// is stored in Agora). Bumps `current_version` and stamps the version row in
/// one transaction.
pub fn save_plan_version(
    plan_id: &str,
    plan_json: Value,
    created_by: &str,
    note: &str,
) -> Result<PlanVersion, String> {
    let hub = hub()?;
    let plan_id = plan_id.to_string();
    let created_by = created_by.to_string();
    let note = note.to_string();
    block_on_agora(async {
        let mut plan = plan_get(&hub.pg, &plan_id)
            .await?
            .ok_or_else(|| format!("plan '{plan_id}' not found"))?;
        let version = plan.current_version + 1;
        plan.plan_json = plan_json.clone();
        plan.current_version = version;
        plan.updated_at = now();
        let ver = PlanVersion {
            id: format!("planver-{}", uuid::Uuid::new_v4().simple()),
            plan_id: plan_id.clone(),
            version,
            plan_json: plan_json.clone(),
            created_by: created_by.clone(),
            note: note.clone(),
            created_at: now(),
        };
        let ver_plan_json = serde_json::to_string(&ver.plan_json).unwrap_or_else(|_| "{}".into());
        let raw_plan = serde_json::to_string(&plan).map_err(|e| e.to_string())?;
        let repo_id_p = opt_str(&plan.repo_id);
        let team_id_p = opt_str(&plan.team_id);
        let vv = PgInt(ver.version);
        let pv = PgInt(plan.current_version);
        for attempt in 0..3u32 {
            let result: Result<PlanVersion, String> = async {
                let seq = hub.pg.next_event_seq().await?;
                let mut c = hub.pg.acquire().await.map_err(|e| e.to_string())?;
                let tx = c.transaction().await.map_err(|e| e.to_string())?;
                tx.execute(
                    "INSERT INTO hd_plan_versions (id, plan_id, version, plan_json, created_by, note, created_at)
                     VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(id) DO NOTHING",
                    &[&ver.id, &ver.plan_id, &vv, &ver_plan_json, &ver.created_by, &ver.note, &ver.created_at],
                )
                .await
                .map_err(|e| e.to_string())?;
                tx.execute(
                    "INSERT INTO hd_plans (id, repo_id, team_id, status, current_version, data_json, created_at, updated_at)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
                     ON CONFLICT(id) DO UPDATE SET repo_id=$2, team_id=$3, status=$4, current_version=$5, data_json=$6, updated_at=$8",
                    &[&plan.id, &repo_id_p, &team_id_p, &plan.status, &pv, &raw_plan, &plan.created_at, &plan.updated_at],
                )
                .await
                .map_err(|e| e.to_string())?;
                let ev = events::insert_event_row_tx(
                    &tx,
                    seq,
                    "orchestrator",
                    "plan.versioned",
                    &created_by,
                    None,
                    json!({ "plan_id": plan_id, "version": ver.version, "note": note }),
                )
                .await?;
                tx.commit().await.map_err(|e| e.to_string())?;
                events::broadcast_event(&ev);
                Ok(ver.clone())
            }
            .await;
            match result {
                Ok(v) => return Ok(v),
                Err(e) if conn_err(&e) && attempt < 2 => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!("retry loop always returns")
    })
}

pub fn list_plan_versions(plan_id: &str) -> Result<Vec<PlanVersion>, String> {
    let hub = hub()?;
    let plan_id = plan_id.to_string();
    block_on_agora(async { plan_version_list(&hub.pg, &plan_id).await })
}

/// Release (or reject) a plan — the approval gate (Mission step 7). Only a
/// `released` plan lets its tasks be assigned.
pub fn release_plan(
    plan_id: &str,
    approved_by: &str,
    approved: bool,
) -> Result<ProjectPlan, String> {
    let hub = hub()?;
    let plan_id = plan_id.to_string();
    let approved_by = approved_by.to_string();
    block_on_agora(async {
        let mut plan = plan_get(&hub.pg, &plan_id)
            .await?
            .ok_or_else(|| format!("plan '{plan_id}' not found"))?;
        plan.status = if approved { "released" } else { "rejected" }.into();
        plan.updated_at = now();
        plan_upsert(
            &hub.pg,
            &plan,
            true,
            if approved { "plan.released" } else { "plan.rejected" },
            json!({ "id": plan.id, "approved": approved, "by": approved_by }),
        )
        .await?;
        Ok(plan)
    })
}

/// Input for one-step plan generation (Mission step 5): turns the approved
/// proposals of a team into a versioned, structured implementation plan and
/// binds the resulting tasks to it. The plan lands `draft` — the operator
/// refines it and releases it through the approval gate.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GeneratePlanInput {
    pub team_id: String,
    /// Specific proposals; omit to take all approved (or all, when
    /// `only_approved` is false).
    #[serde(default)]
    pub proposal_ids: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub only_approved: bool,
    /// Optional explicit plan id; generated when empty.
    #[serde(default)]
    pub plan_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneratedPlan {
    pub plan: ProjectPlan,
    pub version: PlanVersion,
    pub tasks: Vec<PipelineTask>,
    pub skipped: usize,
    pub plan_markdown: String,
}

/// One-step plan generation (Mission step 5): builds a structured plan
/// document (phases, milestones, tasks with dependencies, acceptance
/// criteria, QA, security, integration/deployment, docs, monitoring/rollback
/// and readiness criteria) from the team's approved proposals, binds the
/// tasks to the plan, and stores the first plan version. Lands `draft`; the
/// operator releases it via [`release_plan`].
pub fn generate_plan(input: GeneratePlanInput) -> Result<GeneratedPlan, String> {
    let hub = hub()?;
    block_on_agora(async {
        let team = team_get(&hub.pg, &input.team_id.trim())
            .await?
            .ok_or_else(|| format!("team '{}' not found", input.team_id))?;

        // Select the proposals to build the plan from.
        let proposals = proposal_list(&hub.pg, None).await?;
        let mut selected: Vec<RepoProposal> = Vec::new();
        let mut skipped = 0usize;
        for prop in proposals {
            let repo_matches = team
                .repo_path
                .as_deref()
                .map(|r| prop.repo_path == r)
                .unwrap_or(false);
            let explicit = input
                .proposal_ids
                .as_ref()
                .map(|ids| ids.contains(&prop.id))
                .unwrap_or(false);
            if !repo_matches && !explicit {
                skipped += 1;
                continue;
            }
            let chosen = match &input.proposal_ids {
                Some(ids) => ids.contains(&prop.id),
                None => !input.only_approved || prop.status == "approved",
            };
            if !chosen || prop.status == "converted" {
                skipped += 1;
                continue;
            }
            selected.push(prop);
        }

        // The plan id (explicit or derived), created as a draft.
        let plan_id = match input.plan_id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!("plan-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        };

        // Convert the selected proposals into tasks bound to the plan.
        let mut tasks: Vec<PipelineTask> = Vec::new();
        for prop in selected.clone() {
            let description = format!(
                "{}\n\nQuelle: {}:{}",
                prop.snippet, prop.source_file, prop.source_line
            );
            let task = do_create_task(
                &hub.pg,
                CreateTaskInput {
                    team_id: team.id.clone(),
                    title: prop.title.clone(),
                    description,
                    acceptance: String::new(),
                    task_type: "feat".into(),
                    priority: "medium".into(),
                    depends_on: Vec::new(),
                    plan_id: Some(plan_id.clone()),
                },
            )
            .await?;
            let mut converted = prop.clone();
            converted.status = "converted".into();
            converted.task_id = Some(task.id.clone());
            converted.updated_at = now();
            proposal_upsert(
                &hub.pg,
                &converted,
                false,
                "proposal.converted",
                json!({ "id": converted.id, "task_id": task.id }),
            )
            .await?;
            tasks.push(task);
        }

        // Structured plan document (operator-refinable defaults).
        let task_entries: Vec<Value> = tasks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "acceptance": t.acceptance,
                    "depends_on": t.depends_on,
                    "status": t.status,
                })
            })
            .collect();
        let plan_json = json!({
            "phases": [
                { "id": "development", "name": "Development", "milestone": "Features implemented & reviewed" },
                { "id": "quality", "name": "Quality Assurance", "milestone": "Tests & reviews pass" },
                { "id": "integration", "name": "Integration & Deployment", "milestone": "Integrated & deployed to staging" },
                { "id": "operations", "name": "Operations", "milestone": "Monitoring & rollback verified" },
            ],
            "tasks": task_entries,
            "acceptance_criteria": "Each task's acceptance criteria must be met and verified by the reviewer.",
            "qa": "Full test suite green; regression coverage for changed paths.",
            "security": "Security review of changes; no new critical findings.",
            "integration_deployment": "Task branches integrated; staging deployment verified.",
            "docs": "Documentation updated for shipped changes.",
            "monitoring_rollback": "Monitoring/logging in place; rollback path verified.",
            "readiness_criteria": [
                "all tasks pushed",
                "no failed tasks",
                "plan released",
                "tests pass",
                "security checks pass",
                "rollback verified",
            ],
        });

        let ts = now();
        let existing = plan_get(&hub.pg, &plan_id).await?;
        let plan = ProjectPlan {
            id: plan_id.clone(),
            repo_id: existing.as_ref().and_then(|p| p.repo_id.clone()),
            team_id: Some(team.id.clone()),
            status: existing.as_ref().map(|p| p.status.clone()).unwrap_or_else(|| "draft".into()),
            current_version: 0,
            plan_json: plan_json.clone(),
            created_at: existing.as_ref().map(|p| p.created_at.clone()).unwrap_or_else(|| ts.clone()),
            updated_at: ts.clone(),
        };
        plan_upsert(&hub.pg, &plan, false, "plan.generated", json!({ "id": plan.id })).await?;

        // Store version 1 (task list + structure).
        let version = 1i64;
        let ver = PlanVersion {
            id: format!("planver-{}", uuid::Uuid::new_v4().simple()),
            plan_id: plan_id.clone(),
            version,
            plan_json: plan_json.clone(),
            created_by: "orchestrator".into(),
            note: "generated from approved proposals".into(),
            created_at: now(),
        };
        let ver_plan_json = serde_json::to_string(&ver.plan_json).unwrap_or_else(|_| "{}".into());
        let vv = PgInt(version);
        let mut plan_v1 = plan.clone();
        plan_v1.current_version = version;
        let raw_plan = serde_json::to_string(&plan_v1).map_err(|e| e.to_string())?;
        let repo_id_p = opt_str(&plan_v1.repo_id);
        let team_id_p = opt_str(&plan_v1.team_id);
        let pv = PgInt(version);
        let seq = hub.pg.next_event_seq().await?;
        let mut c = hub.pg.acquire().await.map_err(|e| e.to_string())?;
        let tx = c.transaction().await.map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO hd_plan_versions (id, plan_id, version, plan_json, created_by, note, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(id) DO NOTHING",
            &[&ver.id, &ver.plan_id, &vv, &ver_plan_json, &ver.created_by, &ver.note, &ver.created_at],
        )
        .await
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO hd_plans (id, repo_id, team_id, status, current_version, data_json, created_at, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
             ON CONFLICT(id) DO UPDATE SET repo_id=$2, team_id=$3, status=$4, current_version=$5, data_json=$6, updated_at=$8",
            &[&plan_v1.id, &repo_id_p, &team_id_p, &plan_v1.status, &pv, &raw_plan, &plan_v1.created_at, &plan_v1.updated_at],
        )
        .await
        .map_err(|e| e.to_string())?;
        let ev = events::insert_event_row_tx(
            &tx,
            seq,
            "orchestrator",
            "plan.generated",
            "orchestrator",
            None,
            json!({ "plan_id": plan_id, "tasks": tasks.len(), "version": version }),
        )
        .await?;
        tx.commit().await.map_err(|e| e.to_string())?;
        events::broadcast_event(&ev);

        // Markdown summary.
        let mut plan_lines = vec![
            format!("# Plan: {} ({})", team.name, plan_id),
            String::new(),
            format!("- Status: draft · Version: {version} · Tasks: {}", tasks.len()),
            String::new(),
            "## Tasks".to_string(),
        ];
        for t in &tasks {
            plan_lines.push(format!("- [ ] {} (`{}`)", t.title, t.id));
        }
        plan_lines.push(String::new());
        plan_lines.push("## Phases".to_string());
        for phase in ["Development", "Quality Assurance", "Integration & Deployment", "Operations"] {
            plan_lines.push(format!("- {phase}"));
        }

        Ok(GeneratedPlan {
            plan: plan_v1,
            version: ver,
            tasks,
            skipped,
            plan_markdown: plan_lines.join("\n"),
        })
    })
}

/// Verifiable production-readiness assessment for a team's pipeline
/// (Mission step 11). Checks clear criteria and produces a report as the
/// evidence base for a (separately approved) production deployment. It does
/// not deploy anything — the deployment stays behind an explicit approval.
pub fn production_readiness(team_id: &str) -> Result<ReadinessReport, String> {
    let hub = hub()?;
    let team_id = team_id.to_string();
    block_on_agora(async {
        let team = team_get(&hub.pg, &team_id)
            .await?
            .ok_or_else(|| format!("team '{team_id}' not found"))?;
        let tasks = task_list(&hub.pg).await?;
        let team_tasks: Vec<&PipelineTask> = tasks.iter().filter(|t| t.team_id == team.id).collect();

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
            counts.insert(
                st.to_string(),
                json!(team_tasks.iter().filter(|t| t.status == st).count()),
            );
        }

        let live: Vec<String> = team_tasks
            .iter()
            .filter(|t| !matches!(t.status.as_str(), "pushed" | "cancelled"))
            .map(|t| format!("{}({})", t.id, t.status))
            .collect();
        let failed: Vec<String> = team_tasks
            .iter()
            .filter(|t| t.status == "failed")
            .map(|t| t.id.clone())
            .collect();
        let pushed_no_commit: Vec<String> = team_tasks
            .iter()
            .filter(|t| t.status == "pushed" && t.commit_sha.as_deref().unwrap_or("").is_empty())
            .map(|t| t.id.clone())
            .collect();

        let mut plan_ids: Vec<String> = Vec::new();
        for t in team_tasks.iter() {
            if let Some(pid) = t.plan_id.as_deref() {
                if !plan_ids.contains(&pid.to_string()) {
                    plan_ids.push(pid.to_string());
                }
            }
        }
        let mut unreleased: Vec<String> = Vec::new();
        for pid in &plan_ids {
            match plan_get(&hub.pg, pid).await? {
                Some(p) if p.status == "released" => {}
                Some(p) => unreleased.push(format!("{pid}({})", p.status)),
                None => unreleased.push(format!("{pid}(missing)")),
            }
        }

        let criteria = vec![
            ReadinessCriterion {
                name: "all_tasks_terminal".into(),
                met: live.is_empty(),
                detail: if live.is_empty() {
                    format!("all {} task(s) pushed or cancelled", team_tasks.len())
                } else {
                    format!("{} live task(s): {}", live.len(), live.join(", "))
                },
            },
            ReadinessCriterion {
                name: "no_failed_tasks".into(),
                met: failed.is_empty(),
                detail: if failed.is_empty() {
                    "no failed tasks".into()
                } else {
                    format!("{} failed: {}", failed.len(), failed.join(", "))
                },
            },
            ReadinessCriterion {
                name: "plans_released".into(),
                met: unreleased.is_empty(),
                detail: if plan_ids.is_empty() {
                    "no plan bound".into()
                } else if unreleased.is_empty() {
                    format!("all {} bound plan(s) released", plan_ids.len())
                } else {
                    format!("unreleased: {}", unreleased.join(", "))
                },
            },
            ReadinessCriterion {
                name: "pushed_tasks_have_commits".into(),
                met: pushed_no_commit.is_empty(),
                detail: if pushed_no_commit.is_empty() {
                    "all pushed tasks have a commit".into()
                } else {
                    format!("{} without commit: {}", pushed_no_commit.len(), pushed_no_commit.join(", "))
                },
            },
        ];

        let ready = criteria.iter().all(|c| c.met);
        let mut report_lines = vec![
            format!("# Production-Readiness: {} ({})", team.name, team.id),
            String::new(),
            format!("- Ready: **{}**", if ready { "YES" } else { "NO" }),
            String::new(),
            "## Criteria".to_string(),
        ];
        for c in &criteria {
            report_lines.push(format!(
                "- [{}] {} — {}",
                if c.met { "x" } else { " " },
                c.name,
                c.detail
            ));
        }
        report_lines.push(String::new());
        report_lines.push("## Task status".to_string());
        for (k, v) in &counts {
            report_lines.push(format!("- {}: {}", k, v));
        }

        Ok(ReadinessReport {
            team_id: team.id,
            ready,
            criteria,
            task_counts: Value::Object(counts),
            report_markdown: report_lines.join("\n"),
            generated_at: now(),
        })
    })
}

// ---------- Public sync API (Agora-backed) ----------

pub fn list_agents() -> Result<Vec<AgentConfig>, String> {
    let hub = hub()?;
    block_on_agora(async { agent_list(&hub.pg).await })
}

pub fn get_agent(id: &str) -> Result<Option<AgentConfig>, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { agent_get(&hub.pg, &id).await })
}

pub fn upsert_agent(input: UpsertAgentInput) -> Result<AgentConfig, String> {
    let hub = hub()?;
    block_on_agora(async {
        let ts = now();
        let id = match input.id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!("agent-{}", slugify(&input.name)),
        };
        if input.name.trim().is_empty() {
            return Err("agent name is required".into());
        }
        let existing = agent_get(&hub.pg, &id).await?;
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
                .map(|a| a.created_at)
                .unwrap_or_else(|| ts.clone()),
            updated_at: ts,
        };
        agent_upsert(&hub.pg, &agent, true).await?;
        Ok(agent)
    })
}

pub fn delete_agent(id: &str) -> Result<bool, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { agent_delete(&hub.pg, &id).await })
}

pub fn list_custom_runners() -> Result<Vec<CustomRunner>, String> {
    let hub = hub()?;
    block_on_agora(async { runner_list(&hub.pg).await })
}

pub fn upsert_custom_runner(input: UpsertRunnerInput) -> Result<CustomRunner, String> {
    let hub = hub()?;
    block_on_agora(async {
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
        let ts = now();
        let id = match input.id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!("runner-{}", slugify(&input.label)),
        };
        let existing = runner_list(&hub.pg).await?.into_iter().find(|r| r.id == id);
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
        runner_upsert(&hub.pg, &runner, true).await?;
        Ok(runner)
    })
}

pub fn delete_custom_runner(id: &str) -> Result<bool, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { runner_delete(&hub.pg, &id).await })
}

/// Map a persistent custom CLI runner into a `RunnerPreset` so it merges with the
/// built-in presets and is consumable everywhere (hub tool, WebUI, task engine).
pub fn custom_runner_presets() -> Vec<crate::runner_engine::RunnerPreset> {
    // Runner presets must also work without Agora (built-ins only) — degrade
    // silently when the hub is unavailable.
    let Ok(hub) = hub() else {
        return Vec::new();
    };
    block_on_agora(async {
        runner_list(&hub.pg)
            .await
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
    })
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

pub fn list_teams() -> Result<Vec<Team>, String> {
    let hub = hub()?;
    block_on_agora(async { team_list(&hub.pg).await })
}

pub fn get_team(id: &str) -> Result<Option<Team>, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { team_get(&hub.pg, &id).await })
}

pub fn upsert_team(input: UpsertTeamInput) -> Result<Team, String> {
    let hub = hub()?;
    block_on_agora(async {
        if input.name.trim().is_empty() {
            return Err("team name is required".into());
        }
        let ts = now();
        let id = match input.id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!("team-{}", slugify(&input.name)),
        };
        let source = if !input.source.trim().is_empty() {
            input.source.trim().to_string()
        } else if input.repo_path.is_some() {
            "repo".into()
        } else if input.plan.is_some() {
            "plan".into()
        } else {
            "manual".into()
        };
        let existing = team_get(&hub.pg, &id).await?;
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
        team_upsert(&hub.pg, &team, true, "team.upserted").await?;
        Ok(team)
    })
}

pub fn delete_team(id: &str) -> Result<bool, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async {
        let tasks = task_list(&hub.pg).await?;
        if let Some(active) = tasks
            .iter()
            .find(|t| t.team_id == id && !matches!(t.status.as_str(), "pushed" | "cancelled"))
        {
            return Err(format!(
                "team '{id}' still has live pipeline task '{}' ({}); cancel or delete it first",
                active.id, active.status
            ));
        }
        // Cascade with dead-connection retry (the deletes are idempotent).
        for attempt in 0..3u32 {
            let result: Result<bool, String> = async {
                let seq = hub.pg.next_event_seq().await?;
                let mut c = hub.pg.acquire().await.map_err(|e| e.to_string())?;
                let tx = c.transaction().await.map_err(|e| e.to_string())?;
                for task in tasks.iter().filter(|t| t.team_id == id) {
                    tx.execute("DELETE FROM hd_orch_tasks WHERE id = $1", &[&task.id])
                        .await
                        .map_err(|e| e.to_string())?;
                }
                let n = tx
                    .execute("DELETE FROM hd_orch_teams WHERE id = $1", &[&id])
                    .await
                    .map_err(|e| e.to_string())?;
                let ev = events::insert_event_row_tx(
                    &tx,
                    seq,
                    "orchestrator",
                    "team.deleted",
                    "orchestrator",
                    None,
                    json!({ "id": id, "cascaded_tasks": tasks.iter().filter(|t| t.team_id == id).count() }),
                )
                .await?;
                tx.commit().await.map_err(|e| e.to_string())?;
                events::broadcast_event(&ev);
                Ok(n > 0)
            }
            .await;
            match result {
                Ok(v) => return Ok(v),
                Err(e) if conn_err(&e) && attempt < 2 => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!("retry loop always returns")
    })
}

/// Auto-build a team from a repo path and/or plan text: creates the full
/// deterministic roster (planner, N workers, reviewer, pusher) as persistent
/// agent configs — each with role, model, runner, skills, system prompt,
/// memory binding and permissions — and persists the team binding them.
pub fn build_team(input: BuildTeamInput) -> Result<Team, String> {
    let hub = hub()?;
    block_on_agora(async {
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
            let ts = now();
            let id = agent_id_for(&team_slug, role, *index);
            let existing = agent_get(&hub.pg, &id).await?;
            let agent = AgentConfig {
                id: id.clone(),
                name: label,
                role: role.to_string(),
                model: model.clone(),
                runner: runner.clone(),
                skills: skills.iter().map(|s| s.to_string()).collect(),
                system_prompt: prompt.to_string(),
                memory_enabled: true,
                permissions: perms.iter().map(|s| s.to_string()).collect(),
                status: "active".into(),
                created_at: existing.map(|a| a.created_at).unwrap_or_else(|| ts.clone()),
                updated_at: ts,
            };
            agent_upsert(&hub.pg, &agent, false).await?;
            agent_ids.push(agent.id);
        }

        let ts = now();
        let existing = team_get(&hub.pg, &team_id).await?;
        let team = Team {
            id: team_id.clone(),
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
            created_at: existing.map(|t| t.created_at).unwrap_or_else(|| ts.clone()),
            updated_at: ts,
        };
        team_upsert(&hub.pg, &team, true, "team.built").await?;
        Ok(team)
    })
}

pub fn list_tasks() -> Result<Vec<PipelineTask>, String> {
    let hub = hub()?;
    block_on_agora(async { task_list(&hub.pg).await })
}

pub fn get_task(id: &str) -> Result<Option<PipelineTask>, String> {
    let hub = hub()?;
    let id = id.to_string();
    block_on_agora(async { task_get(&hub.pg, &id).await })
}

/// The task creator writes a task: it lands `open`, unassigned.
/// Async core of [`create_task`] — shared by the sync wrapper and by
/// `convert_plan` (no nested `block_on_agora` bridges).
async fn do_create_task(
    pg: &crate::agora::AgoraPg,
    input: CreateTaskInput,
) -> Result<PipelineTask, String> {
    {
        if input.title.trim().is_empty() {
            return Err("task title is required".into());
        }
        let team = team_get(pg, &input.team_id.trim())
            .await?
            .ok_or_else(|| format!("team '{}' not found", input.team_id))?;
        if team.status != "active" {
            return Err(format!("team '{}' is not active", team.id));
        }
        let ts = now();
        let short = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let mut task = PipelineTask {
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
            depends_on: input.depends_on,
            plan_id: input.plan_id,
            lease_until: None,
            heartbeat_at: None,
            attempt: 0,
            max_attempts: default_max_attempts(),
            idempotency_key: None,
            created_at: ts.clone(),
            updated_at: ts,
        };
        task.idempotency_key = Some(task.id.clone());
        task_upsert(
            pg,
            &task,
            true,
            "task.created",
            json!({ "id": task.id, "team_id": task.team_id, "title": task.title }),
        )
        .await?;
        Ok(task)
    }
}

/// The task creator writes a task: it lands `open`, unassigned.
pub fn create_task(input: CreateTaskInput) -> Result<PipelineTask, String> {
    let hub = hub()?;
    block_on_agora(async { do_create_task(&hub.pg, input).await })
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
/// on the tsk engine with the agent's runner, model and composed prompt, and
/// sets the execution lease (Masterplan §5.3).
pub fn assign_task(task_id: &str, agent_id: &str) -> Result<PipelineTask, String> {
    let hub = hub()?;
    let task_id = task_id.to_string();
    let agent_id = agent_id.to_string();
    block_on_agora(async {
        let mut task = task_get(&hub.pg, &task_id)
            .await?
            .ok_or_else(|| format!("task '{task_id}' not found"))?;
        if !is_assignable(&task.status) {
            return Err(format!(
                "task '{task_id}' is in status '{}'; only open/rejected/failed tasks can be assigned",
                task.status
            ));
        }
        // Approval gate: a task bound to a plan may only run once that plan
        // has been released (Mission step 7). Tasks without a plan_id are
        // unaffected (backward compatible).
        if let Some(plan_id) = task.plan_id.as_deref() {
            let plan = plan_get(&hub.pg, plan_id)
                .await?
                .ok_or_else(|| {
                    format!("task '{task_id}' references plan '{plan_id}' which was not found")
                })?;
            if plan.status != "released" {
                return Err(format!(
                    "task '{task_id}' belongs to plan '{plan_id}' in status '{}' — release the plan (approval gate) before assigning its tasks",
                    plan.status
                ));
            }
        }
        let agent = agent_get(&hub.pg, &agent_id)
            .await?
            .ok_or_else(|| format!("agent '{agent_id}' not found"))?;
        if agent.status != "active" {
            return Err(format!("agent '{agent_id}' is not active"));
        }
        let team = team_get(&hub.pg, &task.team_id)
            .await?
            .ok_or_else(|| format!("team '{}' not found", task.team_id))?;
        let repo = team
            .repo_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("team '{}' has no repo_path; pipeline tasks need a repository", team.id))?;

        // Task chaining: every dependency must be finished (pushed) or cancelled.
        let all = task_list(&hub.pg).await?;
        for dep in &task.depends_on {
            match all.iter().find(|t| &t.id == dep) {
                Some(d) if matches!(d.status.as_str(), "pushed" | "cancelled") => {}
                Some(d) => {
                    return Err(format!(
                        "task '{task_id}' depends on '{dep}' which is in status '{}' (must be pushed or cancelled first)",
                        d.status
                    ))
                }
                None => return Err(format!("dependency '{dep}' not found")),
            }
        }

        // One-task-per-agent invariant.
        if let Some(busy) = all
            .iter()
            .find(|t| t.assigned_agent.as_deref() == Some(agent_id.as_str()) && is_holding(&t.status))
        {
            return Err(format!(
                "agent '{agent_id}' already holds task '{}' ({}); exactly one task per agent",
                busy.id, busy.status
            ));
        }

        let prompt = build_agent_prompt(&agent, &task, &team);
        let tsk_path = crate::sandbox::sandbox_db_path()?;
        let queued = crate::tsk_engine::enqueue_task_in(
            &tsk_path,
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

        let agents = agent_list(&hub.pg).await?;
        let reviewer = reviewer_agent_for(&team, &agents);
        let now_ts = Utc::now();
        task.status = "assigned".into();
        task.assigned_agent = Some(agent.id);
        task.reviewer_agent = reviewer.map(|r| r.id);
        task.tsk_task_id = Some(queued.id);
        task.review_note = None;
        task.lease_until = Some(now_ts.timestamp() + 1800);
        task.heartbeat_at = Some(now());
        task.attempt += 1;
        task.updated_at = now();
        task_upsert(
            &hub.pg,
            &task,
            true,
            "task.assigned",
            json!({
                "id": task.id, "agent": task.assigned_agent, "tsk_task": task.tsk_task_id,
                "attempt": task.attempt, "lease_until": task.lease_until,
            }),
        )
        .await?;
        // Wake the worker loop so the assigned task starts right away.
        crate::tsk_engine::notify_queue_changed();
        Ok(task)
    })
}

/// Sync pipeline state from the tsk engine. `assigned`→`running` while the
/// worker executes, `succeeded`→`in_review` (and auto-enqueues the reviewer's
/// own task), `failed`→`failed` (with attempt bookkeeping for retry),
/// `cancelled`→`cancelled`. Leases are renewed while running.
/// Async core of [`sync_task`]. Shared by the sync wrapper and by
/// `pipeline_status`, which must never nest `block_on_agora` calls (the
/// standalone bridge builds a current-thread runtime; a nested
/// `block_in_place` inside it panics).
async fn do_sync_task(
    pg: &crate::agora::AgoraPg,
    task_id: &str,
) -> Result<PipelineTask, String> {
    {
        let mut task = task_get(pg, task_id)
            .await?
            .ok_or_else(|| format!("task '{task_id}' not found"))?;
        if !matches!(task.status.as_str(), "assigned" | "running") {
            return Ok(task);
        }
        let tsk_id = task
            .tsk_task_id
            .as_deref()
            .ok_or_else(|| format!("task '{task_id}' has no tsk execution"))?;
        let tsk_path = crate::sandbox::sandbox_db_path()?;
        let tsk = crate::tsk_engine::get_task_in(&tsk_path, tsk_id)?;
        let event_type;
        let payload;
        match tsk.status.as_str() {
            "queued" => {
                task.status = "assigned".into();
                event_type = "task.synced";
                payload = json!({ "id": task.id, "tsk": "queued" });
            }
            "running" => {
                task.status = "running".into();
                task.heartbeat_at = Some(now());
                task.lease_until = Some(Utc::now().timestamp() + 1800);
                event_type = "task.synced";
                payload = json!({ "id": task.id, "tsk": "running", "attempt": task.attempt });
            }
            "succeeded" => {
                task.status = "in_review".into();
                task.lease_until = None;
                // Auto-dispatch the reviewer unless one already exists or the
                // team has no active reviewer.
                if task.review_tsk_task_id.is_none() {
                    if let Some(reviewer_id) = task.reviewer_agent.as_deref() {
                        if let (Ok(Some(reviewer)), Ok(Some(team))) = (
                            agent_get(pg, reviewer_id).await,
                            team_get(pg, &task.team_id).await,
                        ) {
                            let prompt = build_review_prompt(&reviewer, &task, &team, &tsk);
                            let review_queued = crate::tsk_engine::enqueue_task_in(
                                &tsk_path,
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
                event_type = "task.in_review";
                payload = json!({ "id": task.id, "review_tsk": task.review_tsk_task_id });
            }
            "failed" => {
                task.status = "failed".into();
                task.lease_until = None;
                event_type = "task.failed";
                payload = json!({ "id": task.id, "attempt": task.attempt, "tsk": "failed" });
            }
            "cancelled" => {
                task.status = "cancelled".into();
                task.lease_until = None;
                event_type = "task.cancelled";
                payload = json!({ "id": task.id });
            }
            other => {
                return Err(format!("unknown tsk task status '{other}' for task '{task_id}'"))
            }
        }
        task.updated_at = now();
        task_upsert(pg, &task, true, event_type, payload).await?;
        Ok(task)
    }
}

/// Sync pipeline state from the tsk engine. `assigned`→`running` while the
/// worker executes, `succeeded`→`in_review` (and auto-enqueues the reviewer's
/// own task), `failed`→`failed` (with attempt bookkeeping for retry),
/// `cancelled`→`cancelled`. Leases are renewed while running.
pub fn sync_task(task_id: &str) -> Result<PipelineTask, String> {
    let hub = hub()?;
    let task_id = task_id.to_string();
    block_on_agora(async { do_sync_task(&hub.pg, &task_id).await })
}

/// Reviewer verdict gate. Only `in_review` tasks can be approved/rejected;
/// approval unlocks the pusher, rejection sends the task back for rework.
pub fn review_task(task_id: &str, input: ReviewTaskInput) -> Result<PipelineTask, String> {
    let hub = hub()?;
    let task_id = task_id.to_string();
    block_on_agora(async {
        let mut task = task_get(&hub.pg, &task_id)
            .await?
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
        if reviewer_id != "operator" && agent_get(&hub.pg, &reviewer_id).await?.is_none() {
            return Err(format!("reviewer '{reviewer_id}' not found"));
        }
        let approved = input.approved;
        task.status = if approved { "approved" } else { "rejected" }.into();
        task.reviewer_agent = Some(reviewer_id.clone());
        task.review_note = Some(input.note.trim().to_string());
        task.updated_at = now();
        task_upsert(
            &hub.pg,
            &task,
            true,
            if approved { "task.approved" } else { "task.rejected" },
            json!({ "id": task.id, "approved": approved, "reviewer": reviewer_id }),
        )
        .await?;
        Ok(task)
    })
}

/// Pusher step — hard-gated: only `approved` tasks may be committed/pushed.
/// Commits any remaining reviewed changes on the task branch, records the
/// commit sha, and pushes to the remote only when the team's `push_branch`
/// policy is enabled.
pub fn push_task(task_id: &str, pusher_id: Option<&str>) -> Result<PipelineTask, String> {
    let hub = hub()?;
    let task_id = task_id.to_string();
    let pusher_id = pusher_id.map(str::to_string);
    block_on_agora(async {
        let mut task = task_get(&hub.pg, &task_id)
            .await?
            .ok_or_else(|| format!("task '{task_id}' not found"))?;
        if task.status != "approved" {
            return Err(format!(
                "task '{task_id}' is in status '{}'; the pusher only commits approved work (review gate)",
                task.status
            ));
        }
        let team = team_get(&hub.pg, &task.team_id)
            .await?
            .ok_or_else(|| format!("team '{}' not found", task.team_id))?;
        let agents = agent_list(&hub.pg).await?;
        let pusher = match pusher_id.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(pid) => Some(
                agent_get(&hub.pg, pid)
                    .await?
                    .ok_or_else(|| format!("pusher agent '{pid}' not found"))?,
            ),
            None => pusher_agent_for(&team, &agents),
        };
        let tsk_id = task
            .tsk_task_id
            .as_deref()
            .ok_or_else(|| format!("task '{task_id}' has no tsk execution"))?;
        let tsk_path = crate::sandbox::sandbox_db_path()?;
        let tsk = crate::tsk_engine::get_task_in(&tsk_path, tsk_id)?;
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
        task.commit_sha = Some(sha.clone());
        task.lease_until = None;
        if let Some(p) = &pusher {
            task.review_note = Some(match task.review_note.take() {
                Some(note) => format!("{note} · pushed by {}", p.name),
                None => format!("pushed by {}", p.name),
            });
        }
        task.updated_at = now();
        task_upsert(
            &hub.pg,
            &task,
            true,
            "task.pushed",
            json!({ "id": task.id, "commit_sha": sha, "pusher": pusher.map(|p| p.id) }),
        )
        .await?;
        Ok(task)
    })
}

/// Cancel a task (off-ramp). Non-terminal tasks only; also cancels the tsk
/// execution when it has not finished yet and frees the assigned agent.
pub fn cancel_task(task_id: &str) -> Result<PipelineTask, String> {
    let hub = hub()?;
    let task_id = task_id.to_string();
    block_on_agora(async {
        let mut task = task_get(&hub.pg, &task_id)
            .await?
            .ok_or_else(|| format!("task '{task_id}' not found"))?;
        if matches!(task.status.as_str(), "pushed" | "cancelled") {
            return Err(format!("task '{task_id}' is already {}", task.status));
        }
        if let Some(tsk_id) = task.tsk_task_id.as_deref() {
            let tsk_path = crate::sandbox::sandbox_db_path()?;
            let _ = crate::tsk_engine::cancel_task_in(&tsk_path, tsk_id);
        }
        crate::tsk_engine::notify_queue_changed();
        task.status = "cancelled".into();
        task.lease_until = None;
        task.updated_at = now();
        task_upsert(
            &hub.pg,
            &task,
            true,
            "task.cancelled",
            json!({ "id": task.id }),
        )
        .await?;
        Ok(task)
    })
}

/// Delete a pipeline task row. Any pending runner execution is cancelled
/// first so no orphaned tsk task keeps running.
pub fn delete_task(task_id: &str) -> Result<bool, String> {
    let hub = hub()?;
    let task_id = task_id.to_string();
    block_on_agora(async {
        if let Some(task) = task_get(&hub.pg, &task_id).await? {
            if task.status != "pushed" {
                if let Some(tsk_id) = task.tsk_task_id.as_deref() {
                    let tsk_path = crate::sandbox::sandbox_db_path()?;
                    let _ = crate::tsk_engine::cancel_task_in(&tsk_path, tsk_id);
                }
                crate::tsk_engine::notify_queue_changed();
            }
        }
        let n = state_with_event(
            &hub.pg,
            "DELETE FROM hd_orch_tasks WHERE id = $1",
            &[&task_id],
            "task.deleted",
            "orchestrator",
            json!({ "id": task_id }),
        )
        .await?;
        Ok(n > 0)
    })
}

/// Scan a repository's markdown files for task proposals. Re-scanning is
/// idempotent: proposals are keyed by (repo, file, line), so operator state
/// (approved/rejected/converted) survives repeated scans.
pub fn scan_repo_for_proposals(input: ScanRepoInput) -> Result<Vec<RepoProposal>, String> {
    let hub = hub()?;
    block_on_agora(async {
        let repo = PathBuf::from(input.repo_path.trim());
        if !repo.is_dir() {
            return Err(format!("repo_path is not a directory: {}", repo.display()));
        }
        let max_proposals = input.max_proposals.unwrap_or(200).clamp(1, 500);
        let extracted = extract_proposals(&repo, max_proposals);
        let existing = proposal_list(&hub.pg, Some(&input.repo_path)).await?;
        let ts = now();
        let mut result: Vec<RepoProposal> = Vec::new();
        for ex in extracted {
            let key = (ex.source_file.clone(), ex.source_line);
            if let Some(mut prop) = existing
                .iter()
                .find(|p| (p.source_file.clone(), p.source_line) == key)
                .cloned()
            {
                prop.title = ex.title;
                prop.snippet = ex.snippet;
                prop.done = ex.done;
                prop.updated_at = ts.clone();
                proposal_upsert(
                    &hub.pg,
                    &prop,
                    false,
                    "proposal.scanned",
                    json!({ "id": prop.id }),
                )
                .await?;
                result.push(prop);
                continue;
            }
            let prop = RepoProposal {
                id: format!(
                    "prop-{}-{}",
                    slugify(&ex.title.chars().take(40).collect::<String>()),
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                ),
                repo_id: None,
                repo_path: input.repo_path.trim().to_string(),
                title: ex.title,
                snippet: ex.snippet,
                source_file: ex.source_file,
                source_line: ex.source_line,
                done: ex.done,
                status: "proposed".into(),
                task_id: None,
                created_at: ts.clone(),
                updated_at: ts.clone(),
            };
            proposal_upsert(
                &hub.pg,
                &prop,
                false,
                "proposal.scanned",
                json!({ "id": prop.id }),
            )
            .await?;
            result.push(prop);
        }
        let _ = events::append_event(
            &hub.pg,
            "orchestrator",
            "proposal.scanned",
            "orchestrator",
            None,
            json!({ "repo_path": input.repo_path.trim(), "count": result.len() }),
        )
        .await;
        Ok(result)
    })
}

pub fn list_proposals(repo_path: Option<&str>) -> Result<Vec<RepoProposal>, String> {
    let hub = hub()?;
    let repo_path = repo_path.map(str::to_string);
    block_on_agora(async { proposal_list(&hub.pg, repo_path.as_deref()).await })
}

/// Operator review step: proposed → approved | rejected. Converted proposals
/// are locked (their task already exists). Every review writes a revision row
/// so the proposal stays versionable (Mission step 4).
pub fn review_proposal(
    proposal_id: &str,
    approved: bool,
    created_by: &str,
) -> Result<RepoProposal, String> {
    let hub = hub()?;
    let proposal_id = proposal_id.to_string();
    let created_by = created_by.to_string();
    block_on_agora(async {
        let all = proposal_list(&hub.pg, None).await?;
        let mut prop = all
            .into_iter()
            .find(|p| p.id == proposal_id)
            .ok_or_else(|| format!("proposal '{proposal_id}' not found"))?;
        if prop.status == "converted" {
            return Err(format!(
                "proposal '{proposal_id}' is already converted into task {:?}",
                prop.task_id
            ));
        }
        prop.status = if approved { "approved" } else { "rejected" }.into();
        prop.updated_at = now();
        let raw = serde_json::to_string(&prop).map_err(|e| e.to_string())?;
        // Plain-column read + Rust-side max: Agora's pgwire misreports the OID
        // of computed columns (COALESCE/MAX), which breaks PgInt decoding —
        // plain INTEGER columns are the proven pattern (see jobs.rs).
        let rev_rows = hub
            .pg
            .query(
                "SELECT version FROM hd_proposal_revisions WHERE proposal_id = $1",
                &[&proposal_id],
            )
            .await
            .map_err(|e| e.to_string())?;
        let version = rev_rows
            .iter()
            .map(|r| r.get::<_, PgInt>(0).0)
            .max()
            .unwrap_or(0);
        let rev_id = format!("prev-{}", uuid::Uuid::new_v4().simple());
        let rev = PgInt(version + 1);
        let ts = now();
        for attempt in 0..3u32 {
            let result: Result<RepoProposal, String> = async {
                let seq = hub.pg.next_event_seq().await?;
                let mut c = hub.pg.acquire().await.map_err(|e| e.to_string())?;
                let tx = c.transaction().await.map_err(|e| e.to_string())?;
                tx.execute(
                    "INSERT INTO hd_proposal_revisions (id, proposal_id, version, data_json, created_by, created_at)
                     VALUES ($1,$2,$3,$4,$5,$6)",
                    &[&rev_id, &proposal_id, &rev, &raw, &created_by, &ts],
                )
                .await
                .map_err(|e| e.to_string())?;
                tx.execute(
                    "INSERT INTO hd_orch_proposals (id, repo_id, repo_path, status, data_json, created_at, updated_at)
                     VALUES ($1,$2,$3,$4,$5,$6,$7)
                     ON CONFLICT(id) DO UPDATE SET status=$4, data_json=$5, updated_at=$7",
                    &[
                        &prop.id,
                        &opt_str(&prop.repo_id),
                        &prop.repo_path,
                        &prop.status,
                        &raw,
                        &prop.created_at,
                        &prop.updated_at,
                    ],
                )
                .await
                .map_err(|e| e.to_string())?;
                let ev = events::insert_event_row_tx(
                    &tx,
                    seq,
                    "orchestrator",
                    "proposal.reviewed",
                    &created_by,
                    None,
                    json!({ "id": prop.id, "approved": approved, "version": version + 1 }),
                )
                .await?;
                tx.commit().await.map_err(|e| e.to_string())?;
                events::broadcast_event(&ev);
                Ok(prop.clone())
            }
            .await;
            match result {
                Ok(v) => return Ok(v),
                Err(e) if conn_err(&e) && attempt < 2 => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!("retry loop always returns")
    })
}

/// The operator turns approved proposals into the real plan: one pipeline
/// task per proposal (open, unassigned — the team's planner/assignment flow
/// takes it from there until production-ready). Returns the created tasks
/// plus a markdown plan checklist for the operator.
pub fn convert_plan(input: ConvertPlanInput) -> Result<ConvertPlanResult, String> {
    let hub = hub()?;
    block_on_agora(async {
        let team = team_get(&hub.pg, &input.team_id.trim())
            .await?
            .ok_or_else(|| format!("team '{}' not found", input.team_id))?;
        let proposals = proposal_list(&hub.pg, None).await?;
        let mut selected: Vec<RepoProposal> = Vec::new();
        let mut skipped = 0usize;
        for prop in proposals {
            let repo_matches = team
                .repo_path
                .as_deref()
                .map(|r| prop.repo_path == r)
                .unwrap_or(false);
            let explicit = input
                .proposal_ids
                .as_ref()
                .map(|ids| ids.contains(&prop.id))
                .unwrap_or(false);
            if !repo_matches && !explicit {
                skipped += 1;
                continue;
            }
            let chosen = match &input.proposal_ids {
                Some(ids) => ids.contains(&prop.id),
                None => !input.only_approved || prop.status == "approved",
            };
            if !chosen || prop.status == "converted" {
                skipped += 1;
                continue;
            }
            selected.push(prop);
        }

        let mut created = Vec::new();
        let mut plan_lines = vec![
            format!("# Plan: {} ({})", team.name, team.id),
            String::new(),
        ];
        for prop in selected {
            let description = format!(
                "{}\n\nQuelle: {}:{}",
                prop.snippet, prop.source_file, prop.source_line
            );
            let task = do_create_task(
                &hub.pg,
                CreateTaskInput {
                    team_id: team.id.clone(),
                    title: prop.title.clone(),
                    description,
                    acceptance: String::new(),
                    task_type: "feat".into(),
                    priority: "medium".into(),
                    depends_on: Vec::new(),
                    plan_id: input.plan_id.clone(),
                },
            )
            .await?;
            let mut converted = prop.clone();
            converted.status = "converted".into();
            converted.task_id = Some(task.id.clone());
            converted.updated_at = now();
            proposal_upsert(
                &hub.pg,
                &converted,
                false,
                "proposal.converted",
                json!({ "id": converted.id, "task_id": task.id }),
            )
            .await?;
            plan_lines.push(format!(
                "- [ ] {} (`{}` ← `{}`, Quelle: {}:{})",
                task.title,
                task.id,
                prop.id,
                prop.source_file,
                prop.source_line
            ));
            created.push(task);
        }
        Ok(ConvertPlanResult {
            created,
            skipped,
            plan_markdown: plan_lines.join("\n"),
        })
    })
}

/// Live pipeline snapshot: syncs assigned/running tasks from the tsk engine
/// first, then reports teams, tasks, per-status counts, agent load and the
/// worker queue state.
pub fn pipeline_status() -> Result<Value, String> {
    let hub = hub()?;
    block_on_agora(async {
        let mut tasks = task_list(&hub.pg).await?;
        for task in tasks.iter_mut() {
            if matches!(task.status.as_str(), "assigned" | "running") {
                if let Ok(synced) = do_sync_task(&hub.pg, &task.id).await {
                    *task = synced;
                }
            }
        }
        let teams = team_list(&hub.pg).await?;
        let agents = agent_list(&hub.pg).await?;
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
            counts.insert(
                st.to_string(),
                json!(tasks.iter().filter(|t| t.status == st).count()),
            );
        }
        let agent_load: Vec<Value> = agents
            .iter()
            .map(|a| {
                let active = tasks
                    .iter()
                    .filter(|t| {
                        t.assigned_agent.as_deref() == Some(a.id.as_str())
                            && is_holding(&t.status)
                    })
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
        let tsk_path = crate::sandbox::sandbox_db_path()?;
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- Pure logic (no storage) ----------

    fn sample_team() -> Team {
        Team {
            id: "team-x".into(),
            name: "X".into(),
            source: "manual".into(),
            repo_path: Some("/repo".into()),
            plan: None,
            agent_ids: vec!["agent-x-worker".into()],
            tier: "container".into(),
            policy_id: "pol-standard".into(),
            push_branch: false,
            status: "active".into(),
            created_at: now(),
            updated_at: now(),
        }
    }

    fn sample_agent() -> AgentConfig {
        AgentConfig {
            id: "agent-x-worker".into(),
            name: "X worker".into(),
            role: "worker".into(),
            model: "auto".into(),
            runner: "claude".into(),
            skills: vec!["rust".into()],
            system_prompt: "You are a worker.".into(),
            memory_enabled: true,
            permissions: vec!["mcp:read".into()],
            status: "active".into(),
            created_at: now(),
            updated_at: now(),
        }
    }

    fn sample_task() -> PipelineTask {
        PipelineTask {
            id: "ptask-x".into(),
            team_id: "team-x".into(),
            title: "Build it".into(),
            description: "The description".into(),
            acceptance: "It works".into(),
            task_type: "feat".into(),
            priority: "medium".into(),
            status: "open".into(),
            assigned_agent: None,
            reviewer_agent: None,
            tsk_task_id: None,
            review_tsk_task_id: None,
            review_note: None,
            commit_sha: None,
            depends_on: Vec::new(),
            plan_id: None,
            lease_until: None,
            heartbeat_at: None,
            attempt: 0,
            max_attempts: 3,
            idempotency_key: Some("ptask-x".into()),
            created_at: now(),
            updated_at: now(),
        }
    }

    #[test]
    fn worker_prompt_carries_role_skills_memory_and_acceptance() {
        let prompt = build_agent_prompt(&sample_agent(), &sample_task(), &sample_team());
        assert!(prompt.contains("You are a worker."));
        assert!(prompt.contains("The description"));
        assert!(prompt.contains("It works"));
        assert!(prompt.contains("rust"));
        assert!(prompt.contains("recall_memory"));
        assert!(prompt.contains("/repo"));
    }

    #[test]
    fn role_blueprints_are_deterministic_and_clean() {
        let (prompt, skills, perms) = role_blueprint("worker");
        assert!(prompt.contains("exactly one assigned task"));
        assert!(skills.is_empty(), "worker skills stay clean — operator assigns");
        assert!(perms.contains(&"runner:exec"));
        let (_, reviewer_skills, _) = role_blueprint("reviewer");
        assert!(reviewer_skills.contains(&"code-review"));
        let (fallback_prompt, _, _) = role_blueprint("carrier-pigeon");
        assert!(fallback_prompt.contains("custom agent"));
    }

    #[test]
    fn checkbox_and_todo_extraction_rules() {
        assert_eq!(
            parse_checkbox("- [x] Done thing"),
            Some((true, "Done thing".into()))
        );
        assert_eq!(
            parse_checkbox("* [ ] Open thing"),
            Some((false, "Open thing".into()))
        );
        assert_eq!(parse_checkbox("- [?] weird"), None);
        assert_eq!(parse_checkbox("not a checkbox"), None);
        assert!(is_todo_marker("## Noch umzusetzen:"));
        assert!(is_todo_marker("**Was bisher fehlt**"));
        assert!(!is_todo_marker("## Architecture"));
        assert_eq!(clean_title("**Bold** `code`   rest"), "Bold code rest");
        assert!(is_list_item("- item"));
        assert!(is_list_item("1. item"));
        assert!(!is_list_item("plain text"));
    }

    #[test]
    fn scan_extracts_checkboxes_todo_sections_and_skips_fences() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("plan.md"),
            "# Plan\n\
             ## Noch umzusetzen:\n\
             - Feature A\n\
             - Feature B\n\
             ## Erledigt\n\
             - [x] alter Kram\n\
             - [ ] neuer Kram\n\
             TODO: manuell nachtragen\n\
             ```rust\n\
             // TODO: nicht sammeln\n\
             ```\n",
        )
        .unwrap();

        let extracted = extract_proposals(&repo, 200);
        let titles: Vec<&str> = extracted.iter().map(|e| e.title.as_str()).collect();
        assert!(titles.contains(&"Feature A"), "{titles:?}");
        assert!(titles.contains(&"Feature B"), "{titles:?}");
        assert!(titles.contains(&"alter Kram"), "{titles:?}");
        assert!(titles.contains(&"neuer Kram"), "{titles:?}");
        assert!(
            titles.iter().any(|t| t.contains("manuell nachtragen")),
            "{titles:?}"
        );
        assert!(
            !titles.iter().any(|t| t.contains("nicht sammeln")),
            "code fences must be skipped: {titles:?}"
        );
        let done_one = extracted.iter().find(|e| e.title == "alter Kram").unwrap();
        assert!(done_one.done, "[x] items arrive flagged done");
        let open_one = extracted.iter().find(|e| e.title == "neuer Kram").unwrap();
        assert!(!open_one.done);
        assert_eq!(done_one.source_file, "plan.md");
        assert!(done_one.source_line >= 1);
    }

    #[test]
    fn scan_skips_node_modules_and_hidden_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("node_modules").join("pkg")).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("node_modules/pkg/README.md"), "- [ ] noise\n").unwrap();
        std::fs::write(repo.join(".git/NOTE.md"), "- [ ] hidden\n").unwrap();
        std::fs::write(repo.join("README.md"), "- [ ] real item\n").unwrap();
        let extracted = extract_proposals(&repo, 200);
        assert_eq!(extracted.len(), 1, "{:?}", extracted);
        assert_eq!(extracted[0].title, "real item");
    }

    #[test]
    fn assignability_and_lease_status_rules() {
        assert!(is_assignable("open"));
        assert!(is_assignable("rejected"));
        assert!(is_assignable("failed"));
        assert!(!is_assignable("assigned"));
        assert!(!is_assignable("pushed"));
        assert!(is_holding("assigned"));
        assert!(is_holding("running"));
        assert!(is_holding("in_review"));
        assert!(!is_holding("approved"));
        assert!(!is_holding("cancelled"));
    }

    #[test]
    fn slugify_and_ids_are_stable() {
        assert_eq!(slugify("E2E Pipeline Check"), "e2e-pipeline-check");
        assert_eq!(agent_id_for("team-x", "planner", None), "agent-team-x-planner");
        assert_eq!(agent_id_for("team-x", "worker", Some(2)), "agent-team-x-worker-2");
    }

    // ---------- Agora integration (gated) ----------

    fn agora_test_ready() -> bool {
        std::env::var("HIVEDOCK_TEST_AGORA")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }

    fn ensure_hub() {
        if AgoraHub::try_global().is_some() {
            return;
        }
        if !agora_test_ready() {
            return;
        }
        let pg_url = std::env::var("HIVEDOCK_TEST_AGORA_PG_URL")
            .unwrap_or_else(|_| "postgres://hivedock:hd_test_pg_pass@127.0.0.1:19081/hivedock".into());
        let cfg = crate::agora::AgoraConfig {
            pg_url,
            pg_pool_size: 4,
            s3_url: "http://127.0.0.1:19084".into(),
            s3_bucket: "hivedock-test".into(),
            s3_access_key: "hivedock".into(),
            s3_secret_key: "hd_test_pg_pass".into(),
            s3_region: "us-east-1".into(),
            redis_url: None,
            http_url: Some("http://127.0.0.1:19080".into()),
        };
        let hub = block_on_agora(crate::agora::AgoraHub::connect(cfg))
            .expect("connect throwaway Agora for orchestrator tests");
        crate::agora::AgoraHub::init_global(hub);
    }

    #[test]
    fn agent_roster_roundtrip_on_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        let uniq = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let agent = upsert_agent(UpsertAgentInput {
            id: Some(format!("agent-rt-{uniq}")),
            name: "Roundtrip Worker".into(),
            role: "worker".into(),
            model: "test-model".into(),
            runner: "opencode".into(),
            skills: vec!["rust-architect".into()],
            system_prompt: "You are a backend specialist.".into(),
            memory_enabled: true,
            permissions: vec!["memory:read".into(), "memory:write".into()],
            ..Default::default()
        })
        .unwrap();
        assert!(agent.id.starts_with("agent-rt-"));
        let fetched = get_agent(&agent.id).unwrap().expect("agent persisted");
        assert_eq!(fetched.model, "test-model");
        assert_eq!(fetched.skills, vec!["rust-architect".to_string()]);
        assert!(list_agents().unwrap().iter().any(|a| a.id == agent.id));
        assert!(delete_agent(&agent.id).unwrap());
        assert!(get_agent(&agent.id).unwrap().is_none());
    }

    #[test]
    fn build_team_and_pipeline_lifecycle_on_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        let uniq = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let team = build_team(BuildTeamInput {
            name: Some(format!("Lifecycle {uniq}")),
            plan: Some("Lifecycle verification team.".into()),
            workers: 1,
            model: "test-model".into(),
            ..Default::default()
        })
        .unwrap();
        // planner + 1 worker + reviewer + pusher
        assert_eq!(team.agent_ids.len(), 4);
        let worker_id = team
            .agent_ids
            .iter()
            .find(|id| id.contains("-worker-"))
            .cloned()
            .expect("worker agent");

        let task = create_task(CreateTaskInput {
            team_id: team.id.clone(),
            title: format!("Lifecycle task {uniq}"),
            description: "Verify the Agora-backed pipeline.".into(),
            acceptance: "All lifecycle steps respond".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(task.status, "open");
        assert!(task.idempotency_key.is_some());

        // Review/push gates hold before assignment.
        assert!(review_task(&task.id, ReviewTaskInput::default())
            .unwrap_err()
            .contains("only in_review"));
        assert!(push_task(&task.id, None)
            .unwrap_err()
            .contains("review gate"));

        // Assignment without a repo_path is refused (team has no repo).
        let err = assign_task(&task.id, &worker_id).unwrap_err();
        assert!(err.contains("no repo_path"), "{err}");

        // One-task-per-agent invariant via a second team-less check: assign the
        // planner to a dummy — no repo either — invariant message must surface
        // before repo check only when the agent already holds a task; here we
        // simply verify the agent/role wiring.
        let planner = team.agent_ids.iter().find(|id| id.contains("-planner")).cloned().unwrap();
        assert!(get_agent(&planner).unwrap().is_some());

        // Cancel off-ramp frees nothing (no holder) but must work.
        let cancelled = cancel_task(&task.id).unwrap();
        assert_eq!(cancelled.status, "cancelled");
        assert!(cancel_task(&task.id).unwrap_err().contains("already"));

        // Team delete refuses live tasks only — cancelled is terminal, so this
        // team (with only a cancelled task) deletes cleanly.
        assert!(delete_team(&team.id).unwrap());
        assert!(get_team(&team.id).unwrap().is_none());
    }

    #[test]
    fn proposals_scan_review_convert_on_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("plan.md"),
            "# Plan\n## Noch umzusetzen:\n- Proposal Alpha\n- Proposal Beta\n",
        )
        .unwrap();
        let repo_str = repo.to_string_lossy().to_string();

        let scanned = scan_repo_for_proposals(ScanRepoInput {
            repo_path: repo_str.clone(),
            max_proposals: None,
        })
        .unwrap();
        assert!(scanned.iter().any(|p| p.title == "Proposal Alpha"));
        // Idempotent re-scan keeps operator state.
        let rescanned = scan_repo_for_proposals(ScanRepoInput {
            repo_path: repo_str.clone(),
            max_proposals: None,
        })
        .unwrap();
        assert_eq!(scanned.len(), rescanned.len());

        let alpha = scanned.iter().find(|p| p.title == "Proposal Alpha").cloned().unwrap();
        let reviewed = review_proposal(&alpha.id, true, "tester").unwrap();
        assert_eq!(reviewed.status, "approved");
        // Reviews are versioned.
        let versions = block_on_agora(async {
            let hub = crate::agora::AgoraHub::try_global().unwrap();
            hub.pg
                .query(
                    "SELECT version FROM hd_proposal_revisions WHERE proposal_id = $1",
                    &[&alpha.id],
                )
                .await
                .unwrap()
        });
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].get::<_, PgInt>(0), PgInt(1));

        // Convert into a team's tasks (needs a repo-backed team).
        let uniq = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let team = build_team(BuildTeamInput {
            name: Some(format!("Convert {uniq}")),
            repo_path: Some(repo_str.clone()),
            workers: 1,
            ..Default::default()
        })
        .unwrap();
        let result = convert_plan(ConvertPlanInput {
            team_id: team.id.clone(),
            proposal_ids: None,
            only_approved: true,
            plan_id: None,
        })
        .unwrap();
        assert_eq!(result.created.len(), 1, "only the approved proposal converts");
        assert_eq!(result.created[0].title, "Proposal Alpha");
        assert!(result.plan_markdown.contains("Proposal Alpha"));
        let after = get_proposal_status(&alpha.id);
        assert_eq!(after, Some("converted".into()));

        // Cleanup.
        for t in &result.created {
            let _ = cancel_task(&t.id);
            let _ = delete_task(&t.id);
        }
        let _ = delete_team(&team.id);
    }

    fn get_proposal_status(id: &str) -> Option<String> {
        list_proposals(None)
            .ok()?
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.status)
    }

    #[test]
    fn legacy_orchestrator_sqlite_migrates_to_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        // Build a legacy-schema orchestrator.sqlite3 (id/data_json pairs) with
        // one agent row, then migrate the directory into Agora.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestrator.sqlite3");
        let suffix = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let legacy = AgentConfig {
            id: format!("agent-legacy-{suffix}"),
            name: "Legacy Worker".into(),
            role: "worker".into(),
            model: "auto".into(),
            runner: "claude".into(),
            skills: vec![],
            system_prompt: "legacy".into(),
            memory_enabled: true,
            permissions: vec![],
            status: "active".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let json = serde_json::to_string(&legacy).unwrap();
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE orch_agents (id TEXT PRIMARY KEY, data_json TEXT NOT NULL, updated_at TEXT NOT NULL);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO orch_agents (id, data_json, updated_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![legacy.id, json, legacy.updated_at],
            )
            .unwrap();
        }
        let report = block_on_agora(async {
            let hub = crate::agora::AgoraHub::try_global().unwrap();
            crate::agora::migrate_sqlite::migrate_sqlite_dir_to_agora(dir.path(), &hub.pg)
                .await
                .unwrap()
        });
        assert!(report.overall_ok, "{:?}", report.tables);
        let row = report
            .tables
            .iter()
            .find(|t| t.table == "hd_orch_agents")
            .expect("agent migration reported");
        assert_eq!(row.source_rows, 1);
        assert_eq!(row.migrated_rows, 1);
        // The migrated row is readable through the new Agora store.
        let fetched = get_agent(&legacy.id).unwrap().expect("migrated agent");
        assert_eq!(fetched.name, "Legacy Worker");
        // Idempotent re-run: the same single source row migrates again (ON
        // CONFLICT DO NOTHING) without duplicating the destination row.
        // destination_rows counts the whole (shared) table, so compare the
        // per-row migrated counter and the still-unique destination instead.
        let report2 = block_on_agora(async {
            let hub = crate::agora::AgoraHub::try_global().unwrap();
            crate::agora::migrate_sqlite::migrate_sqlite_dir_to_agora(dir.path(), &hub.pg)
                .await
                .unwrap()
        });
        let row2 = report2
            .tables
            .iter()
            .find(|t| t.table == "hd_orch_agents")
            .unwrap();
        assert_eq!(row2.migrated_rows, row.migrated_rows);
        let dup_count: i64 = block_on_agora(async {
            let hub = crate::agora::AgoraHub::try_global().unwrap();
            hub.pg
                .query_opt(
                    "SELECT COUNT(*) FROM hd_orch_agents WHERE id = $1",
                    &[&legacy.id],
                )
                .await
                .unwrap()
                .map(|r| r.get::<_, PgInt>(0).0)
                .unwrap_or(0)
        });
        assert_eq!(dup_count, 1, "re-run must not duplicate the migrated row");
    }

    #[test]
    fn durable_events_record_pipeline_transitions() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        // Self-contained: produce our own events first (no ordering reliance
        // on parallel tests), then verify the durable log captured them.
        let uniq = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let agent = upsert_agent(UpsertAgentInput {
            id: Some(format!("agent-evt-{uniq}")),
            name: "Event Witness".into(),
            ..Default::default()
        })
        .unwrap();
        delete_agent(&agent.id).unwrap();
        let events = block_on_agora(async {
            let hub = crate::agora::AgoraHub::try_global().unwrap();
            hub.pg
                .query(
                    "SELECT event_type FROM hd_events WHERE stream = 'orchestrator' ORDER BY seq DESC LIMIT 50",
                    &[],
                )
                .await
                .unwrap()
        });
        let types: Vec<String> = events.iter().map(|r| r.get::<_, String>(0)).collect();
        assert!(
            types.contains(&"agent.upserted".to_string())
                && types.contains(&"agent.deleted".to_string()),
            "orchestrator transitions must land in hd_events: {types:?}"
        );
    }

    #[test]
    fn repo_registration_roundtrip_on_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::process::Command::new("git").arg("init").current_dir(&repo).output().unwrap();
        std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
        std::process::Command::new("git").args(["add", "-A"]).current_dir(&repo).output().unwrap();
        std::process::Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=t@example.com", "commit", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let uniq = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let reg = register_repo(RegisterRepoInput {
            id: Some(format!("repo-reg-{uniq}")),
            name: "Registration Test".into(),
            url: Some("https://example.test/repo.git".into()),
            local_path: repo.to_string_lossy().to_string(),
            branch: None,
        })
        .unwrap();
        assert!(reg.commit_sha.is_some(), "git HEAD captured");
        assert!(reg.branch.is_some());
        // Idempotent re-register keeps the id and refreshes.
        let reg2 = register_repo(RegisterRepoInput {
            id: Some(reg.id.clone()),
            name: "Registration Test".into(),
            url: None,
            local_path: repo.to_string_lossy().to_string(),
            branch: None,
        })
        .unwrap();
        assert_eq!(reg2.id, reg.id);
        assert!(list_repos().unwrap().iter().any(|r| r.id == reg.id));
        assert!(get_repo(&reg.id).unwrap().is_some());
        assert!(delete_repo(&reg.id).unwrap());
        assert!(get_repo(&reg.id).unwrap().is_none());
    }

    #[test]
    fn plan_versioning_and_approval_gate_on_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        // A fresh plan starts as draft at version 0.
        let plan = upsert_plan(UpsertPlanInput {
            id: Some(format!(
                "plan-apg-{}",
                uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
            )),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(plan.status, "draft");
        assert_eq!(plan.current_version, 0);

        // Two immutable versions; current_version tracks the latest.
        let v1 = save_plan_version(&plan.id, json!({"phase": 1}), "tester", "v1").unwrap();
        assert_eq!(v1.version, 1);
        let v2 = save_plan_version(&plan.id, json!({"phase": 2}), "tester", "v2").unwrap();
        assert_eq!(v2.version, 2);
        assert_eq!(list_plan_versions(&plan.id).unwrap().len(), 2);
        assert_eq!(get_plan(&plan.id).unwrap().unwrap().current_version, 2);

        // A task bound to the draft plan must be blocked by the approval gate.
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let team = build_team(BuildTeamInput {
            name: Some(format!(
                "Gate {}",
                uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
            )),
            repo_path: Some(repo.to_string_lossy().to_string()),
            workers: 1,
            ..Default::default()
        })
        .unwrap();
        let worker_id = team
            .agent_ids
            .iter()
            .find(|id| id.contains("-worker-"))
            .cloned()
            .expect("worker agent");
        let task = create_task(CreateTaskInput {
            team_id: team.id.clone(),
            title: "Gated task".into(),
            plan_id: Some(plan.id.clone()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(task.plan_id.as_deref(), Some(plan.id.as_str()));

        let err = assign_task(&task.id, &worker_id).unwrap_err();
        assert!(err.contains("release the plan"), "draft plan must block: {err}");

        // Release the plan → the gate opens (assignment no longer blocked by it).
        assert_eq!(release_plan(&plan.id, "tester", true).unwrap().status, "released");
        if let Err(e) = assign_task(&task.id, &worker_id) {
            assert!(
                !e.contains("release the plan"),
                "gate must be open after release: {e}"
            );
        }

        // Cleanup.
        let _ = cancel_task(&task.id);
        let _ = delete_task(&task.id);
        let _ = delete_team(&team.id);
    }

    #[test]
    fn production_readiness_assessment_on_agora() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let team = build_team(BuildTeamInput {
            name: Some(format!(
                "Ready {}",
                uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
            )),
            repo_path: Some(repo.to_string_lossy().to_string()),
            workers: 1,
            ..Default::default()
        })
        .unwrap();

        // An empty team has no outstanding work → trivially ready.
        let report = production_readiness(&team.id).unwrap();
        assert!(report.ready, "empty team ready: {:?}", report.criteria);

        // A live (open) task blocks readiness.
        let task = create_task(CreateTaskInput {
            team_id: team.id.clone(),
            title: "Pending work".into(),
            ..Default::default()
        })
        .unwrap();
        let report = production_readiness(&team.id).unwrap();
        assert!(!report.ready);
        assert!(!report
            .criteria
            .iter()
            .find(|c| c.name == "all_tasks_terminal")
            .unwrap()
            .met);

        // Cancel → terminal → ready again.
        cancel_task(&task.id).unwrap();
        let report = production_readiness(&team.id).unwrap();
        assert!(report.ready, "all terminal → ready: {:?}", report.criteria);

        // Plan gate: a task bound to a draft plan keeps readiness false even
        // when the task itself is terminal.
        let plan = upsert_plan(UpsertPlanInput {
            id: Some(format!(
                "plan-ready-{}",
                uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
            )),
            ..Default::default()
        })
        .unwrap();
        let task2 = create_task(CreateTaskInput {
            team_id: team.id.clone(),
            title: "Plan-bound work".into(),
            plan_id: Some(plan.id.clone()),
            ..Default::default()
        })
        .unwrap();
        cancel_task(&task2.id).unwrap();
        let report = production_readiness(&team.id).unwrap();
        assert!(!report.ready, "draft plan must block readiness");
        assert!(!report
            .criteria
            .iter()
            .find(|c| c.name == "plans_released")
            .unwrap()
            .met);

        // Release the plan → ready.
        release_plan(&plan.id, "tester", true).unwrap();
        let report = production_readiness(&team.id).unwrap();
        assert!(
            report.ready,
            "released plan + terminal tasks → ready: {:?}",
            report.criteria
        );
        assert!(report.report_markdown.contains("Production-Readiness"));
        assert!(report.report_markdown.contains("Criteria"));

        let _ = delete_task(&task.id);
        let _ = delete_task(&task2.id);
        let _ = delete_team(&team.id);
    }

    #[test]
    fn generate_plan_builds_versioned_draft_from_approved_proposals() {
        ensure_hub();
        if AgoraHub::try_global().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("plan.md"),
            "# Plan\n## Noch umzusetzen:\n- Generate Alpha\n- Generate Beta\n",
        )
        .unwrap();
        let repo_str = repo.to_string_lossy().to_string();

        // Scan → proposals; approve only the first.
        let scanned = scan_repo_for_proposals(ScanRepoInput {
            repo_path: repo_str.clone(),
            max_proposals: None,
        })
        .unwrap();
        assert!(!scanned.is_empty());
        let alpha = scanned
            .iter()
            .find(|p| p.title == "Generate Alpha")
            .cloned()
            .expect("alpha proposal");
        review_proposal(&alpha.id, true, "tester").unwrap();

        let team = build_team(BuildTeamInput {
            name: Some(format!(
                "Gen {}",
                uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
            )),
            repo_path: Some(repo_str.clone()),
            workers: 1,
            ..Default::default()
        })
        .unwrap();

        // One-step plan generation from the approved proposal.
        let gen = generate_plan(GeneratePlanInput {
            team_id: team.id.clone(),
            proposal_ids: None,
            only_approved: true,
            plan_id: None,
        })
        .unwrap();
        assert_eq!(gen.plan.status, "draft");
        assert_eq!(gen.plan.current_version, 1);
        assert_eq!(gen.version.version, 1);
        // Only the approved proposal became a task, bound to the plan.
        assert_eq!(gen.tasks.len(), 1);
        assert_eq!(gen.tasks[0].title, "Generate Alpha");
        assert_eq!(gen.tasks[0].plan_id.as_deref(), Some(gen.plan.id.as_str()));
        // The structured plan document carries the standard sections.
        assert!(gen.plan.plan_json.get("phases").is_some());
        assert!(gen.plan.plan_json.get("readiness_criteria").is_some());
        assert!(gen.plan_markdown.contains("Generate Alpha"));
        // The version is stored in Agora.
        assert_eq!(list_plan_versions(&gen.plan.id).unwrap().len(), 1);

        // Cleanup.
        for t in &gen.tasks {
            let _ = cancel_task(&t.id);
            let _ = delete_task(&t.id);
        }
        let _ = delete_team(&team.id);
    }
}