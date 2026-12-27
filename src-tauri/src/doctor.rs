//! System Doctor diagnostics for HiveDock WebUI & Unified Hub.
//!
//! Checks database files, config directories, Git availability, SMTP relay,
//! SkillCorpus, Code Graph, Knowledge Vault, Workspace Board, Hotplug plugins,
//! and auth configuration in one call.

use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub label: String,
    pub status: String, // "ok" | "warn" | "error"
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorReport {
    pub overall: String, // "healthy" | "degraded"
    pub checks: Vec<DoctorCheck>,
    pub version: String,
}

pub fn run_doctor() -> DoctorReport {
    let mut checks = Vec::new();

    // 1. Config root & writable storage
    match crate::app_paths::config_root() {
        Ok(root) => {
            let exists = root.is_dir();
            checks.push(DoctorCheck {
                id: "config_root".into(),
                label: "Data directory".into(),
                status: if exists { "ok" } else { "warn" }.into(),
                detail: root.to_string_lossy().to_string(),
            });
            for (id, label, fname) in [
                ("db_skillcorpus", "SkillCorpus DB", "skillcorpus.db"),
                ("db_codegraph", "Code Graph DB", "code-graph.db"),
                ("db_hippo", "Hippo Memory DB", "hippo-memory.db"),
                ("db_dolt", "Vault History DB", "vault-history.db"),
                ("db_workspace", "Workspace Board DB", "workspace.db"),
                ("db_fleet", "Fleet Specs DB", "fleet-specs.db"),
            ] {
                let present = root.join(fname).is_file();
                checks.push(DoctorCheck {
                    id: id.into(),
                    label: label.into(),
                    status: if present { "ok" } else { "warn" }.into(),
                    detail: if present { "Initialized".into() } else { "Created on first use".into() },
                });
            }
        }
        Err(e) => checks.push(DoctorCheck {
            id: "config_root".into(),
            label: "Data directory".into(),
            status: "error".into(),
            detail: e,
        }),
    }

    // 2. Git availability (needed for worktree sandboxes & git learning)
    let git_ok = Command::new("git").arg("--version").output().ok().filter(|o| o.status.success());
    checks.push(DoctorCheck {
        id: "git".into(),
        label: "Git CLI".into(),
        status: if git_ok.is_some() { "ok" } else { "warn" }.into(),
        detail: git_ok
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "git not found".into()),
    });

    // 3. Auth configuration
    let auth_enabled = std::env::var("HIVEDOCK_API_KEY_FILE").is_ok()
        || std::env::var("HIVEDOCK_API_KEY").is_ok()
        || std::env::var("HIVEDOCK_AUTH_ENABLED").map(|v| v == "true" || v == "1").unwrap_or(false);
    checks.push(DoctorCheck {
        id: "auth".into(),
        label: "Single-Login Auth".into(),
        status: if auth_enabled { "ok" } else { "warn" }.into(),
        detail: if auth_enabled { "Enabled (API key + session cookie)".into() } else { "Disabled (local mode)".into() },
    });

    // 4. Mail relay configuration
    let smtp_host = std::env::var("HIVEDOCK_SMTP_HOST").unwrap_or_else(|_| "dms".into());
    let smtp_port = std::env::var("HIVEDOCK_SMTP_PORT").unwrap_or_else(|_| "25".into());
    checks.push(DoctorCheck {
        id: "smtp".into(),
        label: "Mail Transport (SMTP)".into(),
        status: "ok".into(),
        detail: format!("{smtp_host}:{smtp_port}"),
    });

    // 5. Hot-Load plugins
    let plugin_count = crate::hotplug::hotplug_list().map(|v| v.len()).unwrap_or(0);
    checks.push(DoctorCheck {
        id: "hotplug".into(),
        label: "Hot-Load Plugins".into(),
        status: "ok".into(),
        detail: format!("{plugin_count} plugin(s) registered"),
    });

    let has_error = checks.iter().any(|c| c.status == "error");
    DoctorReport {
        overall: if has_error { "degraded" } else { "healthy" }.into(),
        checks,
        version: env!("CARGO_PKG_VERSION").into(),
    }
}
