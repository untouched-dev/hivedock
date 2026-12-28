//! Native Rust port of `@itsaplan/runner` presets & HMAC webhook/push verification.
//!
//! Supports all 8 coding agent CLI presets (`claude`, `codex`, `opencode`,
//! `antigravity`, `copilot`, `pi`, `omp`, `mastracode`) with unattended flags,
//! session-resume arguments, and constant-time HMAC-SHA256 signature validation.

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunnerPreset {
    pub id: String,
    pub label: String,
    pub binary: String,
    pub base_args: Vec<String>,
    pub resume_flag: Option<String>,
    pub mcp_config_hint: String,
    pub installed: bool,
    pub binary_path: Option<String>,
}

fn resolve_binary_in_path(binary: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = std::fs::metadata(&candidate) {
                    if meta.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
            }
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn make_preset(
    id: &str,
    label: &str,
    binary: &str,
    base_args: &[&str],
    resume_flag: Option<&str>,
    mcp_config_hint: &str,
) -> RunnerPreset {
    let binary_path = resolve_binary_in_path(binary);
    RunnerPreset {
        id: id.into(),
        label: label.into(),
        binary: binary.into(),
        base_args: base_args.iter().map(|s| (*s).into()).collect(),
        resume_flag: resume_flag.map(String::from),
        mcp_config_hint: mcp_config_hint.into(),
        installed: binary_path.is_some(),
        binary_path,
    }
}

pub fn runner_presets() -> Vec<RunnerPreset> {
    let mut presets = vec![
        make_preset("claude", "Claude Code", "claude", &["-p", "--dangerously-skip-permissions", "--output-format", "stream-json"], Some("--resume"), ".mcp.json"),
        make_preset("codex", "Codex CLI", "codex", &["exec", "--json"], Some("resume"), "~/.codex/config.toml"),
        make_preset("gemini", "Gemini CLI", "gemini", &["-p"], Some("--resume"), "~/.gemini/settings.json"),
        make_preset("opencode", "OpenCode", "opencode", &["run", "--format", "json"], Some("--session"), "opencode.json"),
        make_preset("antigravity", "Antigravity CLI", "agy", &["-p"], Some("--resume"), "~/.gemini/antigravity-cli/mcp.json"),
        make_preset("copilot", "GitHub Copilot CLI", "copilot", &["-p", "--allow-all-tools"], None, "~/.copilot/mcp-config.json"),
        make_preset("pi", "Pi", "pi", &["--print"], Some("--session"), ".mcp.json"),
        make_preset("omp", "Oh My Pi", "omp", &["-p"], Some("--resume"), ".mcp.json"),
        make_preset("mastracode", "Mastra Code", "mastracode", &["run"], Some("--session"), ".mcp.json"),
    ];
    // Merge persistent custom/external runners from the orchestrator registry so
    // user-added runners are consumable everywhere (hub tool, WebUI, task engine).
    presets.extend(crate::orchestrator::custom_runner_presets());
    presets
}

pub fn find_preset(preset_id: &str) -> Option<RunnerPreset> {
    runner_presets().into_iter().find(|p| p.id == preset_id)
}

/// True for the nine built-in CLI presets (as opposed to user-registered
/// custom runners). Built-ins understand a `--model` flag natively.
pub fn is_builtin_preset(preset_id: &str) -> bool {
    matches!(
        preset_id,
        "claude"
            | "codex"
            | "gemini"
            | "opencode"
            | "antigravity"
            | "copilot"
            | "pi"
            | "omp"
            | "mastracode"
    )
}

/// Build the exact command argv for a preset, optional session resume ID, and user overrides.
pub fn build_preset_argv(preset_id: &str, session_id: Option<&str>, extra_args: &[String]) -> Result<(String, Vec<String>), String> {
    let preset = runner_presets()
        .into_iter()
        .find(|p| p.id == preset_id)
        .ok_or_else(|| format!("Unknown runner preset '{preset_id}'"))?;
    let mut argv = preset.base_args;
    if let (Some(flag), Some(sid)) = (preset.resume_flag, session_id.filter(|s| !s.trim().is_empty())) {
        argv.push(flag);
        argv.push(sid.to_string());
    }
    argv.extend_from_slice(extra_args);
    Ok((preset.binary, argv))
}

/// Constant-time HMAC-SHA256 signature verification matching `@itsaplan/runner`.
pub fn verify_hmac_signature(secret: &str, body: &[u8], signature_header: &str) -> bool {
    let provided = signature_header
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(signature_header.trim());
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    let expected_hex: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if expected_hex.len() != provided.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected_hex.bytes().zip(provided.to_lowercase().bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Verify timestamped HMAC-SHA256 webhook/push signature with replay window protection.
/// Rejects signatures older/newer than `max_skew_secs` (default 300s).
pub fn verify_hmac_with_timestamp(
    secret: &str,
    timestamp_secs: i64,
    now_secs: i64,
    max_skew_secs: i64,
    body: &[u8],
    signature_header: &str,
) -> bool {
    if (now_secs - timestamp_secs).abs() > max_skew_secs.max(1) {
        return false;
    }
    let mut signed = Vec::with_capacity(body.len() + 24);
    signed.extend_from_slice(format!("{timestamp_secs}.").as_bytes());
    signed.extend_from_slice(body);
    verify_hmac_signature(secret, &signed, signature_header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_preset_argv_and_verifies_hmac() {
        assert!(
            runner_presets().len() >= 9,
            "expected at least the 9 built-in runner presets"
        );
        assert!(runner_presets().iter().any(|p| p.id == "claude"));
        let (bin, argv) = build_preset_argv("claude", Some("sess-123"), &["--model".into(), "opus".into()]).unwrap();
        assert_eq!(bin, "claude");
        assert!(argv.contains(&"--resume".to_string()));
        assert!(argv.contains(&"sess-123".to_string()));
        assert!(argv.contains(&"opus".to_string()));

        let secret = "super-secret";
        let body = b"{\"task\":\"hello\"}";
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        let sig: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
        assert!(verify_hmac_signature(secret, body, &format!("sha256={sig}")));
        assert!(!verify_hmac_signature(secret, body, "sha256=deadbeef"));

        // Timestamp replay protection
        let now = 1_700_000_000i64;
        let mut mac2 = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac2.update(format!("{now}.").as_bytes());
        mac2.update(body);
        let sig2: String = mac2.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
        assert!(verify_hmac_with_timestamp(secret, now, now + 60, 300, body, &format!("sha256={sig2}")));
        assert!(!verify_hmac_with_timestamp(secret, now, now + 600, 300, body, &format!("sha256={sig2}")));
    }
}
