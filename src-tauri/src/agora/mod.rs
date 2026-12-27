//! Agora-native persistence and storage platform layer for HiveDock (`mango`).
//!
//! Architecture contract (Masterplan v2 §0.1):
//! - PostgreSQL Wire (`18071`): canonical relational store for all 8 logical
//!   namespaces (`identity`, `workspace`, `execution`, `memory`, `knowledge`,
//!   `skills`, `codeintel`, `platform`).
//! - S3-compatible API (`18074`): binary objects, attachments, uploads,
//!   snapshots, and exports. PostgreSQL (`hd_blobs`) stores metadata & SHA-256.
//! - Redis RESP2 (`18075`): strictly optional, disposable cache only.
//! - HTTP/Admin (`18070`): setup/diagnostics only; never on hot request path.

pub mod migrate_sqlite;
pub mod pg;
pub mod resp;
pub mod s3;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::Path;
use std::sync::OnceLock;

pub use pg::{AgoraPg, AgoraPgError, PgInt};
pub use resp::AgoraResp;
pub use s3::{AgoraS3, BlobMeta};

#[derive(Clone, Debug)]
pub struct AgoraConfig {
    pub pg_url: String,
    pub pg_pool_size: usize,
    pub s3_url: String,
    pub s3_bucket: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    pub s3_region: String,
    pub redis_url: Option<String>,
    pub http_url: Option<String>,
}

fn read_secret_file(path: &str) -> Option<String> {
    let p = Path::new(path);
    if !p.is_file() {
        return None;
    }
    fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn pct_encode_userinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl AgoraConfig {
    /// Load Agora configuration from environment variables and mounted secret files.
    /// Returns `None` when no Agora PG endpoint is configured.
    pub fn from_env() -> Option<Self> {
        let explicit_pg = std::env::var("HIVEDOCK_AGORA_PG_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let pg_url = if let Some(url) = explicit_pg {
            url
        } else {
            let host = std::env::var("HIVEDOCK_AGORA_PG_HOST").ok()?;
            let host = host.trim();
            if host.is_empty() {
                return None;
            }
            let port = std::env::var("HIVEDOCK_AGORA_PG_PORT").unwrap_or_else(|_| "18071".into());
            let user = std::env::var("HIVEDOCK_AGORA_PG_USER").unwrap_or_else(|_| "hivedock".into());
            let db = std::env::var("HIVEDOCK_AGORA_PG_DB").unwrap_or_else(|_| "hivedock".into());
            let pass = std::env::var("HIVEDOCK_AGORA_PG_PASSWORD_FILE")
                .ok()
                .and_then(|p| read_secret_file(&p))
                .or_else(|| std::env::var("HIVEDOCK_AGORA_PG_PASSWORD").ok())
                .unwrap_or_default();
            format!(
                "postgres://{}:{}@{}:{}/{}",
                pct_encode_userinfo(&user),
                pct_encode_userinfo(&pass),
                host,
                port,
                db
            )
        };

        let pg_pool_size = std::env::var("HIVEDOCK_AGORA_PG_POOL_SIZE")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n >= 1 && n <= 32)
            .unwrap_or(6);

        let s3_url = std::env::var("HIVEDOCK_AGORA_S3_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "http://agora-db:18074".into());
        let s3_bucket = std::env::var("HIVEDOCK_AGORA_S3_BUCKET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "hivedock".into());
        let s3_access_key = std::env::var("HIVEDOCK_AGORA_S3_ACCESS_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "hivedock".into());
        let s3_secret_key = std::env::var("HIVEDOCK_AGORA_S3_SECRET_KEY_FILE")
            .ok()
            .and_then(|p| read_secret_file(&p))
            .or_else(|| std::env::var("HIVEDOCK_AGORA_S3_SECRET_KEY").ok())
            .unwrap_or_default();
        let s3_region = std::env::var("HIVEDOCK_AGORA_S3_REGION")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "us-east-1".into());
        let redis_url = std::env::var("HIVEDOCK_AGORA_REDIS_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let http_url = std::env::var("HIVEDOCK_AGORA_HTTP_URL")
            .ok()
            .filter(|s| !s.trim().is_empty());

        Some(Self {
            pg_url,
            pg_pool_size,
            s3_url,
            s3_bucket,
            s3_access_key,
            s3_secret_key,
            s3_region,
            redis_url,
            http_url,
        })
    }
}

#[derive(Clone)]
pub struct AgoraHub {
    pub pg: AgoraPg,
    pub s3: AgoraS3,
    pub resp: Option<AgoraResp>,
    pub http_url: Option<String>,
}

static GLOBAL_AGORA: OnceLock<AgoraHub> = OnceLock::new();

impl AgoraHub {
    pub async fn connect(cfg: AgoraConfig) -> Result<Self, String> {
        let pg = AgoraPg::connect(&cfg.pg_url, cfg.pg_pool_size).await?;
        pg.run_migrations().await?;
        let s3 = AgoraS3::new(
            cfg.s3_url,
            cfg.s3_bucket,
            cfg.s3_access_key,
            cfg.s3_secret_key,
            cfg.s3_region,
        );
        let resp = cfg.redis_url.as_deref().map(AgoraResp::from_url).transpose()?;
        Ok(Self {
            pg,
            s3,
            resp,
            http_url: cfg.http_url,
        })
    }

    pub fn init_global(hub: AgoraHub) {
        let _ = GLOBAL_AGORA.set(hub);
    }

    pub fn try_global() -> Option<&'static AgoraHub> {
        GLOBAL_AGORA.get()
    }
}

/// Execute an async Agora future from a synchronous context.
/// Uses `block_in_place` when already inside a multi-thread Tokio runtime,
/// or a short-lived current-thread runtime in standalone unit tests.
pub fn block_on_agora<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| handle.block_on(fut))
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread runtime for Agora");
        rt.block_on(fut)
    }
}
