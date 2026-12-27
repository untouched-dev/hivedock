//! Agora-native System Doctor diagnostics (Masterplan v2 §8.2 & Phase 8).
//!
//! Checks Agora PostgreSQL, Agora S3, optional Agora RESP, Event Outbox,
//! Auth/RBAC posture, SMTP transport, Git CLI, sandbox isolation, and plugins.
//! Never leaks secrets or connection credentials.

use crate::agora::AgoraHub;
use serde::{Deserialize, Serialize};
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub label: String,
    pub status: String, // "ok" | "warn" | "error"
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoctorReport {
    pub overall: String, // "healthy" | "degraded" | "unhealthy"
    pub checks: Vec<DoctorCheck>,
    pub version: String,
}

pub async fn run_doctor_async() -> DoctorReport {
    let mut checks = Vec::new();

    // 1. Agora platform (PG, S3, optional RESP)
    if let Some(hub) = AgoraHub::try_global() {
        match hub.pg.health_check().await {
            Ok(ver) => checks.push(DoctorCheck {
                id: "agora_pg".into(),
                label: "Agora PostgreSQL".into(),
                status: "ok".into(),
                detail: format!("Connected (schema v{ver:03})"),
            }),
            Err(e) => checks.push(DoctorCheck {
                id: "agora_pg".into(),
                label: "Agora PostgreSQL".into(),
                status: "error".into(),
                detail: e,
            }),
        }
        match hub.s3.health_check().await {
            Ok(()) => checks.push(DoctorCheck {
                id: "agora_s3".into(),
                label: "Agora S3 Object Storage".into(),
                status: "ok".into(),
                detail: format!("Bucket '{}'", hub.s3.bucket()),
            }),
            Err(e) => checks.push(DoctorCheck {
                id: "agora_s3".into(),
                label: "Agora S3 Object Storage".into(),
                status: "warn".into(),
                detail: e,
            }),
        }
        if let Some(resp) = &hub.resp {
            match resp.ping().await {
                Ok(_) => checks.push(DoctorCheck {
                    id: "agora_resp".into(),
                    label: "Agora Redis Cache (optional)".into(),
                    status: "ok".into(),
                    detail: "PONG (disposable cache)".into(),
                }),
                Err(_) => checks.push(DoctorCheck {
                    id: "agora_resp".into(),
                    label: "Agora Redis Cache (optional)".into(),
                    status: "warn".into(),
                    detail: "Unavailable (safe fallback active)".into(),
                }),
            }
        } else {
            checks.push(DoctorCheck {
                id: "agora_resp".into(),
                label: "Agora Redis Cache (optional)".into(),
                status: "ok".into(),
                detail: "Not configured (optional)".into(),
            });
        }
        checks.push(DoctorCheck {
            id: "event_outbox".into(),
            label: "Durable Event Outbox".into(),
            status: "ok".into(),
            detail: format!("latest_seq={}", crate::events::latest_seq_cached()),
        });
    } else {
        checks.push(DoctorCheck {
            id: "agora_pg".into(),
            label: "Agora PostgreSQL".into(),
            status: "warn".into(),
            detail: "Not configured (set HIVEDOCK_AGORA_PG_URL or HIVEDOCK_AGORA_PG_HOST)".into(),
        });
    }

    // 2. Git CLI
    let git_ok = Command::new("git")
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success());
    checks.push(DoctorCheck {
        id: "git".into(),
        label: "Git CLI".into(),
        status: if git_ok.is_some() { "ok" } else { "warn" }.into(),
        detail: git_ok
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "git not found".into()),
    });

    // 3. Auth posture
    let key_file_set = std::env::var("HIVEDOCK_API_KEY_FILE").is_ok();
    let plain_env_key = std::env::var("HIVEDOCK_API_KEY").is_ok();
    checks.push(DoctorCheck {
        id: "auth".into(),
        label: "Auth & RBAC".into(),
        status: if key_file_set {
            "ok"
        } else if plain_env_key {
            "warn"
        } else {
            "warn"
        }
        .into(),
        detail: if key_file_set {
            "Secret-file bootstrap + challenge login + CSRF".into()
        } else if plain_env_key {
            "Plaintext env key (prefer HIVEDOCK_API_KEY_FILE)".into()
        } else {
            "Local dev mode".into()
        },
    });

    // 4. Sandbox isolation posture
    let remote = crate::sandbox::remote_sandbox_config();
    checks.push(DoctorCheck {
        id: "sandbox".into(),
        label: "Runner Sandbox".into(),
        status: "ok".into(),
        detail: if remote.enabled {
            "Remote sandbox host configured (no local Docker socket)".into()
        } else {
            "Secret-stripped subprocess + git worktree isolation".into()
        },
    });

    // 5. WebDAV server (dav-server-rs)
    match crate::webdav::webdav_status() {
        Ok(st) => checks.push(DoctorCheck {
            id: "webdav".into(),
            label: "WebDAV Server (dav-server-rs)".into(),
            status: "ok".into(),
            detail: format!("{} -> {} | {} -> {}", st.files_endpoint, st.files_root, st.vault_endpoint, st.vault_root),
        }),
        Err(e) => checks.push(DoctorCheck {
            id: "webdav".into(),
            label: "WebDAV Server (dav-server-rs)".into(),
            status: "warn".into(),
            detail: e,
        }),
    }

    // 6. SMTP reachability
    let smtp_host = std::env::var("HIVEDOCK_SMTP_HOST").unwrap_or_else(|_| "dms".into());
    let smtp_port = std::env::var("HIVEDOCK_SMTP_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(25);
    let smtp_ok = tokio::time::timeout(
        Duration::from_millis(800),
        tokio::net::TcpStream::connect((smtp_host.as_str(), smtp_port)),
    )
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false);
    checks.push(DoctorCheck {
        id: "smtp".into(),
        label: "Mail Transport (SMTP)".into(),
        status: if smtp_ok { "ok" } else { "warn" }.into(),
        detail: if smtp_ok {
            format!("Reachable ({smtp_host}:{smtp_port})")
        } else {
            format!("Unreachable ({smtp_host}:{smtp_port})")
        },
    });

    // 6. Isolated plugins
    let plugin_count = crate::hotplug::hotplug_list().map(|v| v.len()).unwrap_or(0);
    checks.push(DoctorCheck {
        id: "hotplug".into(),
        label: "Isolated Plugins".into(),
        status: "ok".into(),
        detail: format!("{plugin_count} plugin(s) registered (no dlopen)"),
    });

    let err_count = checks.iter().filter(|c| c.status == "error").count();
    let warn_count = checks.iter().filter(|c| c.status == "warn").count();
    let overall = if err_count > 0 {
        "unhealthy"
    } else if warn_count > 0 {
        "degraded"
    } else {
        "healthy"
    };

    DoctorReport {
        overall: overall.into(),
        checks,
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

pub fn run_doctor() -> DoctorReport {
    crate::agora::block_on_agora(run_doctor_async())
}
