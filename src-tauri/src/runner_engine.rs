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
}

pub fn runner_presets() -> Vec<RunnerPreset> {
    vec![
        RunnerPreset {
            id: "claude".into(),
            label: "Claude Code".into(),
            binary: "claude".into(),
            base_args: vec!["-p".into(), "--dangerously-skip-permissions".into(), "--output-format".into(), "stream-json".into()],
            resume_flag: Some("--resume".into()),
            mcp_config_hint: ".mcp.json".into(),
        },
        RunnerPreset {
            id: "codex".into(),
            label: "Codex CLI".into(),
            binary: "codex".into(),
            base_args: vec!["exec".into(), "--json".into()],
            resume_flag: Some("resume".into()),
            mcp_config_hint: "~/.codex/config.toml".into(),
        },
        RunnerPreset {
            id: "opencode".into(),
            label: "OpenCode".into(),
            binary: "opencode".into(),
            base_args: vec!["run".into(), "--format".into(), "json".into()],
            resume_flag: Some("--session".into()),
            mcp_config_hint: "opencode.json".into(),
        },
        RunnerPreset {
            id: "antigravity".into(),
            label: "Antigravity CLI".into(),
            binary: "agy".into(),
            base_args: vec!["-p".into()],
            resume_flag: Some("--resume".into()),
            mcp_config_hint: "~/.gemini/antigravity-cli/mcp.json".into(),
        },
        RunnerPreset {
            id: "copilot".into(),
            label: "GitHub Copilot CLI".into(),
            binary: "copilot".into(),
            base_args: vec!["-p".into(), "--allow-all-tools".into()],
            resume_flag: None,
            mcp_config_hint: "~/.copilot/mcp-config.json".into(),
        },
        RunnerPreset {
            id: "pi".into(),
            label: "Pi".into(),
            binary: "pi".into(),
            base_args: vec!["--print".into()],
            resume_flag: Some("--session".into()),
            mcp_config_hint: ".mcp.json".into(),
        },
        RunnerPreset {
            id: "omp".into(),
            label: "Oh My Pi".into(),
            binary: "omp".into(),
            base_args: vec!["-p".into()],
            resume_flag: Some("--resume".into()),
            mcp_config_hint: ".mcp.json".into(),
        },
        RunnerPreset {
            id: "mastracode".into(),
            label: "Mastra Code".into(),
            binary: "mastracode".into(),
            base_args: vec!["run".into()],
            resume_flag: Some("--session".into()),
            mcp_config_hint: ".mcp.json".into(),
        },
    ]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_preset_argv_and_verifies_hmac() {
        assert_eq!(runner_presets().len(), 8);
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
    }
}
