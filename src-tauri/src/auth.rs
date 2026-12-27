//! Hardened Authentication, RBAC, Scopes, Email Challenges, CSRF & Audit.
//!
//! Masterplan v2 §6.1 & §6.2:
//! - Separate principals (`Human`, `Agent`, `Service`).
//! - Master bootstrap API key is read from `HIVEDOCK_API_KEY_FILE` (secret mount)
//!   and is NEVER emailed, logged, or returned over HTTP.
//! - Email login sends short-lived single-use challenges (`hdc_...`, 15 min TTL,
//!   stored SHA-256-hashed in Agora PG `hd_email_challenges`).
//! - Agent keys (`hda_...`) are individually revocable, rotatable, expirable,
//!   read-only capable, and scoped to explicit scopes + project IDs.
//! - `X-Agent-ID` header is NEVER trusted as identity.
//! - Cookie-authenticated state-changing requests enforce CSRF/Origin checks.
//! - Login & challenge endpoints enforce rate limiting.

use crate::agora::{AgoraHub, PgInt};
use axum::http::{HeaderMap, Method};
use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

pub const SESSION_COOKIE_NAME: &str = "hivedock_session";
const SESSION_TTL_HOURS: i64 = 24 * 14;
const CHALLENGE_TTL_MINS: i64 = 15;
const SEND_COOLDOWN: Duration = Duration::from_secs(60);
const RATE_WINDOW: Duration = Duration::from_secs(60);
const RATE_MAX_ATTEMPTS: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Human,
    Agent,
    Service,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Operator,
    Member,
    Agent,
    ReadOnly,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Operator => "operator",
            Role::Member => "member",
            Role::Agent => "agent",
            Role::ReadOnly => "read_only",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "admin" => Role::Admin,
            "operator" => Role::Operator,
            "member" => Role::Member,
            "agent" => Role::Agent,
            _ => Role::ReadOnly,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Principal {
    pub id: String,
    pub kind: PrincipalKind,
    pub email: Option<String>,
    pub agent_id: Option<String>,
    pub role: Role,
    pub scopes: Vec<String>,
    pub project_ids: Vec<String>,
    pub read_only: bool,
    pub auth_method: String,
}

impl Principal {
    pub fn admin(email: String, auth_method: &str) -> Self {
        Self {
            id: format!("user:{email}"),
            kind: PrincipalKind::Human,
            email: Some(email),
            agent_id: None,
            role: Role::Admin,
            scopes: vec!["*".into()],
            project_ids: vec![],
            read_only: false,
            auth_method: auth_method.into(),
        }
    }

    pub fn local_dev() -> Self {
        Self {
            id: "local".into(),
            kind: PrincipalKind::Human,
            email: None,
            agent_id: None,
            role: Role::Admin,
            scopes: vec!["*".into()],
            project_ids: vec![],
            read_only: false,
            auth_method: "local".into(),
        }
    }

    pub fn has_scope(&self, required: &str) -> bool {
        if self.read_only
            && (required.ends_with(":write")
                || required.ends_with(":exec")
                || required.ends_with(":admin")
                || required == "*")
        {
            return false;
        }
        let req_domain = required.split(':').next().unwrap_or(required);
        for s in &self.scopes {
            if s == "*" || s == required {
                return true;
            }
            if let Some(prefix) = s.strip_suffix(":*") {
                if prefix == req_domain {
                    return true;
                }
            }
        }
        false
    }

    pub fn can_access_project(&self, project_id: Option<&str>) -> bool {
        let Some(pid) = project_id else {
            return true;
        };
        if self.role == Role::Admin && self.project_ids.is_empty() {
            return true;
        }
        self.project_ids.iter().any(|p| p == pid || p == "*")
    }
}

pub fn authorize(
    principal: &Principal,
    required_scope: &str,
    project_id: Option<&str>,
) -> Result<(), String> {
    if !principal.has_scope(required_scope) {
        return Err(format!("Forbidden: missing scope '{required_scope}'"));
    }
    if !principal.can_access_project(project_id) {
        return Err("Forbidden: resource outside authorized project scope".into());
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentKeySummary {
    pub id: String,
    pub agent_id: String,
    pub label: String,
    pub key_prefix: String,
    pub role: String,
    pub scopes: Vec<String>,
    pub project_ids: Vec<String>,
    pub read_only: bool,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateAgentKeyInput {
    pub agent_id: String,
    pub label: String,
    #[serde(default = "default_agent_role")]
    pub role: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub project_ids: Vec<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub ttl_days: Option<i64>,
}

fn default_agent_role() -> String {
    "agent".into()
}

#[derive(Clone, Debug, Serialize)]
pub struct CreatedAgentKey {
    pub summary: AgentKeySummary,
    /// Returned exactly once on creation or rotation.
    pub api_key: String,
}

#[derive(Clone, Debug)]
struct SessionEntry {
    principal: Principal,
    expires_at: i64,
}

#[derive(Clone, Debug)]
struct ChallengeEntry {
    email: String,
    expires_at: i64,
    consumed: bool,
}

#[derive(Clone, Debug)]
struct AgentKeyEntry {
    summary: AgentKeySummary,
}

#[derive(Clone)]
pub struct AuthManager {
    inner: Arc<AuthInner>,
}

struct AuthInner {
    enabled: bool,
    bootstrap_key: String,
    allowed_emails: Vec<String>,
    smtp_host: String,
    smtp_port: u16,
    smtp_from: String,
    sendmail_bin: Option<String>,
    public_url: String,
    cookie_secure: bool,
    sessions: Mutex<HashMap<String, SessionEntry>>,
    challenges: Mutex<HashMap<String, ChallengeEntry>>,
    agent_keys: Mutex<HashMap<String, AgentKeyEntry>>,
    rate_buckets: Mutex<HashMap<String, Vec<Instant>>>,
    last_email_sent: Mutex<HashMap<String, Instant>>,
}

#[derive(Serialize)]
pub struct AuthStatus {
    pub required: bool,
    pub authenticated: bool,
    pub email: Option<String>,
    pub principal_id: Option<String>,
    pub role: Option<String>,
    pub read_only: bool,
    pub scopes: Vec<String>,
    pub mail_configured: bool,
    pub challenge_login: bool,
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub api_key: String,
}

#[derive(Deserialize)]
pub struct SendKeyRequest {
    pub email: String,
}

#[derive(Deserialize)]
pub struct VerifyChallengeRequest {
    pub email: String,
    pub challenge: String,
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = Sha256::digest(a);
    let hb = Sha256::digest(b);
    let mut diff = 0u8;
    for (x, y) in ha.iter().zip(hb.iter()) {
        diff |= x ^ y;
    }
    diff == 0 && a.len() == b.len()
}

fn random_token(prefix: &str) -> String {
    format!(
        "{prefix}{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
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

pub async fn record_audit(
    principal: &Principal,
    action: &str,
    resource: &str,
    project_id: Option<&str>,
    allowed: bool,
    detail: &str,
) {
    let Some(hub) = AgoraHub::try_global() else {
        return;
    };
    let id = format!("aud_{}", uuid::Uuid::new_v4().simple());
    let kind = match principal.kind {
        PrincipalKind::Human => "human",
        PrincipalKind::Agent => "agent",
        PrincipalKind::Service => "service",
    };
    let allowed_i = PgInt(if allowed { 1 } else { 0 });
    let now = Utc::now().to_rfc3339();
    let proj = project_id.map(String::from);
    let safe_detail: String = detail.chars().take(400).collect();
    let _ = hub
        .pg
        .execute(
            "INSERT INTO hd_audit_log (id, actor_id, actor_kind, action, resource, project_id, allowed, detail, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            &[&id, &principal.id, &kind, &action, &resource, &proj, &allowed_i, &safe_detail, &now],
        )
        .await;
}

impl AuthManager {
    pub fn from_env() -> Self {
        let key_file = std::env::var("HIVEDOCK_API_KEY_FILE").ok();
        let env_key = std::env::var("HIVEDOCK_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let file_key = key_file.as_deref().and_then(read_secret_file);

        let api_key = file_key.or(env_key).unwrap_or_default();
        let explicit_enabled = std::env::var("HIVEDOCK_AUTH_ENABLED")
            .ok()
            .map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"));

        let enabled = explicit_enabled.unwrap_or(!api_key.is_empty());
        let final_key = if enabled && api_key.is_empty() {
            let generated = random_token("hd_");
            if let Ok(root) = crate::app_paths::config_root() {
                let sec_dir = root.join("secrets");
                let _ = fs::create_dir_all(&sec_dir);
                let sec_file = sec_dir.join("api_key");
                if fs::write(&sec_file, &generated).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&sec_file, fs::Permissions::from_mode(0o600));
                    }
                    eprintln!("[auth] generated bootstrap API key secret at {}", sec_file.display());
                }
            }
            generated
        } else {
            api_key
        };

        let allowed_emails: Vec<String> = std::env::var("HIVEDOCK_ADMIN_EMAIL")
            .unwrap_or_else(|_| "bkg@eysho.info".to_string())
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let smtp_host = std::env::var("HIVEDOCK_SMTP_HOST").unwrap_or_else(|_| "dms".to_string());
        let smtp_port = std::env::var("HIVEDOCK_SMTP_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(25);
        let smtp_from = std::env::var("HIVEDOCK_SMTP_FROM")
            .unwrap_or_else(|_| "hivedock@untouched.dev".to_string());
        let sendmail_bin = std::env::var("HIVEDOCK_SENDMAIL_BIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                ["/usr/sbin/sendmail", "/usr/lib/sendmail"]
                    .into_iter()
                    .find(|p| Path::new(p).exists())
                    .map(String::from)
            });
        let public_url = std::env::var("HIVEDOCK_PUBLIC_URL")
            .unwrap_or_else(|_| "https://hive.untouched.dev".to_string());
        let cookie_secure = std::env::var("HIVEDOCK_COOKIE_SECURE")
            .ok()
            .map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or_else(|| public_url.starts_with("https://"));

        if enabled {
            eprintln!(
                "[auth] enabled for {} email(s); challenge-login active; mail transport smtp={smtp_host}:{smtp_port}",
                allowed_emails.len()
            );
        } else {
            eprintln!("[auth] disabled (local mode)");
        }

        Self {
            inner: Arc::new(AuthInner {
                enabled,
                bootstrap_key: final_key,
                allowed_emails,
                smtp_host,
                smtp_port,
                smtp_from,
                sendmail_bin,
                public_url,
                cookie_secure,
                sessions: Mutex::new(HashMap::new()),
                challenges: Mutex::new(HashMap::new()),
                agent_keys: Mutex::new(HashMap::new()),
                rate_buckets: Mutex::new(HashMap::new()),
                last_email_sent: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn for_test(bootstrap_key: &str, allowed_email: &str, public_url: &str) -> Self {
        Self {
            inner: Arc::new(AuthInner {
                enabled: true,
                bootstrap_key: bootstrap_key.into(),
                allowed_emails: vec![allowed_email.to_lowercase()],
                smtp_host: String::new(),
                smtp_port: 25,
                smtp_from: "hivedock@test.local".into(),
                sendmail_bin: None,
                public_url: public_url.into(),
                cookie_secure: false,
                sessions: Mutex::new(HashMap::new()),
                challenges: Mutex::new(HashMap::new()),
                agent_keys: Mutex::new(HashMap::new()),
                rate_buckets: Mutex::new(HashMap::new()),
                last_email_sent: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.enabled
    }

    pub fn cookie_secure(&self) -> bool {
        self.inner.cookie_secure
    }

    pub fn public_url(&self) -> &str {
        &self.inner.public_url
    }

    pub fn is_allowed_email(&self, email: &str) -> bool {
        let lower = email.trim().to_lowercase();
        self.inner.allowed_emails.iter().any(|e| e == &lower)
    }

    pub fn verify_api_key(&self, candidate: &str) -> bool {
        !self.inner.bootstrap_key.is_empty()
            && constant_time_eq(candidate.trim().as_bytes(), self.inner.bootstrap_key.as_bytes())
    }

    pub fn check_rate_limit(&self, bucket_key: &str) -> bool {
        let Ok(mut buckets) = self.inner.rate_buckets.lock() else {
            return true;
        };
        let now = Instant::now();
        let entry = buckets.entry(bucket_key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < RATE_WINDOW);
        if entry.len() >= RATE_MAX_ATTEMPTS {
            return false;
        }
        entry.push(now);
        true
    }

    /// CSRF / Origin check for state-changing cookie-authenticated requests.
    pub fn check_csrf_origin(&self, method: &Method, headers: &HeaderMap) -> Result<(), String> {
        if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
            return Ok(());
        }
        // Bearer / X-API-Key clients are not vulnerable to browser CSRF.
        if headers.contains_key(axum::http::header::AUTHORIZATION)
            || headers.contains_key("x-api-key")
        {
            return Ok(());
        }
        // Only enforce when a session cookie is actually present.
        if extract_cookie(headers, SESSION_COOKIE_NAME).is_none() {
            return Ok(());
        }
        if headers.get("x-requested-with").is_some() {
            return Ok(());
        }
        let allowed_origin = self.inner.public_url.trim_end_matches('/');
        let host_origin = headers
            .get(axum::http::header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(|h| h.to_string());
        let origin_hdr = headers
            .get(axum::http::header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        let referer_hdr = headers
            .get(axum::http::header::REFERER)
            .and_then(|v| v.to_str().ok());

        let matches_allowed = |candidate: &str| {
            let trimmed = candidate.trim_end_matches('/');
            if trimmed == allowed_origin {
                return true;
            }
            if let Some(ref host) = host_origin {
                if trimmed == format!("https://{host}")
                    || trimmed == format!("http://{host}")
                    || trimmed.starts_with(&format!("https://{host}/"))
                    || trimmed.starts_with(&format!("http://{host}/"))
                {
                    return true;
                }
            }
            false
        };

        if let Some(o) = origin_hdr {
            if matches_allowed(o) {
                return Ok(());
            }
            return Err("CSRF check failed: Origin mismatch".into());
        }
        if let Some(r) = referer_hdr {
            if matches_allowed(r) {
                return Ok(());
            }
            return Err("CSRF check failed: Referer mismatch".into());
        }
        // Reject cookie-only state-changing requests with no Origin/Referer/X-Requested-With.
        Err("CSRF check failed: missing Origin header".into())
    }

    pub fn issue_session(&self, principal: Principal) -> Result<String, String> {
        let token = random_token("hds_");
        let token_hash = sha256_hex(&token);
        let expires_at = (Utc::now() + ChronoDuration::hours(SESSION_TTL_HOURS)).timestamp();
        let now = Utc::now().to_rfc3339();

        let mut sessions = self
            .inner
            .sessions
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        let now_ts = Utc::now().timestamp();
        sessions.retain(|_, v| v.expires_at > now_ts);
        sessions.insert(
            token_hash.clone(),
            SessionEntry {
                principal: principal.clone(),
                expires_at,
            },
        );
        drop(sessions);

        if let Some(hub) = AgoraHub::try_global() {
            let pg = hub.pg.clone();
            let scopes_json = serde_json::to_string(&principal.scopes).unwrap_or_else(|_| "[]".into());
            let proj_json = serde_json::to_string(&principal.project_ids).unwrap_or_else(|_| "[]".into());
            let ro = PgInt(if principal.read_only { 1 } else { 0 });
            let exp_p = PgInt(expires_at);
            let role_s = principal.role.as_str().to_string();
            let pid = principal.id.clone();
            let email = principal.email.clone();
            tokio::spawn(async move {
                let _ = pg
                    .execute(
                        "INSERT INTO hd_sessions (token_hash, principal_id, email, role, scopes_json, project_ids_json, read_only, expires_at, created_at)
                         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
                        &[&token_hash, &pid, &email, &role_s, &scopes_json, &proj_json, &ro, &exp_p, &now],
                    )
                    .await;
            });
        }
        Ok(token)
    }

    pub fn login(&self, email: &str, api_key: &str) -> Result<(String, Principal), String> {
        let clean_email = email.trim().to_lowercase();
        if !self.is_allowed_email(&clean_email) || !self.verify_api_key(api_key) {
            return Err("Invalid email or API key".into());
        }
        let principal = Principal::admin(clean_email, "session");
        let token = self.issue_session(principal.clone())?;
        Ok((token, principal))
    }

    pub fn logout(&self, token: &str) {
        let token_hash = sha256_hex(token);
        if let Ok(mut sessions) = self.inner.sessions.lock() {
            sessions.remove(&token_hash);
        }
        if let Some(hub) = AgoraHub::try_global() {
            let pg = hub.pg.clone();
            tokio::spawn(async move {
                let _ = pg
                    .execute("DELETE FROM hd_sessions WHERE token_hash = $1", &[&token_hash])
                    .await;
            });
        }
    }

    pub fn check_session_token(&self, token: &str) -> Option<Principal> {
        let token_hash = sha256_hex(token);
        let now = Utc::now().timestamp();
        if let Ok(mut sessions) = self.inner.sessions.lock() {
            if let Some(entry) = sessions.get(&token_hash) {
                if entry.expires_at > now {
                    return Some(entry.principal.clone());
                }
                sessions.remove(&token_hash);
            }
        }
        // Fallback read from Agora PG (supports multi-process / restarted server).
        if let Some(hub) = AgoraHub::try_global() {
            let row = crate::agora::block_on_agora(hub.pg.query_opt(
                "SELECT principal_id, email, role, scopes_json, project_ids_json, read_only, expires_at
                 FROM hd_sessions WHERE token_hash = $1",
                &[&token_hash],
            ))
            .ok()
            .flatten()?;
            let expires_at: i64 = row.get::<_, PgInt>(6).0;
            if expires_at <= now {
                return None;
            }
            let scopes: Vec<String> = serde_json::from_str(&row.get::<_, String>(3)).unwrap_or_default();
            let project_ids: Vec<String> = serde_json::from_str(&row.get::<_, String>(4)).unwrap_or_default();
            let principal = Principal {
                id: row.get(0),
                kind: PrincipalKind::Human,
                email: row.get(1),
                agent_id: None,
                role: Role::from_str_lossy(&row.get::<_, String>(2)),
                scopes,
                project_ids,
                read_only: row.get::<_, PgInt>(5).0 != 0,
                auth_method: "session".into(),
            };
            if let Ok(mut sessions) = self.inner.sessions.lock() {
                sessions.insert(
                    token_hash,
                    SessionEntry {
                        principal: principal.clone(),
                        expires_at,
                    },
                );
            }
            return Some(principal);
        }
        None
    }

    /// Create a revocable, expirable, scoped agent credential (`hda_...`).
    pub fn create_agent_key(
        &self,
        input: CreateAgentKeyInput,
        created_by: &str,
    ) -> Result<CreatedAgentKey, String> {
        if input.agent_id.trim().is_empty() || input.label.trim().is_empty() {
            return Err("agent_id and label are required".into());
        }
        let raw_key = random_token("hda_");
        let key_hash = sha256_hex(&raw_key);
        let key_prefix = raw_key.chars().take(12).collect::<String>();
        let id = format!("ak_{}", uuid::Uuid::new_v4().simple());
        let now = Utc::now();
        let created_at = now.to_rfc3339();
        let expires_at = input
            .ttl_days
            .filter(|&d| d > 0)
            .map(|d| (now + ChronoDuration::days(d)).timestamp());
        let scopes = if input.scopes.is_empty() {
            if input.read_only {
                vec!["memory:read".into(), "knowledge:read".into(), "skills:read".into(), "mcp:read".into()]
            } else {
                vec!["workspace:read".into(), "workspace:write".into(), "memory:read".into(), "memory:write".into(), "knowledge:read".into(), "skills:read".into(), "mcp:read".into(), "mcp:write".into()]
            }
        } else {
            input.scopes
        };
        let summary = AgentKeySummary {
            id: id.clone(),
            agent_id: input.agent_id.trim().to_string(),
            label: input.label.trim().to_string(),
            key_prefix: key_prefix.clone(),
            role: Role::from_str_lossy(&input.role).as_str().to_string(),
            scopes: scopes.clone(),
            project_ids: input.project_ids.clone(),
            read_only: input.read_only,
            expires_at,
            revoked_at: None,
            created_by: created_by.to_string(),
            created_at: created_at.clone(),
            last_used_at: None,
        };
        if let Ok(mut map) = self.inner.agent_keys.lock() {
            map.insert(
                key_hash.clone(),
                AgentKeyEntry {
                    summary: summary.clone(),
                },
            );
        }
        if let Some(hub) = AgoraHub::try_global() {
            let scopes_json = serde_json::to_string(&scopes).unwrap_or_else(|_| "[]".into());
            let proj_json = serde_json::to_string(&summary.project_ids).unwrap_or_else(|_| "[]".into());
            let ro = PgInt(if summary.read_only { 1 } else { 0 });
            let exp_p = expires_at.map(PgInt);
            crate::agora::block_on_agora(hub.pg.execute(
                "INSERT INTO hd_agent_credentials (id, agent_id, label, key_prefix, key_hash, role, scopes_json, project_ids_json, read_only, expires_at, revoked_at, created_by, created_at, last_used_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULL,$11,$12,NULL)",
                &[&id, &summary.agent_id, &summary.label, &key_prefix, &key_hash, &summary.role, &scopes_json, &proj_json, &ro, &exp_p, &created_by, &created_at],
            ))?;
        }
        Ok(CreatedAgentKey {
            summary,
            api_key: raw_key,
        })
    }

    pub fn list_agent_keys(&self) -> Result<Vec<AgentKeySummary>, String> {
        if let Some(hub) = AgoraHub::try_global() {
            let rows = crate::agora::block_on_agora(hub.pg.query(
                "SELECT id, agent_id, label, key_prefix, role, scopes_json, project_ids_json, read_only, expires_at, revoked_at, created_by, created_at, last_used_at
                 FROM hd_agent_credentials ORDER BY created_at DESC",
                &[],
            ))?;
            return Ok(rows
                .into_iter()
                .map(|r| AgentKeySummary {
                    id: r.get(0),
                    agent_id: r.get(1),
                    label: r.get(2),
                    key_prefix: r.get(3),
                    role: r.get(4),
                    scopes: serde_json::from_str(&r.get::<_, String>(5)).unwrap_or_default(),
                    project_ids: serde_json::from_str(&r.get::<_, String>(6)).unwrap_or_default(),
                    read_only: r.get::<_, PgInt>(7).0 != 0,
                    expires_at: r.get::<_, Option<PgInt>>(8).map(|p| p.0),
                    revoked_at: r.get(9),
                    created_by: r.get(10),
                    created_at: r.get(11),
                    last_used_at: r.get(12),
                })
                .collect());
        }
        let map = self.inner.agent_keys.lock().map_err(|_| "lock poisoned".to_string())?;
        Ok(map.values().map(|e| e.summary.clone()).collect())
    }

    pub fn revoke_agent_key(&self, id: &str) -> Result<bool, String> {
        let now = Utc::now().to_rfc3339();
        let mut found = false;
        if let Ok(mut map) = self.inner.agent_keys.lock() {
            for e in map.values_mut() {
                if e.summary.id == id && e.summary.revoked_at.is_none() {
                    e.summary.revoked_at = Some(now.clone());
                    found = true;
                }
            }
        }
        if let Some(hub) = AgoraHub::try_global() {
            let n = crate::agora::block_on_agora(hub.pg.execute(
                "UPDATE hd_agent_credentials SET revoked_at = $1 WHERE id = $2 AND revoked_at IS NULL",
                &[&now, &id],
            ))?;
            found = found || n > 0;
        }
        Ok(found)
    }

    pub fn rotate_agent_key(&self, id: &str, actor: &str) -> Result<CreatedAgentKey, String> {
        let keys = self.list_agent_keys()?;
        let old = keys
            .into_iter()
            .find(|k| k.id == id)
            .ok_or_else(|| "Agent key not found".to_string())?;
        self.revoke_agent_key(id)?;
        self.create_agent_key(
            CreateAgentKeyInput {
                agent_id: old.agent_id,
                label: old.label,
                role: old.role,
                scopes: old.scopes,
                project_ids: old.project_ids,
                read_only: old.read_only,
                ttl_days: Some(90),
            },
            actor,
        )
    }

    fn verify_agent_key(&self, candidate: &str) -> Option<Principal> {
        if !candidate.starts_with("hda_") {
            return None;
        }
        let hash = sha256_hex(candidate.trim());
        let now = Utc::now().timestamp();
        let from_mem = self
            .inner
            .agent_keys
            .lock()
            .ok()
            .and_then(|m| m.get(&hash).map(|e| e.summary.clone()));
        let summary = from_mem.or_else(|| {
            let hub = AgoraHub::try_global()?;
            let r = crate::agora::block_on_agora(hub.pg.query_opt(
                "SELECT id, agent_id, label, key_prefix, role, scopes_json, project_ids_json, read_only, expires_at, revoked_at, created_by, created_at, last_used_at
                 FROM hd_agent_credentials WHERE key_hash = $1",
                &[&hash],
            ))
            .ok()
            .flatten()?;
            Some(AgentKeySummary {
                id: r.get(0),
                agent_id: r.get(1),
                label: r.get(2),
                key_prefix: r.get(3),
                role: r.get(4),
                scopes: serde_json::from_str(&r.get::<_, String>(5)).unwrap_or_default(),
                project_ids: serde_json::from_str(&r.get::<_, String>(6)).unwrap_or_default(),
                read_only: r.get::<_, PgInt>(7).0 != 0,
                expires_at: r.get::<_, Option<PgInt>>(8).map(|p| p.0),
                revoked_at: r.get(9),
                created_by: r.get(10),
                created_at: r.get(11),
                last_used_at: r.get(12),
            })
        })?;
        if summary.revoked_at.is_some() {
            return None;
        }
        if let Some(exp) = summary.expires_at {
            if exp <= now {
                return None;
            }
        }
        if let Some(hub) = AgoraHub::try_global() {
            let pg = hub.pg.clone();
            let kid = summary.id.clone();
            let ts = Utc::now().to_rfc3339();
            tokio::spawn(async move {
                let _ = pg
                    .execute(
                        "UPDATE hd_agent_credentials SET last_used_at = $1 WHERE id = $2",
                        &[&ts, &kid],
                    )
                    .await;
            });
        }
        Some(Principal {
            id: format!("agent:{}", summary.agent_id),
            kind: PrincipalKind::Agent,
            email: None,
            agent_id: Some(summary.agent_id),
            role: Role::from_str_lossy(&summary.role),
            scopes: summary.scopes,
            project_ids: summary.project_ids,
            read_only: summary.read_only,
            auth_method: "agent_key".into(),
        })
    }

    /// Authenticate request headers and return the verified `Principal`.
    /// Never trusts `X-Agent-ID` for identity.
    pub fn authenticate_principal(&self, headers: &HeaderMap) -> Option<Principal> {
        if !self.inner.enabled {
            return Some(Principal::local_dev());
        }
        // 1. Authorization: Bearer <token-or-key>
        if let Some(auth) = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        {
            if let Some(tok) = auth
                .strip_prefix("Bearer ")
                .or_else(|| auth.strip_prefix("bearer "))
            {
                let tok = tok.trim();
                if self.verify_api_key(tok) {
                    let email = self
                        .inner
                        .allowed_emails
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "bootstrap".into());
                    return Some(Principal::admin(email, "bootstrap_key"));
                }
                if let Some(p) = self.verify_agent_key(tok) {
                    return Some(p);
                }
                if let Some(p) = self.check_session_token(tok) {
                    return Some(p);
                }
            }
            if let Some(b64) = auth
                .strip_prefix("Basic ")
                .or_else(|| auth.strip_prefix("basic "))
            {
                use base64::Engine;
                if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                    if let Ok(pair) = String::from_utf8(decoded) {
                        if let Some((user, pass)) = pair.split_once(':') {
                            let pass = pass.trim();
                            if self.verify_api_key(pass) {
                                let email = if !user.trim().is_empty() && self.is_allowed_email(user) {
                                    user.trim().to_lowercase()
                                } else {
                                    self.inner
                                        .allowed_emails
                                        .first()
                                        .cloned()
                                        .unwrap_or_else(|| "bootstrap".into())
                                };
                                return Some(Principal::admin(email, "basic_api_key"));
                            }
                            if let Some(p) = self.verify_agent_key(pass) {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
        // 2. X-API-Key header
        if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
            let key = key.trim();
            if self.verify_api_key(key) {
                let email = self
                    .inner
                    .allowed_emails
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "bootstrap".into());
                return Some(Principal::admin(email, "bootstrap_key"));
            }
            if let Some(p) = self.verify_agent_key(key) {
                return Some(p);
            }
        }
        // 3. Session cookie
        if let Some(tok) = extract_cookie(headers, SESSION_COOKIE_NAME) {
            if let Some(p) = self.check_session_token(&tok) {
                return Some(p);
            }
        }
        None
    }

    pub fn authenticate_headers(&self, headers: &HeaderMap) -> Option<String> {
        self.authenticate_principal(headers)
            .map(|p| p.email.unwrap_or(p.id))
    }

    pub fn status(&self, headers: &HeaderMap) -> AuthStatus {
        let p = self.authenticate_principal(headers);
        AuthStatus {
            required: self.inner.enabled,
            authenticated: !self.inner.enabled || p.is_some(),
            email: p.as_ref().and_then(|x| x.email.clone()),
            principal_id: p.as_ref().map(|x| x.id.clone()),
            role: p.as_ref().map(|x| x.role.as_str().to_string()),
            read_only: p.as_ref().map(|x| x.read_only).unwrap_or(false),
            scopes: p.as_ref().map(|x| x.scopes.clone()).unwrap_or_default(),
            mail_configured: !self.inner.smtp_host.is_empty() || self.inner.sendmail_bin.is_some(),
            challenge_login: true,
        }
    }

    /// Create a short-lived, single-use email login challenge token (never exposes bootstrap key).
    pub fn issue_email_challenge(&self, email: &str) -> Result<String, String> {
        let clean = email.trim().to_lowercase();
        if !self.is_allowed_email(&clean) {
            return Err("Email not authorized".into());
        }
        let token = random_token("hdc_");
        let hash = sha256_hex(&token);
        let expires_at = (Utc::now() + ChronoDuration::minutes(CHALLENGE_TTL_MINS)).timestamp();
        let created_at = Utc::now().to_rfc3339();
        if let Ok(mut map) = self.inner.challenges.lock() {
            map.insert(
                hash.clone(),
                ChallengeEntry {
                    email: clean.clone(),
                    expires_at,
                    consumed: false,
                },
            );
        }
        if let Some(hub) = AgoraHub::try_global() {
            let pg = hub.pg.clone();
            let exp_p = PgInt(expires_at);
            tokio::spawn(async move {
                let _ = pg
                    .execute(
                        "INSERT INTO hd_email_challenges (token_hash, email, expires_at, consumed_at, created_at)
                         VALUES ($1,$2,$3,NULL,$4)",
                        &[&hash, &clean, &exp_p, &created_at],
                    )
                    .await;
            });
        }
        Ok(token)
    }

    /// Verify and atomically consume a single-use email login challenge.
    pub fn verify_email_challenge(&self, email: &str, challenge: &str) -> Result<(String, Principal), String> {
        let clean = email.trim().to_lowercase();
        let hash = sha256_hex(challenge.trim());
        let now = Utc::now().timestamp();
        let mut ok = false;

        if let Some(hub) = AgoraHub::try_global() {
            let now_rfc = Utc::now().to_rfc3339();
            let row = crate::agora::block_on_agora(hub.pg.query_opt(
                "SELECT email, expires_at, consumed_at FROM hd_email_challenges WHERE token_hash = $1",
                &[&hash],
            ))?;
            if let Some(r) = row {
                let db_email: String = r.get(0);
                let exp: i64 = r.get::<_, PgInt>(1).0;
                let consumed: Option<String> = r.get(2);
                if db_email == clean && exp > now && consumed.is_none() {
                    let n = crate::agora::block_on_agora(hub.pg.execute(
                        "UPDATE hd_email_challenges SET consumed_at = $1 WHERE token_hash = $2 AND consumed_at IS NULL",
                        &[&now_rfc, &hash],
                    ))?;
                    ok = n == 1;
                }
            }
        } else if let Ok(mut map) = self.inner.challenges.lock() {
            if let Some(entry) = map.get_mut(&hash) {
                if entry.email == clean && entry.expires_at > now && !entry.consumed {
                    entry.consumed = true;
                    ok = true;
                }
            }
        }

        if !ok {
            return Err("Invalid, expired, or already used login challenge".into());
        }
        let principal = Principal::admin(clean, "session");
        let token = self.issue_session(principal.clone())?;
        Ok((token, principal))
    }

    /// Send a short-lived one-time login challenge via SMTP (`dms:25`) or `sendmail`.
    /// NEVER sends the master bootstrap API key over email (Masterplan v2 §5.2 & §6.1).
    pub async fn send_login_challenge_email(&self, recipient: &str) -> Result<(), String> {
        let clean = recipient.trim().to_lowercase();
        if !self.is_allowed_email(&clean) {
            // Silent success prevents email enumeration.
            return Ok(());
        }
        {
            let mut last = self
                .inner
                .last_email_sent
                .lock()
                .map_err(|_| "mail lock poisoned".to_string())?;
            if let Some(prev) = last.get(&clean) {
                if prev.elapsed() < SEND_COOLDOWN {
                    return Err("Please wait a minute before requesting another email.".into());
                }
            }
            last.insert(clean.clone(), Instant::now());
        }

        let challenge = self.issue_email_challenge(&clean)?;
        let message = format!(
            "From: HiveDock <{from}>\r\n\
To: <{to}>\r\n\
Subject: HiveDock Einmal-Login-Challenge\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=UTF-8\r\n\
\r\n\
Hallo,\r\n\
\r\n\
Nutze diese kurzlebige Einmal-Login-Challenge (gueltig fuer {ttl} Minuten) fuer HiveDock ({url}):\r\n\
\r\n\
E-Mail: {to}\r\n\
Challenge: {challenge}\r\n\
\r\n\
Hinweis: Aus Sicherheitsgruenden wird niemals der Master-API-Key per E-Mail versandt.\r\n",
            from = self.inner.smtp_from,
            to = clean,
            ttl = CHALLENGE_TTL_MINS,
            url = self.inner.public_url,
            challenge = challenge,
        );

        if let Some(bin) = &self.inner.sendmail_bin {
            if try_sendmail(bin, &self.inner.smtp_from, &clean, &message)
                .await
                .is_ok()
            {
                eprintln!("[auth] one-time login challenge sent via sendmail to {clean}");
                return Ok(());
            }
        }
        send_smtp(
            &self.inner.smtp_host,
            self.inner.smtp_port,
            &self.inner.smtp_from,
            &clean,
            &message,
        )
        .await?;
        eprintln!(
            "[auth] one-time login challenge sent via SMTP ({}:{}) to {clean}",
            self.inner.smtp_host, self.inner.smtp_port
        );
        Ok(())
    }
}

pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k.trim() == name {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

async fn try_sendmail(bin: &str, from: &str, to: &str, message: &str) -> Result<(), String> {
    let mut child = tokio::process::Command::new(bin)
        .args(["-t", "-oi", "-f", from, to])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn sendmail: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(message.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "sendmail exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

async fn read_smtp_reply(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> Result<u16, String> {
    let mut line = String::new();
    let mut code = 0u16;
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("smtp read: {e}"))?;
        if n == 0 {
            return Err("SMTP connection closed unexpectedly".into());
        }
        if line.len() >= 4 {
            if let Ok(c) = line[..3].parse::<u16>() {
                code = c;
            }
            if line.as_bytes()[3] == b' ' {
                break;
            }
        } else {
            break;
        }
    }
    Ok(code)
}

async fn send_smtp(
    host: &str,
    port: u16,
    from: &str,
    to: &str,
    message: &str,
) -> Result<(), String> {
    let addr = format!("{host}:{port}");
    let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("SMTP connect timeout ({addr})"))?
        .map_err(|e| format!("SMTP connect failed ({addr}): {e}"))?;
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);

    let greet = read_smtp_reply(&mut reader).await?;
    if greet >= 400 {
        return Err(format!("SMTP greeting error: {greet}"));
    }

    for (cmd, expected_max) in [
        ("EHLO hivedock.local\r\n".to_string(), 399u16),
        (format!("MAIL FROM:<{from}>\r\n"), 399),
        (format!("RCPT TO:<{to}>\r\n"), 399),
        ("DATA\r\n".to_string(), 399),
    ] {
        w.write_all(cmd.as_bytes())
            .await
            .map_err(|e| format!("smtp write: {e}"))?;
        let code = read_smtp_reply(&mut reader).await?;
        if code > expected_max {
            return Err(format!("SMTP rejected command ({code}): {}", cmd.trim()));
        }
    }

    let stuffed = message.replace("\r\n.", "\r\n..");
    w.write_all(stuffed.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    if !stuffed.ends_with("\r\n") {
        w.write_all(b"\r\n").await.map_err(|e| e.to_string())?;
    }
    w.write_all(b".\r\n").await.map_err(|e| e.to_string())?;
    let data_code = read_smtp_reply(&mut reader).await?;
    if data_code >= 400 {
        return Err(format!("SMTP DATA rejected: {data_code}"));
    }
    let _ = w.write_all(b"QUIT\r\n").await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn enforces_scopes_read_only_and_project_isolation() {
        let auth = AuthManager::for_test("hd_secret_master_1234", "admin@example.com", "https://hive.test");
        let created = auth
            .create_agent_key(
                CreateAgentKeyInput {
                    agent_id: "codex-1".into(),
                    label: "Codex RO".into(),
                    role: "read_only".into(),
                    scopes: vec!["memory:read".into(), "workspace:read".into()],
                    project_ids: vec!["proj-a".into()],
                    read_only: true,
                    ttl_days: Some(7),
                },
                "admin@example.com",
            )
            .unwrap();

        let mut hdrs = HeaderMap::new();
        hdrs.insert("authorization", HeaderValue::from_str(&format!("Bearer {}", created.api_key)).unwrap());
        hdrs.insert("x-agent-id", HeaderValue::from_static("spoofed-admin"));

        let p = auth.authenticate_principal(&hdrs).expect("agent key valid");
        assert_eq!(p.agent_id.as_deref(), Some("codex-1"), "must never trust X-Agent-ID");
        assert!(authorize(&p, "workspace:read", Some("proj-a")).is_ok());
        assert!(authorize(&p, "workspace:read", Some("proj-b")).is_err());
        assert!(authorize(&p, "workspace:write", Some("proj-a")).is_err());

        assert!(auth.revoke_agent_key(&created.summary.id).unwrap());
        assert!(auth.authenticate_principal(&hdrs).is_none());
    }

    #[test]
    fn email_challenge_is_single_use_and_csrf_enforced() {
        let auth = AuthManager::for_test("hd_secret_master_1234", "admin@example.com", "https://hive.test");
        let chal = auth.issue_email_challenge("admin@example.com").unwrap();
        assert!(!chal.contains("hd_secret_master"));
        let (sess, p) = auth.verify_email_challenge("admin@example.com", &chal).unwrap();
        assert_eq!(p.email.as_deref(), Some("admin@example.com"));
        assert!(auth.verify_email_challenge("admin@example.com", &chal).is_err(), "single-use");

        let mut bad = HeaderMap::new();
        bad.insert("cookie", HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={sess}")).unwrap());
        bad.insert("origin", HeaderValue::from_static("https://evil.example"));
        assert!(auth.check_csrf_origin(&Method::POST, &bad).is_err());

        let mut good = HeaderMap::new();
        good.insert("cookie", HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={sess}")).unwrap());
        good.insert("origin", HeaderValue::from_static("https://hive.test"));
        assert!(auth.check_csrf_origin(&Method::POST, &good).is_ok());
    }

    #[test]
    fn basic_auth_accepts_valid_api_key_and_rejects_wrong_password() {
        use base64::Engine;
        let auth = AuthManager::for_test("hd_secret_master_1234", "admin@example.com", "https://hive.test");
        let good_tok = base64::engine::general_purpose::STANDARD.encode("admin@example.com:hd_secret_master_1234");
        let mut hdrs = HeaderMap::new();
        hdrs.insert("authorization", HeaderValue::from_str(&format!("Basic {good_tok}")).unwrap());
        let p = auth.authenticate_principal(&hdrs).expect("basic auth should succeed");
        assert_eq!(p.email.as_deref(), Some("admin@example.com"));
        assert_eq!(p.auth_method, "basic_api_key");

        let bad_tok = base64::engine::general_purpose::STANDARD.encode("admin@example.com:wrong_key");
        hdrs.insert("authorization", HeaderValue::from_str(&format!("Basic {bad_tok}")).unwrap());
        assert!(auth.authenticate_principal(&hdrs).is_none());
    }
}
