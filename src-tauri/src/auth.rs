//! Server-mode Authentication (Email + API Key + Session Cookies + SMTP/sendmail).
//!
//! Designed for server-hosted deployments behind Traefik/HTTPS:
//! - Reads the master API key from `HIVEDOCK_API_KEY_FILE` (recommended: Docker
//!   secret mounted from `/srv/workspace/secrets/hivedock/api_key`) or
//!   `HIVEDOCK_API_KEY`.
//! - Validates allowed email(s) from `HIVEDOCK_ADMIN_EMAIL` (comma-separated,
//!   e.g. `bkg@eysho.info`).
//! - Issues opaque `HttpOnly; SameSite=Lax` session cookies on login.
//! - Supports `Authorization: Bearer <api_key_or_session>` and `X-API-Key` for
//!   programmatic/agent clients.
//! - Sends the API key to an allowed email address on request via local SMTP
//!   (`HIVEDOCK_SMTP_HOST:HIVEDOCK_SMTP_PORT`, e.g. `dms:25`) or `sendmail`.
//! - Never logs or returns the API key over HTTP.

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
const SEND_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct AuthManager {
    inner: Arc<AuthInner>,
}

struct AuthInner {
    enabled: bool,
    api_key: String,
    allowed_emails: Vec<String>,
    smtp_host: String,
    smtp_port: u16,
    smtp_from: String,
    sendmail_bin: Option<String>,
    public_url: String,
    cookie_secure: bool,
    sessions: Mutex<HashMap<String, SessionEntry>>,
    last_email_sent: Mutex<Option<Instant>>,
}

#[derive(Clone)]
struct SessionEntry {
    email: String,
    expires_at: i64,
}

#[derive(Serialize)]
pub struct AuthStatus {
    pub required: bool,
    pub authenticated: bool,
    pub email: Option<String>,
    pub mail_configured: bool,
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
    format!("{prefix}{}", uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string())
}

fn read_secret_file(path: &str) -> Option<String> {
    let p = Path::new(path);
    if !p.is_file() {
        return None;
    }
    fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

impl AuthManager {
    pub fn from_env() -> Self {
        let key_file = std::env::var("HIVEDOCK_API_KEY_FILE").ok();
        let env_key = std::env::var("HIVEDOCK_API_KEY").ok().filter(|s| !s.trim().is_empty());
        let file_key = key_file.as_deref().and_then(read_secret_file);

        let api_key = file_key.or(env_key).unwrap_or_default();
        let explicit_enabled = std::env::var("HIVEDOCK_AUTH_ENABLED")
            .ok()
            .map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"));

        let enabled = explicit_enabled.unwrap_or(!api_key.is_empty());
        let final_key = if enabled && api_key.is_empty() {
            // Auto-generate under config_root/secrets/api_key if enabled without explicit secret.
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
                    eprintln!("[auth] generated API key secret at {}", sec_file.display());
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
                "[auth] enabled for {} email(s); mail transport smtp={smtp_host}:{smtp_port} sendmail={}",
                allowed_emails.len(),
                sendmail_bin.as_deref().unwrap_or("none")
            );
        } else {
            eprintln!("[auth] disabled (set HIVEDOCK_API_KEY_FILE or HIVEDOCK_AUTH_ENABLED=true to enable)");
        }

        Self {
            inner: Arc::new(AuthInner {
                enabled,
                api_key: final_key,
                allowed_emails,
                smtp_host,
                smtp_port,
                smtp_from,
                sendmail_bin,
                public_url,
                cookie_secure,
                sessions: Mutex::new(HashMap::new()),
                last_email_sent: Mutex::new(None),
            }),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.enabled
    }

    pub fn cookie_secure(&self) -> bool {
        self.inner.cookie_secure
    }

    pub fn is_allowed_email(&self, email: &str) -> bool {
        let lower = email.trim().to_lowercase();
        self.inner.allowed_emails.iter().any(|e| e == &lower)
    }

    pub fn verify_api_key(&self, candidate: &str) -> bool {
        !self.inner.api_key.is_empty() && constant_time_eq(candidate.trim().as_bytes(), self.inner.api_key.as_bytes())
    }

    pub fn login(&self, email: &str, api_key: &str) -> Result<(String, String), String> {
        let clean_email = email.trim().to_lowercase();
        if !self.is_allowed_email(&clean_email) || !self.verify_api_key(api_key) {
            return Err("Invalid email or API key".into());
        }
        let token = random_token("hds_");
        let expires_at = (Utc::now() + ChronoDuration::hours(SESSION_TTL_HOURS)).timestamp();
        let mut sessions = self.inner.sessions.lock().map_err(|_| "session lock poisoned".to_string())?;
        // Prune expired entries opportunistically.
        let now = Utc::now().timestamp();
        sessions.retain(|_, v| v.expires_at > now);
        sessions.insert(
            token.clone(),
            SessionEntry {
                email: clean_email.clone(),
                expires_at,
            },
        );
        Ok((token, clean_email))
    }

    pub fn logout(&self, token: &str) {
        if let Ok(mut sessions) = self.inner.sessions.lock() {
            sessions.remove(token);
        }
    }

    pub fn check_session_token(&self, token: &str) -> Option<String> {
        let mut sessions = self.inner.sessions.lock().ok()?;
        let now = Utc::now().timestamp();
        if let Some(entry) = sessions.get(token) {
            if entry.expires_at > now {
                return Some(entry.email.clone());
            }
            sessions.remove(token);
        }
        None
    }

    pub fn authenticate_headers(&self, headers: &axum::http::HeaderMap) -> Option<String> {
        if !self.inner.enabled {
            return Some("local".into());
        }
        // 1. Authorization: Bearer <token-or-api-key>
        if let Some(auth) = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
            if let Some(tok) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) {
                let tok = tok.trim();
                if self.verify_api_key(tok) {
                    return self.inner.allowed_emails.first().cloned().or_else(|| Some("api".into()));
                }
                if let Some(email) = self.check_session_token(tok) {
                    return Some(email);
                }
            }
        }
        // 2. X-API-Key header
        if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
            if self.verify_api_key(key) {
                return self.inner.allowed_emails.first().cloned().or_else(|| Some("api".into()));
            }
        }
        // 3. Session cookie
        if let Some(tok) = extract_cookie(headers, SESSION_COOKIE_NAME) {
            if let Some(email) = self.check_session_token(&tok) {
                return Some(email);
            }
        }
        None
    }

    pub fn status(&self, headers: &axum::http::HeaderMap) -> AuthStatus {
        let email = self.authenticate_headers(headers);
        AuthStatus {
            required: self.inner.enabled,
            authenticated: !self.inner.enabled || email.is_some(),
            email: if self.inner.enabled { email } else { None },
            mail_configured: !self.inner.smtp_host.is_empty() || self.inner.sendmail_bin.is_some(),
        }
    }

    pub async fn send_login_key_email(&self, recipient: &str) -> Result<(), String> {
        let clean = recipient.trim().to_lowercase();
        if !self.is_allowed_email(&clean) {
            // Silent success prevents email enumeration.
            return Ok(());
        }
        // Rate limit email sends (1 per 60s).
        {
            let mut last = self.inner.last_email_sent.lock().map_err(|_| "mail lock poisoned".to_string())?;
            if let Some(prev) = *last {
                if prev.elapsed() < SEND_COOLDOWN {
                    return Err("Please wait a minute before requesting another email.".into());
                }
            }
            *last = Some(Instant::now());
        }

        let subject = "HiveDock WebUI Login API Key";
        let message = format!(
            "From: HiveDock <{from}>\r\n\
To: <{to}>\r\n\
Subject: {subject}\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=UTF-8\r\n\
\r\n\
Hello,\r\n\
\r\n\
Use the following API key to sign in to HiveDock WebUI ({url}):\r\n\
\r\n\
Email: {to}\r\n\
API Key: {key}\r\n\
\r\n\
Keep this key private. It is also stored securely on the server under secrets/.\r\n",
            from = self.inner.smtp_from,
            to = clean,
            subject = subject,
            url = self.inner.public_url,
            key = self.inner.api_key,
        );

        // Try local sendmail binary first if explicitly present, otherwise SMTP (dms:25).
        if let Some(bin) = &self.inner.sendmail_bin {
            if try_sendmail(bin, &self.inner.smtp_from, &clean, &message).await.is_ok() {
                eprintln!("[auth] login API key sent via sendmail to {clean}");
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
        eprintln!("[auth] login API key sent via SMTP ({}:{}) to {clean}", self.inner.smtp_host, self.inner.smtp_port);
        Ok(())
    }
}

pub fn extract_cookie(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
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
        stdin.write_all(message.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("sendmail exited {}: {}", out.status, String::from_utf8_lossy(&out.stderr)))
    }
}

async fn read_smtp_reply(reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Result<u16, String> {
    let mut line = String::new();
    let mut code = 0u16;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await.map_err(|e| format!("smtp read: {e}"))?;
        if n == 0 {
            return Err("SMTP connection closed unexpectedly".into());
        }
        if line.len() >= 4 {
            if let Ok(c) = line[..3].parse::<u16>() {
                code = c;
            }
            // Multi-line replies have '-' at index 3; final line has ' '.
            if line.as_bytes()[3] == b' ' {
                break;
            }
        } else {
            break;
        }
    }
    Ok(code)
}

async fn send_smtp(host: &str, port: u16, from: &str, to: &str, message: &str) -> Result<(), String> {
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
        w.write_all(cmd.as_bytes()).await.map_err(|e| format!("smtp write: {e}"))?;
        let code = read_smtp_reply(&mut reader).await?;
        if code > expected_max {
            return Err(format!("SMTP rejected command ({code}): {}", cmd.trim()));
        }
    }

    // Dot-stuff body lines per RFC 5321.
    let stuffed = message.replace("\r\n.", "\r\n..");
    w.write_all(stuffed.as_bytes()).await.map_err(|e| e.to_string())?;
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
