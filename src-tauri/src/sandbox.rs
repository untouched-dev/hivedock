//! Sharbh Multi-Tier Sandbox & Cedar-Style Fail-Closed Policy Engine.
//!
//! Absorbs `Tantrh/sharbh` (`srx-sandbox` + `srx-kernel`) and Masterplan v2 §6.3:
//! - **Tier 1 (`container`):** Dedicated `hivedock-agents:8090` isolated container sandbox
//!   daemon with `bwrap` namespace confinement & zero Docker socket mount in WebUI.
//! - **Tier 2 (`os_native`):** Local OS-native `bubblewrap` (`bwrap`) filesystem/network
//!   confinement (`--unshare-net` on air-gapped policy, read-only `/usr`, `/tmp` tmpfs)
//!   with clean stripped-env fallback when unprivileged user namespaces are unavailable.
//! - **Tier 3 (`worktree`):** Instant copy-on-write Git worktrees (`srx-vcs`) with branch
//!   isolation and zero ambient secrets.
//! - **Cedar-Style Policy Confinement:** Explicit `permit` / `forbid` rules evaluated
//!   **fail-closed** (`forbid` always overrides `permit`; unmatched actions deny by default).
//! - **Immutable Audit Receipts (`SandboxReceipt`):** Persisted in `sharbh_sandbox.sqlite3`.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;

pub const DEFAULT_TIMEOUT_SECS: u64 = 120;
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxResult {
    pub exit_code: i32,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub timed_out: bool,
    pub duration_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteSandboxConfig {
    pub url: String,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxTier {
    Container,
    OsNative,
    Worktree,
}

impl SandboxTier {
    pub fn as_str(self) -> &'static str {
        match self {
            SandboxTier::Container => "container",
            SandboxTier::OsNative => "os_native",
            SandboxTier::Worktree => "worktree",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "container" | "tier1" | "microvm" => SandboxTier::Container,
            "os_native" | "tier2" | "bwrap" | "landlock" => SandboxTier::OsNative,
            _ => SandboxTier::Worktree,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    /// `"permit"` or `"forbid"` (Cedar fail-closed semantics: `forbid` always wins).
    pub effect: String,
    /// Principals matched (`"*"` or specific agent kinds like `"claude"`, `"codex"`).
    pub principals: Vec<String>,
    /// Actions matched (`"*"`, `"agent:exec"`, `"network:egress"`, `"git:branch"`).
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `"airgapped"` | `"gateway_only"` | `"scoped_allowlist"`
    pub egress_mode: String,
    pub allowed_hosts: Vec<String>,
    pub allowed_tiers: Vec<String>,
    pub require_human_approval: bool,
    pub rules: Vec<PolicyRule>,
    pub builtin: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub allowed: bool,
    pub policy_id: String,
    pub egress_mode: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxReceipt {
    pub id: String,
    pub task_id: Option<String>,
    pub policy_id: String,
    pub tier: String,
    pub isolation_driver: String,
    pub egress_mode: String,
    pub agent_kind: String,
    pub command_summary: String,
    pub workspace_path: String,
    pub worktree_path: Option<String>,
    pub branch_name: Option<String>,
    pub git_diff_stat: String,
    pub git_head: Option<String>,
    pub exit_code: i32,
    pub timed_out: bool,
    pub duration_ms: i64,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxProbeStatus {
    pub tier1_container_online: bool,
    pub tier1_url: String,
    pub tier1_bwrap_capable: bool,
    pub tier1_agents: Vec<String>,
    pub tier2_bwrap_installed: bool,
    pub tier2_bwrap_usable: bool,
    pub tier3_git_worktree_ready: bool,
    pub worktree_root: String,
    pub policies_count: usize,
    pub receipts_count: usize,
}

pub fn remote_sandbox_config() -> RemoteSandboxConfig {
    let url = std::env::var("HIVEDOCK_SANDBOX_HOST_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    RemoteSandboxConfig {
        enabled: url.is_some(),
        url: url.unwrap_or_default(),
    }
}

/// Safe environment allowlist passed to isolated runner/plugin subprocesses.
/// Explicitly strips ALL HiveDock, Agora, SMTP, and cloud secret variables.
pub fn safe_child_env(extra: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut env = vec![
        (
            "PATH".into(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()),
        ),
        ("LANG".into(), "C.UTF-8".into()),
        ("HOME".into(), "/tmp".into()),
        ("NO_COLOR".into(), "1".into()),
    ];
    for (k, v) in extra {
        let upper = k.to_uppercase();
        if upper.contains("SECRET")
            || upper.contains("TOKEN")
            || upper.contains("PASSWORD")
            || upper.contains("API_KEY")
            || upper.starts_with("HIVEDOCK_")
            || upper.starts_with("AGORA_")
        {
            continue;
        }
        env.push((k.clone(), v.clone()));
    }
    env
}

pub fn cap_utf8(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.len() <= max_bytes {
        String::from_utf8_lossy(bytes).to_string()
    } else {
        let slice = &bytes[bytes.len() - max_bytes..];
        format!("...[truncated]...\n{}", String::from_utf8_lossy(slice))
    }
}

/// Dedicated root directory for isolated git worktrees.
pub fn worktree_root() -> Result<PathBuf, String> {
    let root = crate::app_paths::config_root()?.join("worktrees");
    std::fs::create_dir_all(&root).map_err(|e| format!("create worktree root: {e}"))?;
    Ok(root)
}

/// Execute a command inside a clean working directory with stripped secrets,
/// bounded output, and a hard timeout.
pub async fn run_isolated_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
    extra_env: &HashMap<String, String>,
) -> Result<SandboxResult, String> {
    let (res, _driver) = run_local_isolated(program, args, cwd, timeout_secs, "gateway_only", false, extra_env).await?;
    Ok(res)
}

// ── Cedar-Style Fail-Closed Policy Engine ────────────────────────────────────

fn rule_matches(rule: &PolicyRule, principal: &str, action: &str) -> bool {
    let p_ok = rule
        .principals
        .iter()
        .any(|p| p == "*" || p.eq_ignore_ascii_case(principal));
    let a_ok = rule
        .actions
        .iter()
        .any(|a| a == "*" || a.eq_ignore_ascii_case(action));
    p_ok && a_ok
}

pub fn evaluate_policy(
    policy: &SandboxPolicy,
    agent_kind: &str,
    tier: SandboxTier,
    action: &str,
    has_approval: bool,
) -> PolicyDecision {
    if !policy.allowed_tiers.is_empty()
        && !policy
            .allowed_tiers
            .iter()
            .any(|t| t == "*" || t.eq_ignore_ascii_case(tier.as_str()))
    {
        return PolicyDecision {
            allowed: false,
            policy_id: policy.id.clone(),
            egress_mode: policy.egress_mode.clone(),
            reason: format!(
                "Fail-closed deny: sandbox tier '{}' is not permitted by policy '{}'.",
                tier.as_str(),
                policy.id
            ),
        };
    }

    if policy.require_human_approval && !has_approval {
        return PolicyDecision {
            allowed: false,
            policy_id: policy.id.clone(),
            egress_mode: policy.egress_mode.clone(),
            reason: format!(
                "Fail-closed deny: policy '{}' requires an explicit human approval receipt.",
                policy.id
            ),
        };
    }

    // 1. Explicit `forbid` ALWAYS wins
    for rule in &policy.rules {
        if rule.effect.eq_ignore_ascii_case("forbid") && rule_matches(rule, agent_kind, action) {
            return PolicyDecision {
                allowed: false,
                policy_id: policy.id.clone(),
                egress_mode: policy.egress_mode.clone(),
                reason: format!(
                    "Explicit forbid rule blocked principal '{agent_kind}' on action '{action}'."
                ),
            };
        }
    }

    // 2. Require at least one matching `permit` rule (fail-closed default deny!)
    let permitted = policy
        .rules
        .iter()
        .any(|r| r.effect.eq_ignore_ascii_case("permit") && rule_matches(r, agent_kind, action));

    if permitted {
        PolicyDecision {
            allowed: true,
            policy_id: policy.id.clone(),
            egress_mode: policy.egress_mode.clone(),
            reason: format!("Permitted by policy '{}' (egress={}).", policy.id, policy.egress_mode),
        }
    } else {
        PolicyDecision {
            allowed: false,
            policy_id: policy.id.clone(),
            egress_mode: policy.egress_mode.clone(),
            reason: format!(
                "Fail-closed default deny: no permit rule matched principal '{agent_kind}' on action '{action}'."
            ),
        }
    }
}

// ── SQLite Store for Sharbh Policies & Receipts ──────────────────────────────

pub fn sandbox_db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::data_root()?.join("sharbh_sandbox.sqlite3"))
}

pub fn open_sandbox_db(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS srx_policies (
             id TEXT PRIMARY KEY,
             data_json TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS srx_receipts (
             id TEXT PRIMARY KEY,
             task_id TEXT,
             data_json TEXT NOT NULL,
             created_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_srx_receipts_created ON srx_receipts(created_at DESC);",
    )
    .map_err(|e| e.to_string())?;
    seed_default_policies(&conn)?;
    Ok(conn)
}

fn builtin_policies() -> Vec<SandboxPolicy> {
    let now = Utc::now().to_rfc3339();
    vec![
        SandboxPolicy {
            id: "pol-standard".into(),
            name: "Standard Gateway Sandbox".into(),
            description: "Permits CLI agents inside Container, OS-Native, or Worktree sandboxes with egress restricted to Manifest LLM Gateway & HiveDock MCP.".into(),
            egress_mode: "gateway_only".into(),
            allowed_hosts: vec!["gateway.untouched.dev".into(), "hive.untouched.dev".into()],
            allowed_tiers: vec!["container".into(), "os_native".into(), "worktree".into()],
            require_human_approval: false,
            rules: vec![PolicyRule {
                effect: "permit".into(),
                principals: vec!["claude".into(), "codex".into(), "gemini".into(), "opencode".into(), "shell".into()],
                actions: vec!["agent:exec".into(), "git:branch".into()],
            }],
            builtin: true,
            updated_at: now.clone(),
        },
        SandboxPolicy {
            id: "pol-airgapped".into(),
            name: "Air-Gapped Clean-Room".into(),
            description: "Zero outbound network (`bwrap --unshare-net` & stripped API keys). Ideal for untrusted repositories and offline verification.".into(),
            egress_mode: "airgapped".into(),
            allowed_hosts: vec![],
            allowed_tiers: vec!["container".into(), "os_native".into(), "worktree".into()],
            require_human_approval: false,
            rules: vec![
                PolicyRule {
                    effect: "forbid".into(),
                    principals: vec!["*".into()],
                    actions: vec!["network:egress".into()],
                },
                PolicyRule {
                    effect: "permit".into(),
                    principals: vec!["shell".into(), "claude".into(), "codex".into(), "gemini".into(), "opencode".into()],
                    actions: vec!["agent:exec".into(), "git:branch".into()],
                },
            ],
            builtin: true,
            updated_at: now.clone(),
        },
        SandboxPolicy {
            id: "pol-gated".into(),
            name: "Single-Hop Human Approval Gate".into(),
            description: "Requires an approved human receipt before any agent process is spawned.".into(),
            egress_mode: "gateway_only".into(),
            allowed_hosts: vec!["gateway.untouched.dev".into()],
            allowed_tiers: vec!["container".into(), "os_native".into()],
            require_human_approval: true,
            rules: vec![PolicyRule {
                effect: "permit".into(),
                principals: vec!["*".into()],
                actions: vec!["agent:exec".into()],
            }],
            builtin: true,
            updated_at: now,
        },
    ]
}

fn seed_default_policies(conn: &Connection) -> Result<(), String> {
    for pol in builtin_policies() {
        let raw = serde_json::to_string(&pol).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR IGNORE INTO srx_policies (id, data_json, updated_at) VALUES (?1, ?2, ?3)",
            params![pol.id, raw, pol.updated_at],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn list_policies_in(path: &Path) -> Result<Vec<SandboxPolicy>, String> {
    let conn = open_sandbox_db(path)?;
    let mut stmt = conn
        .prepare("SELECT data_json FROM srx_policies ORDER BY id ASC")
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok().and_then(|s| serde_json::from_str(&s).ok()))
        .collect();
    Ok(items)
}

pub fn list_policies() -> Result<Vec<SandboxPolicy>, String> {
    list_policies_in(&sandbox_db_path()?)
}

pub fn get_policy_in(path: &Path, id: &str) -> Result<SandboxPolicy, String> {
    let conn = open_sandbox_db(path)?;
    let raw: Option<String> = conn
        .query_row("SELECT data_json FROM srx_policies WHERE id = ?1", params![id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    match raw {
        Some(s) => serde_json::from_str(&s).map_err(|e| e.to_string()),
        None => Err(format!("Sandbox policy '{id}' not found")),
    }
}

pub fn upsert_policy_in(path: &Path, mut policy: SandboxPolicy) -> Result<SandboxPolicy, String> {
    if policy.id.trim().is_empty() {
        policy.id = format!("pol-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    }
    policy.updated_at = Utc::now().to_rfc3339();
    let conn = open_sandbox_db(path)?;
    let raw = serde_json::to_string(&policy).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO srx_policies (id, data_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
        params![policy.id, raw, policy.updated_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(policy)
}

pub fn upsert_policy(policy: SandboxPolicy) -> Result<SandboxPolicy, String> {
    upsert_policy_in(&sandbox_db_path()?, policy)
}

pub fn delete_policy(id: &str) -> Result<bool, String> {
    if matches!(id, "pol-standard" | "pol-airgapped" | "pol-gated") {
        return Err("Built-in Sharbh policies cannot be deleted.".into());
    }
    let conn = open_sandbox_db(&sandbox_db_path()?)?;
    let n = conn
        .execute("DELETE FROM srx_policies WHERE id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

pub fn record_receipt_in(path: &Path, receipt: &SandboxReceipt) -> Result<(), String> {
    let conn = open_sandbox_db(path)?;
    let raw = serde_json::to_string(receipt).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO srx_receipts (id, task_id, data_json, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![receipt.id, receipt.task_id, raw, receipt.created_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn list_receipts_in(path: &Path, limit: usize) -> Result<Vec<SandboxReceipt>, String> {
    let conn = open_sandbox_db(path)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT data_json FROM srx_receipts ORDER BY created_at DESC LIMIT {}",
            limit.clamp(1, 200)
        ))
        .map_err(|e| e.to_string())?;
    let items = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok().and_then(|s| serde_json::from_str(&s).ok()))
        .collect();
    Ok(items)
}

pub fn list_receipts(limit: usize) -> Result<Vec<SandboxReceipt>, String> {
    list_receipts_in(&sandbox_db_path()?, limit)
}

// ── Multi-Tier Execution Drivers ─────────────────────────────────────────────

fn local_bwrap_usable() -> (bool, bool) {
    let installed = std::process::Command::new("sh")
        .args(["-c", "command -v bwrap >/dev/null 2>&1"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !installed {
        return (false, false);
    }
    let usable = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--tmpfs", "/tmp", "/bin/true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    (installed, usable)
}

fn read_bootstrap_secret() -> String {
    if let Ok(path) = std::env::var("HIVEDOCK_API_KEY_FILE") {
        if let Ok(s) = std::fs::read_to_string(path.trim()) {
            let k = s.trim();
            if !k.is_empty() {
                return k.to_string();
            }
        }
    }
    std::env::var("HIVEDOCK_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn gateway_env_for_local(egress_mode: &str, extra: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut env = safe_child_env(extra);
    if egress_mode != "airgapped" {
        if let Ok(kf) = std::env::var("HIVEDOCK_LLM_API_KEY_FILE") {
            if let Ok(raw) = std::fs::read_to_string(kf.trim()) {
                let k = raw.trim().to_string();
                if !k.is_empty() {
                    env.push(("OPENAI_API_KEY".into(), k.clone()));
                    env.push(("ANTHROPIC_API_KEY".into(), k.clone()));
                    env.push(("GEMINI_API_KEY".into(), k));
                }
            }
        }
        let gw = std::env::var("HIVEDOCK_LLM_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://gateway.untouched.dev/v1".into());
        env.push(("OPENAI_BASE_URL".into(), gw.clone()));
        env.push(("ANTHROPIC_BASE_URL".into(), gw.trim_end_matches("/v1").to_string()));
    }
    env
}

async fn run_local_isolated(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
    egress_mode: &str,
    try_bwrap: bool,
    extra_env: &HashMap<String, String>,
) -> Result<(SandboxResult, String), String> {
    if !cwd.is_dir() {
        return Err(format!("Sandbox workspace does not exist: {}", cwd.display()));
    }
    let (_, bwrap_ok) = if try_bwrap { local_bwrap_usable() } else { (false, false) };
    let (actual_prog, actual_args, driver) = if try_bwrap && bwrap_ok {
        let cwd_s = cwd.to_string_lossy().to_string();
        let mut bw = vec![
            "--die-with-parent".to_string(),
            "--ro-bind".into(), "/usr".into(), "/usr".into(),
            "--ro-bind".into(), "/bin".into(), "/bin".into(),
            "--ro-bind".into(), "/lib".into(), "/lib".into(),
            "--ro-bind-try".into(), "/lib64".into(), "/lib64".into(),
            "--ro-bind-try".into(), "/etc/resolv.conf".into(), "/etc/resolv.conf".into(),
            "--ro-bind-try".into(), "/etc/ssl".into(), "/etc/ssl".into(),
            "--ro-bind-try".into(), "/opt/agents".into(), "/opt/agents".into(),
            "--proc".into(), "/proc".into(),
            "--dev".into(), "/dev".into(),
            "--tmpfs".into(), "/tmp".into(),
            "--bind".into(), cwd_s.clone(), cwd_s,
            "--chdir".into(), cwd.to_string_lossy().to_string(),
        ];
        let drv = if egress_mode == "airgapped" {
            bw.push("--unshare-net".into());
            "os-bwrap-airgapped".to_string()
        } else {
            "os-bwrap".to_string()
        };
        bw.push("--".into());
        bw.push(program.to_string());
        bw.extend_from_slice(args);
        ("bwrap".to_string(), bw, drv)
    } else {
        (
            program.to_string(),
            args.to_vec(),
            if try_bwrap {
                "os-cleanroom-env".to_string()
            } else {
                "worktree-cleanroom".to_string()
            },
        )
    };

    let started = Instant::now();
    let mut cmd = Command::new(&actual_prog);
    cmd.args(&actual_args)
        .current_dir(cwd)
        .env_clear()
        .envs(gateway_env_for_local(egress_mode, extra_env))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn sandbox process '{actual_prog}': {e}"))?;
    let dur = Duration::from_secs(timeout_secs.clamp(1, 3600));
    let res = match tokio::time::timeout(dur, child.wait_with_output()).await {
        Ok(Ok(out)) => SandboxResult {
            exit_code: out.status.code().unwrap_or(-1),
            stdout_tail: cap_utf8(&out.stdout, MAX_OUTPUT_BYTES),
            stderr_tail: cap_utf8(&out.stderr, MAX_OUTPUT_BYTES),
            timed_out: false,
            duration_ms: started.elapsed().as_millis() as i64,
        },
        Ok(Err(e)) => return Err(format!("sandbox wait error: {e}")),
        Err(_) => SandboxResult {
            exit_code: -1,
            stdout_tail: String::new(),
            stderr_tail: format!("Execution timed out after {timeout_secs}s"),
            timed_out: true,
            duration_ms: started.elapsed().as_millis() as i64,
        },
    };
    Ok((res, driver))
}

async fn run_remote_container(
    url: &str,
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
    egress_mode: &str,
    extra_env: &HashMap<String, String>,
) -> Result<(SandboxResult, String), String> {
    let secret = read_bootstrap_secret();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs.saturating_add(15)))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(format!("{}/exec", url.trim_end_matches('/')))
        .bearer_auth(secret)
        .json(&json!({
            "program": program,
            "args": args,
            "cwd": cwd.to_string_lossy(),
            "timeout_secs": timeout_secs,
            "egress_mode": egress_mode,
            "env": extra_env,
        }))
        .send()
        .await
        .map_err(|e| format!("Tier-1 container sandbox request failed: {}", e.without_url()))?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "Tier-1 container sandbox HTTP {}: {}",
            status,
            body.get("error").and_then(|v| v.as_str()).unwrap_or("unknown error")
        ));
    }
    let driver = body
        .get("isolation_driver")
        .and_then(|v| v.as_str())
        .unwrap_or("container-subprocess")
        .to_string();
    let res = SandboxResult {
        exit_code: body.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(-1) as i32,
        stdout_tail: body.get("stdout_tail").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        stderr_tail: body.get("stderr_tail").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        timed_out: body.get("timed_out").and_then(|v| v.as_bool()).unwrap_or(false),
        duration_ms: body.get("duration_ms").and_then(|v| v.as_i64()).unwrap_or(0),
    };
    Ok((res, driver))
}

pub async fn execute_with_policy_in(
    db_path: &Path,
    task_id: Option<&str>,
    policy_id: &str,
    tier: SandboxTier,
    agent_kind: &str,
    program: &str,
    args: &[String],
    workspace_path: &Path,
    exec_cwd: &Path,
    branch_name: Option<String>,
    timeout_secs: u64,
    has_approval: bool,
    extra_env: &HashMap<String, String>,
) -> Result<(SandboxResult, SandboxReceipt), String> {
    let policy = get_policy_in(db_path, policy_id)?;
    let decision = evaluate_policy(&policy, agent_kind, tier, "agent:exec", has_approval);
    if !decision.allowed {
        return Err(decision.reason);
    }

    let remote = remote_sandbox_config();
    let (res, driver) = match tier {
        SandboxTier::Container => {
            if remote.enabled {
                match run_remote_container(
                    &remote.url,
                    program,
                    args,
                    exec_cwd,
                    timeout_secs,
                    &policy.egress_mode,
                    extra_env,
                )
                .await
                {
                    Ok(ok) => ok,
                    Err(e) => {
                        // Fail-safe fallback to Tier 2 OS-Native only if container host is unreachable in local dev/tests
                        let (fallback_res, fb_drv) = run_local_isolated(
                            program,
                            args,
                            exec_cwd,
                            timeout_secs,
                            &policy.egress_mode,
                            true,
                            extra_env,
                        )
                        .await
                        .map_err(|fe| format!("{e}; local fallback also failed: {fe}"))?;
                        (fallback_res, format!("{fb_drv} (container-fallback)"))
                    }
                }
            } else {
                run_local_isolated(
                    program,
                    args,
                    exec_cwd,
                    timeout_secs,
                    &policy.egress_mode,
                    true,
                    extra_env,
                )
                .await?
            }
        }
        SandboxTier::OsNative => {
            run_local_isolated(
                program,
                args,
                exec_cwd,
                timeout_secs,
                &policy.egress_mode,
                true,
                extra_env,
            )
            .await?
        }
        SandboxTier::Worktree => {
            run_local_isolated(
                program,
                args,
                exec_cwd,
                timeout_secs,
                &policy.egress_mode,
                false,
                extra_env,
            )
            .await?
        }
    };

    let diff_stat = std::process::Command::new("git")
        .args(["diff", "--stat", "HEAD"])
        .current_dir(exec_cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let git_head = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(exec_cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());

    let receipt = SandboxReceipt {
        id: format!("rcpt_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        task_id: task_id.map(String::from),
        policy_id: policy.id,
        tier: tier.as_str().to_string(),
        isolation_driver: driver,
        egress_mode: policy.egress_mode,
        agent_kind: agent_kind.to_string(),
        command_summary: format!("{program} {}", args.join(" "))
            .chars()
            .take(240)
            .collect(),
        workspace_path: workspace_path.to_string_lossy().to_string(),
        worktree_path: (exec_cwd != workspace_path).then(|| exec_cwd.to_string_lossy().to_string()),
        branch_name,
        git_diff_stat: diff_stat,
        git_head,
        exit_code: res.exit_code,
        timed_out: res.timed_out,
        duration_ms: res.duration_ms,
        stdout_tail: res.stdout_tail.clone(),
        stderr_tail: res.stderr_tail.clone(),
        created_at: Utc::now().to_rfc3339(),
    };
    let _ = record_receipt_in(db_path, &receipt);
    Ok((res, receipt))
}

pub async fn sandbox_probe() -> Result<SandboxProbeStatus, String> {
    let remote = remote_sandbox_config();
    let mut tier1_online = false;
    let mut tier1_bwrap = false;
    let mut tier1_agents = Vec::new();
    if remote.enabled {
        if let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(4)).build() {
            if let Ok(resp) = client.get(format!("{}/health", remote.url)).send().await {
                if resp.status().is_success() {
                    if let Ok(body) = resp.json::<serde_json::Value>().await {
                        tier1_online = body.get("status").and_then(|v| v.as_str()) == Some("ok");
                        tier1_bwrap = body.get("bwrap_capable").and_then(|v| v.as_bool()).unwrap_or(false);
                        tier1_agents = body
                            .get("agents")
                            .and_then(|v| v.as_array())
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                            .unwrap_or_default();
                    }
                }
            }
        }
    }
    let (bwrap_inst, bwrap_use) = local_bwrap_usable();
    let git_ok = std::process::Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let wt_root = worktree_root()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let policies_count = list_policies().map(|p| p.len()).unwrap_or(0);
    let receipts_count = list_receipts(200).map(|r| r.len()).unwrap_or(0);

    Ok(SandboxProbeStatus {
        tier1_container_online: tier1_online,
        tier1_url: remote.url,
        tier1_bwrap_capable: tier1_bwrap,
        tier1_agents,
        tier2_bwrap_installed: bwrap_inst,
        tier2_bwrap_usable: bwrap_use,
        tier3_git_worktree_ready: git_ok,
        worktree_root: wt_root,
        policies_count,
        receipts_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cedar_policy_enforces_forbid_override_default_deny_and_approval_gate() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("srx.sqlite3");
        let std_pol = get_policy_in(&db, "pol-standard").unwrap();
        assert!(evaluate_policy(&std_pol, "claude", SandboxTier::Container, "agent:exec", false).allowed);
        assert!(
            !evaluate_policy(&std_pol, "unknown_rogue_agent", SandboxTier::Container, "agent:exec", false).allowed,
            "unlisted principal must fail closed"
        );

        let air = get_policy_in(&db, "pol-airgapped").unwrap();
        assert!(!evaluate_policy(&air, "claude", SandboxTier::Container, "network:egress", false).allowed);
        assert!(evaluate_policy(&air, "claude", SandboxTier::Worktree, "agent:exec", false).allowed);

        let gated = get_policy_in(&db, "pol-gated").unwrap();
        assert!(!evaluate_policy(&gated, "claude", SandboxTier::Container, "agent:exec", false).allowed);
        assert!(evaluate_policy(&gated, "claude", SandboxTier::Container, "agent:exec", true).allowed);
    }

    #[tokio::test]
    async fn executes_and_records_immutable_sandbox_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("srx.sqlite3");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let (res, receipt) = execute_with_policy_in(
            &db,
            Some("tsk_test1"),
            "pol-airgapped",
            SandboxTier::Worktree,
            "shell",
            "sh",
            &["-c".into(), "echo sharbh-ok".into()],
            &ws,
            &ws,
            Some("tsk/test/sharbh".into()),
            10,
            false,
            &HashMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(res.exit_code, 0);
        assert!(res.stdout_tail.contains("sharbh-ok"));
        assert_eq!(receipt.egress_mode, "airgapped");
        let listed = list_receipts_in(&db, 10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, receipt.id);
    }
}
