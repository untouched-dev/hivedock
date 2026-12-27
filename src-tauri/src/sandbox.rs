//! Isolated Execution & Sandbox Contract (Masterplan v2 §6.3).
//!
//! Guarantees:
//! - Child processes NEVER inherit `HIVEDOCK_API_KEY`, Agora credentials, or
//!   other host secrets (`env_clear()` + explicit minimal allowlist).
//! - Hard execution timeout and stdout/stderr byte cap.
//! - Optional remote sandbox host (`HIVEDOCK_SANDBOX_HOST_URL`) so the WebUI
//!   container NEVER needs a Docker socket mount.

use serde::{Deserialize, Serialize};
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

pub fn remote_sandbox_config() -> RemoteSandboxConfig {
    let url = std::env::var("HIVEDOCK_SANDBOX_HOST_URL")
        .ok()
        .map(|s| s.trim().to_string())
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

/// Execute a command inside a clean working directory with stripped secrets,
/// bounded output, and a hard timeout.
pub async fn run_isolated_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
    extra_env: &HashMap<String, String>,
) -> Result<SandboxResult, String> {
    if !cwd.is_dir() {
        return Err(format!("Sandbox workspace does not exist: {}", cwd.display()));
    }
    let started = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(safe_child_env(extra_env))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn sandbox process '{program}': {e}"))?;

    let dur = Duration::from_secs(timeout_secs.clamp(1, 3600));
    match tokio::time::timeout(dur, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok(SandboxResult {
            exit_code: out.status.code().unwrap_or(-1),
            stdout_tail: cap_utf8(&out.stdout, MAX_OUTPUT_BYTES),
            stderr_tail: cap_utf8(&out.stderr, MAX_OUTPUT_BYTES),
            timed_out: false,
            duration_ms: started.elapsed().as_millis() as i64,
        }),
        Ok(Err(e)) => Err(format!("sandbox wait error: {e}")),
        Err(_) => Ok(SandboxResult {
            exit_code: -1,
            stdout_tail: String::new(),
            stderr_tail: format!("Execution timed out after {timeout_secs}s"),
            timed_out: true,
            duration_ms: started.elapsed().as_millis() as i64,
        }),
    }
}

/// Dedicated root directory for isolated git worktrees.
pub fn worktree_root() -> Result<PathBuf, String> {
    let root = crate::app_paths::config_root()?.join("worktrees");
    std::fs::create_dir_all(&root).map_err(|e| format!("create worktree root: {e}"))?;
    Ok(root)
}
