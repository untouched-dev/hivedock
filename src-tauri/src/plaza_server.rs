//! Native self-hosted Hive Plaza HTTP API (`https://plaza.untouched.dev`).
//!
//! Replaces the legacy external `ai-moment.com` service with a local SQLite-backed
//! catalog supporting:
//! - Account registration, login, profile (`GET /api/auth/me`), and logout
//! - Seamless fallback to HiveDock's own `AuthManager` (bootstrap API key, agent keys, cookie)
//! - Card publishing/updating, searching, deletion, likes, favorites, and comments.

use crate::auth::{AuthManager, Principal};
use aes_gcm::aead::rand_core::{OsRng, RngCore};
use axum::extract::{Path as AxumPath, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const MAX_PASSWORD_BYTES: usize = 1024;
const MIN_PASSWORD_BYTES: usize = 8;
const MAX_EMAIL_CHARS: usize = 254;
const MAX_NAME_CHARS: usize = 64;
const MAX_COMMENT_CHARS: usize = 500;
const MAX_CARD_JSON_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct PlazaActor {
    pub id: String,
    pub email: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlazaAuthResponse {
    pub ok: bool,
    pub token: String,
    pub email: String,
    pub name: String,
    pub username: String,
    pub role: String,
}

#[derive(Debug, Clone)]
pub enum PlazaError {
    BadRequest(String),
    Unauthorized(String),
    Forbidden(String),
    NotFound(String),
    Conflict(String),
    Internal(String),
}

impl PlazaError {
    pub fn into_response(self) -> Response {
        let (status, msg) = match self {
            PlazaError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            PlazaError::Unauthorized(m) => (StatusCode::UNAUTHORIZED, m),
            PlazaError::Forbidden(m) => (StatusCode::FORBIDDEN, m),
            PlazaError::NotFound(m) => (StatusCode::NOT_FOUND, m),
            PlazaError::Conflict(m) => (StatusCode::CONFLICT, m),
            PlazaError::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
        };
        (status, Json(json!({ "ok": false, "error": msg, "message": msg }))).into_response()
    }
}

#[derive(Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    pub password: String,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Deserialize)]
pub struct CatalogQuery {
    pub q: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

#[derive(Deserialize)]
pub struct CommentRequest {
    pub content: String,
}

#[derive(Clone)]
pub struct PlazaStore {
    path: PathBuf,
}

impl PlazaStore {
    pub fn default_path() -> Result<PathBuf, String> {
        Ok(crate::app_paths::data_root()?.join("plaza.sqlite3"))
    }

    pub fn open_default() -> Result<Self, PlazaError> {
        let path = Self::default_path().map_err(PlazaError::Internal)?;
        Self::open(&path)
    }

    pub fn open(path: &Path) -> Result<Self, PlazaError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| PlazaError::Internal(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(|e| PlazaError::Internal(e.to_string()))?;
        init_schema(&conn)?;
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    fn conn(&self) -> Result<Connection, PlazaError> {
        let conn = Connection::open(&self.path).map_err(|e| PlazaError::Internal(e.to_string()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(conn)
    }

    pub fn register(
        &self,
        email: &str,
        username: Option<&str>,
        name: Option<&str>,
        password: &str,
        client: Option<&str>,
    ) -> Result<PlazaAuthResponse, PlazaError> {
        let email = email.trim().to_lowercase();
        if email.is_empty() || !email.contains('@') || email.chars().count() > MAX_EMAIL_CHARS {
            return Err(PlazaError::BadRequest("Please enter a valid email address.".into()));
        }
        if password.len() < MIN_PASSWORD_BYTES {
            return Err(PlazaError::BadRequest(format!(
                "Password must be at least {MIN_PASSWORD_BYTES} characters."
            )));
        }
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(PlazaError::BadRequest("Password is too long.".into()));
        }
        let local_part = email.split('@').next().unwrap_or("member");
        let raw_username = username
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(local_part);
        let uname = sanitize_username(raw_username);
        if uname.is_empty() || uname.chars().count() > MAX_NAME_CHARS {
            return Err(PlazaError::BadRequest("Please enter a valid username.".into()));
        }
        let display_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&uname)
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_NAME_CHARS)
            .collect::<String>();
        let user_id = format!("plaza:{}", uuid::Uuid::new_v4());
        let pw_hash = hash_password(password);
        let now = chrono::Utc::now().to_rfc3339();
        let role = "member".to_string();
        let client = client
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("hivedock");

        let conn = self.conn()?;
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM plaza_users WHERE lower(email) = ?1 OR lower(username) = ?2 LIMIT 1",
                params![email, uname.to_lowercase()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        if exists.is_some() {
            return Err(PlazaError::Conflict(
                "An account with this email or username already exists.".into(),
            ));
        }

        conn.execute(
            "INSERT INTO plaza_users (id, email, username, display_name, password_hash, role, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![user_id, email, uname, display_name, pw_hash, role, now],
        )
        .map_err(|e| PlazaError::Internal(e.to_string()))?;

        let token = generate_token();
        let token_hash = sha256_hex(token.as_bytes());
        conn.execute(
            "INSERT INTO plaza_sessions (token_hash, user_id, email, username, display_name, role, client, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![token_hash, user_id, email, uname, display_name, role, client, now],
        )
        .map_err(|e| PlazaError::Internal(e.to_string()))?;

        Ok(PlazaAuthResponse {
            ok: true,
            token,
            email,
            name: display_name,
            username: uname,
            role,
        })
    }

    pub fn login(
        &self,
        identity: &str,
        password: &str,
        client: Option<&str>,
    ) -> Result<PlazaAuthResponse, PlazaError> {
        let identity = identity.trim().to_lowercase();
        if identity.is_empty() || password.is_empty() {
            return Err(PlazaError::Unauthorized("Invalid credentials.".into()));
        }
        let conn = self.conn()?;
        let row: Option<(String, String, String, String, String, String)> = conn
            .query_row(
                "SELECT id, email, username, display_name, password_hash, role
                 FROM plaza_users
                 WHERE lower(email) = ?1 OR lower(username) = ?1
                 LIMIT 1",
                params![identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;

        let Some((user_id, email, username, display_name, pw_hash, role)) = row else {
            return Err(PlazaError::Unauthorized("Invalid credentials.".into()));
        };
        if !verify_password(password, &pw_hash) {
            return Err(PlazaError::Unauthorized("Invalid credentials.".into()));
        }

        let token = generate_token();
        let token_hash = sha256_hex(token.as_bytes());
        let now = chrono::Utc::now().to_rfc3339();
        let client = client
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("hivedock");
        conn.execute(
            "INSERT INTO plaza_sessions (token_hash, user_id, email, username, display_name, role, client, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![token_hash, user_id, email, username, display_name, role, client, now],
        )
        .map_err(|e| PlazaError::Internal(e.to_string()))?;

        Ok(PlazaAuthResponse {
            ok: true,
            token,
            email,
            name: display_name,
            username,
            role,
        })
    }

    pub fn verify_token(&self, token: &str) -> Result<Option<PlazaActor>, PlazaError> {
        let trimmed = token.trim();
        if !trimmed.starts_with("hdp_") {
            return Ok(None);
        }
        let token_hash = sha256_hex(trimmed.as_bytes());
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT user_id, email, username, display_name, role
                 FROM plaza_sessions WHERE token_hash = ?1 LIMIT 1",
                params![token_hash],
                |r| {
                    Ok(PlazaActor {
                        id: r.get(0)?,
                        email: r.get(1)?,
                        username: r.get(2)?,
                        display_name: r.get(3)?,
                        role: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(row)
    }

    pub fn logout_token(&self, token: &str) -> Result<(), PlazaError> {
        let trimmed = token.trim();
        if !trimmed.starts_with("hdp_") {
            return Ok(());
        }
        let token_hash = sha256_hex(trimmed.as_bytes());
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM plaza_sessions WHERE token_hash = ?1",
            params![token_hash],
        )
        .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(())
    }

    pub fn list_cards(
        &self,
        actor: &PlazaActor,
        query: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Value, PlazaError> {
        let limit = limit.clamp(1, 50) as i64;
        let offset = offset.min(1_000_000) as i64;
        let pattern = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_lowercase()));

        let conn = self.conn()?;
        let total: i64 = match &pattern {
            Some(pat) => conn
                .query_row(
                    "SELECT COUNT(*) FROM plaza_cards
                     WHERE lower(id) LIKE ?1 OR lower(title) LIKE ?1
                        OR lower(summary) LIKE ?1 OR lower(author_name) LIKE ?1",
                    params![pat],
                    |r| r.get(0),
                )
                .map_err(|e| PlazaError::Internal(e.to_string()))?,
            None => conn
                .query_row("SELECT COUNT(*) FROM plaza_cards", [], |r| r.get(0))
                .map_err(|e| PlazaError::Internal(e.to_string()))?,
        };

        let sql = if pattern.is_some() {
            "SELECT c.id, c.title, c.summary, c.author_name, c.version, c.content_sha256,
                    c.created_at, c.updated_at, c.card_json,
                    (SELECT COUNT(*) FROM plaza_likes l WHERE l.card_id = c.id),
                    (SELECT COUNT(*) FROM plaza_favorites f WHERE f.card_id = c.id),
                    (SELECT COUNT(*) FROM plaza_comments m WHERE m.card_id = c.id),
                    EXISTS(SELECT 1 FROM plaza_likes l WHERE l.card_id = c.id AND l.user_id = ?1),
                    EXISTS(SELECT 1 FROM plaza_favorites f WHERE f.card_id = c.id AND f.user_id = ?1)
             FROM plaza_cards c
             WHERE lower(c.id) LIKE ?2 OR lower(c.title) LIKE ?2
                OR lower(c.summary) LIKE ?2 OR lower(c.author_name) LIKE ?2
             ORDER BY c.updated_at DESC
             LIMIT ?3 OFFSET ?4"
        } else {
            "SELECT c.id, c.title, c.summary, c.author_name, c.version, c.content_sha256,
                    c.created_at, c.updated_at, c.card_json,
                    (SELECT COUNT(*) FROM plaza_likes l WHERE l.card_id = c.id),
                    (SELECT COUNT(*) FROM plaza_favorites f WHERE f.card_id = c.id),
                    (SELECT COUNT(*) FROM plaza_comments m WHERE m.card_id = c.id),
                    EXISTS(SELECT 1 FROM plaza_likes l WHERE l.card_id = c.id AND l.user_id = ?1),
                    EXISTS(SELECT 1 FROM plaza_favorites f WHERE f.card_id = c.id AND f.user_id = ?1)
             FROM plaza_cards c
             ORDER BY c.updated_at DESC
             LIMIT ?2 OFFSET ?3"
        };

        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        let mapper = |r: &rusqlite::Row<'_>| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "title": r.get::<_, String>(1)?,
                "summary": r.get::<_, String>(2)?,
                "author_name": r.get::<_, String>(3)?,
                "version": r.get::<_, i64>(4)?,
                "content_sha256": r.get::<_, String>(5)?,
                "created_at": r.get::<_, String>(6)?,
                "updated_at": r.get::<_, String>(7)?,
                "card_json": r.get::<_, String>(8)?,
                "likes": r.get::<_, i64>(9)?,
                "favorites": r.get::<_, i64>(10)?,
                "comments": r.get::<_, i64>(11)?,
                "liked": r.get::<_, i64>(12)? != 0,
                "favorited": r.get::<_, i64>(13)? != 0,
            }))
        };
        let items: Vec<Value> = match &pattern {
            Some(pat) => stmt
                .query_map(params![actor.id, pat, limit, offset], mapper)
                .map_err(|e| PlazaError::Internal(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| PlazaError::Internal(e.to_string()))?,
            None => stmt
                .query_map(params![actor.id, limit, offset], mapper)
                .map_err(|e| PlazaError::Internal(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| PlazaError::Internal(e.to_string()))?,
        };

        Ok(json!({ "items": items, "total": total }))
    }

    pub fn publish_card(&self, actor: &PlazaActor, card: &Value) -> Result<Value, PlazaError> {
        let id = card
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !valid_card_id(id) {
            return Err(PlazaError::BadRequest("Invalid card id.".into()));
        }
        let title = card
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if title.is_empty() {
            return Err(PlazaError::BadRequest("Card title is required.".into()));
        }
        let version = card.get("version").and_then(Value::as_i64).unwrap_or(1);
        if version < 1 {
            return Err(PlazaError::BadRequest("Card version must be >= 1.".into()));
        }
        let summary = card
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let author_name = card
            .get("author")
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&actor.display_name);
        let card_json = serde_json::to_string(card)
            .map_err(|e| PlazaError::BadRequest(format!("Invalid card JSON: {e}")))?;
        if card_json.len() > MAX_CARD_JSON_BYTES {
            return Err(PlazaError::BadRequest("Card exceeds 256 KB limit.".into()));
        }
        let sha256 = sha256_hex(card_json.as_bytes());
        let now = chrono::Utc::now().to_rfc3339();

        let conn = self.conn()?;
        let existing_author: Option<String> = conn
            .query_row(
                "SELECT author_id FROM plaza_cards WHERE id = ?1 LIMIT 1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;

        let status = if let Some(owner) = existing_author {
            if owner != actor.id && actor.role != "admin" {
                return Err(PlazaError::Forbidden(
                    "Only the card author or an admin can update this card.".into(),
                ));
            }
            conn.execute(
                "UPDATE plaza_cards
                 SET author_name = ?2, title = ?3, summary = ?4, version = ?5,
                     content_sha256 = ?6, card_json = ?7, updated_at = ?8
                 WHERE id = ?1",
                params![id, author_name, title, summary, version, sha256, card_json, now],
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
            "updated"
        } else {
            conn.execute(
                "INSERT INTO plaza_cards
                 (id, author_id, author_name, title, summary, version, content_sha256, card_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                params![id, actor.id, author_name, title, summary, version, sha256, card_json, now],
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
            "published"
        };

        Ok(json!({ "status": status, "id": id, "content_sha256": sha256 }))
    }

    pub fn delete_card(&self, actor: &PlazaActor, card_id: &str) -> Result<Value, PlazaError> {
        let card_id = card_id.trim();
        if !valid_card_id(card_id) {
            return Err(PlazaError::BadRequest("Invalid card id.".into()));
        }
        let conn = self.conn()?;
        let owner: Option<String> = conn
            .query_row(
                "SELECT author_id FROM plaza_cards WHERE id = ?1 LIMIT 1",
                params![card_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        let Some(owner) = owner else {
            return Err(PlazaError::NotFound("Card not found.".into()));
        };
        if owner != actor.id && actor.role != "admin" {
            return Err(PlazaError::Forbidden(
                "Only the card author or an admin can delete this card.".into(),
            ));
        }
        conn.execute("DELETE FROM plaza_likes WHERE card_id = ?1", params![card_id])
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        conn.execute("DELETE FROM plaza_favorites WHERE card_id = ?1", params![card_id])
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        conn.execute("DELETE FROM plaza_comments WHERE card_id = ?1", params![card_id])
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        conn.execute("DELETE FROM plaza_cards WHERE id = ?1", params![card_id])
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(json!({ "status": "deleted", "id": card_id }))
    }

    pub fn set_like(
        &self,
        actor: &PlazaActor,
        card_id: &str,
        liked: bool,
    ) -> Result<Value, PlazaError> {
        let card_id = card_id.trim();
        if !valid_card_id(card_id) {
            return Err(PlazaError::BadRequest("Invalid card id.".into()));
        }
        let conn = self.conn()?;
        ensure_card_exists(&conn, card_id)?;
        if liked {
            let now = chrono::Utc::now().to_rfc3339();
            conn.execute(
                "INSERT OR IGNORE INTO plaza_likes (card_id, user_id, created_at) VALUES (?1, ?2, ?3)",
                params![card_id, actor.id, now],
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        } else {
            conn.execute(
                "DELETE FROM plaza_likes WHERE card_id = ?1 AND user_id = ?2",
                params![card_id, actor.id],
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        }
        let likes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM plaza_likes WHERE card_id = ?1",
                params![card_id],
                |r| r.get(0),
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(json!({ "likes": likes, "liked": liked }))
    }

    pub fn set_favorite(
        &self,
        actor: &PlazaActor,
        card_id: &str,
        favorited: bool,
    ) -> Result<Value, PlazaError> {
        let card_id = card_id.trim();
        if !valid_card_id(card_id) {
            return Err(PlazaError::BadRequest("Invalid card id.".into()));
        }
        let conn = self.conn()?;
        ensure_card_exists(&conn, card_id)?;
        if favorited {
            let now = chrono::Utc::now().to_rfc3339();
            conn.execute(
                "INSERT OR IGNORE INTO plaza_favorites (card_id, user_id, created_at) VALUES (?1, ?2, ?3)",
                params![card_id, actor.id, now],
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        } else {
            conn.execute(
                "DELETE FROM plaza_favorites WHERE card_id = ?1 AND user_id = ?2",
                params![card_id, actor.id],
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        }
        let favorites: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM plaza_favorites WHERE card_id = ?1",
                params![card_id],
                |r| r.get(0),
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(json!({ "favorites": favorites, "favorited": favorited }))
    }

    pub fn list_comments(&self, actor: &PlazaActor, card_id: &str) -> Result<Value, PlazaError> {
        let card_id = card_id.trim();
        if !valid_card_id(card_id) {
            return Err(PlazaError::BadRequest("Invalid card id.".into()));
        }
        let conn = self.conn()?;
        ensure_card_exists(&conn, card_id)?;
        let mut stmt = conn
            .prepare(
                "SELECT id, author_id, author_name, content, created_at
                 FROM plaza_comments WHERE card_id = ?1 ORDER BY id ASC",
            )
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        let comments = stmt
            .query_map(params![card_id], |r| {
                let author_id: String = r.get(1)?;
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "author_name": r.get::<_, String>(2)?,
                    "content": r.get::<_, String>(3)?,
                    "created_at": r.get::<_, String>(4)?,
                    "mine": author_id == actor.id || actor.role == "admin",
                }))
            })
            .map_err(|e| PlazaError::Internal(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(json!({ "comments": comments }))
    }

    pub fn add_comment(
        &self,
        actor: &PlazaActor,
        card_id: &str,
        content: &str,
    ) -> Result<Value, PlazaError> {
        let card_id = card_id.trim();
        if !valid_card_id(card_id) {
            return Err(PlazaError::BadRequest("Invalid card id.".into()));
        }
        let content = content.trim();
        if content.is_empty() {
            return Err(PlazaError::BadRequest("Comment cannot be empty.".into()));
        }
        if content.chars().count() > MAX_COMMENT_CHARS {
            return Err(PlazaError::BadRequest(format!(
                "Comment must be at most {MAX_COMMENT_CHARS} characters."
            )));
        }
        let conn = self.conn()?;
        ensure_card_exists(&conn, card_id)?;
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO plaza_comments (card_id, author_id, author_name, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![card_id, actor.id, actor.display_name, content, now],
        )
        .map_err(|e| PlazaError::Internal(e.to_string()))?;
        let id = conn.last_insert_rowid();
        Ok(json!({
            "comment": {
                "id": id,
                "author_name": actor.display_name,
                "content": content,
                "created_at": now,
                "mine": true,
            }
        }))
    }

    pub fn delete_comment(
        &self,
        actor: &PlazaActor,
        card_id: &str,
        comment_id: i64,
    ) -> Result<Value, PlazaError> {
        let card_id = card_id.trim();
        if !valid_card_id(card_id) || comment_id <= 0 {
            return Err(PlazaError::BadRequest("Invalid comment parameters.".into()));
        }
        let conn = self.conn()?;
        let owner: Option<String> = conn
            .query_row(
                "SELECT author_id FROM plaza_comments WHERE id = ?1 AND card_id = ?2 LIMIT 1",
                params![comment_id, card_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| PlazaError::Internal(e.to_string()))?;
        let Some(owner) = owner else {
            return Err(PlazaError::NotFound("Comment not found.".into()));
        };
        if owner != actor.id && actor.role != "admin" {
            return Err(PlazaError::Forbidden(
                "Only the comment author or an admin can delete this comment.".into(),
            ));
        }
        conn.execute(
            "DELETE FROM plaza_comments WHERE id = ?1 AND card_id = ?2",
            params![comment_id, card_id],
        )
        .map_err(|e| PlazaError::Internal(e.to_string()))?;
        Ok(json!({ "ok": true }))
    }
}

fn init_schema(conn: &Connection) -> Result<(), PlazaError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS plaza_users (
            id TEXT PRIMARY KEY,
            email TEXT UNIQUE NOT NULL,
            username TEXT UNIQUE NOT NULL,
            display_name TEXT NOT NULL,
            password_hash TEXT NOT NULL,
            role TEXT NOT NULL DEFAULT 'member',
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS plaza_sessions (
            token_hash TEXT PRIMARY KEY,
            user_id TEXT NOT NULL,
            email TEXT NOT NULL,
            username TEXT NOT NULL,
            display_name TEXT NOT NULL,
            role TEXT NOT NULL,
            client TEXT NOT NULL DEFAULT 'hivedock',
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS plaza_cards (
            id TEXT PRIMARY KEY,
            author_id TEXT NOT NULL,
            author_name TEXT NOT NULL,
            title TEXT NOT NULL,
            summary TEXT NOT NULL,
            version INTEGER NOT NULL,
            content_sha256 TEXT NOT NULL,
            card_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS plaza_likes (
            card_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (card_id, user_id)
        );
        CREATE TABLE IF NOT EXISTS plaza_favorites (
            card_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (card_id, user_id)
        );
        CREATE TABLE IF NOT EXISTS plaza_comments (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            card_id TEXT NOT NULL,
            author_id TEXT NOT NULL,
            author_name TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_plaza_cards_updated ON plaza_cards(updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_plaza_comments_card ON plaza_comments(card_id, id);",
    )
    .map_err(|e| PlazaError::Internal(e.to_string()))
}

fn ensure_card_exists(conn: &Connection, card_id: &str) -> Result<(), PlazaError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM plaza_cards WHERE id = ?1 LIMIT 1",
            params![card_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| PlazaError::Internal(e.to_string()))?;
    if exists.is_none() {
        return Err(PlazaError::NotFound("Card not found.".into()));
    }
    Ok(())
}

pub fn valid_card_id(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
}

fn sanitize_username(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .take(MAX_NAME_CHARS)
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn generate_token() -> String {
    let mut buf = [0u8; 24];
    OsRng.fill_bytes(&mut buf);
    format!("hdp_{}", hex::encode(buf))
}

fn hash_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let salt_hex = hex::encode(salt);
    let mut hasher = Sha256::new();
    hasher.update(salt_hex.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    format!("{salt_hex}:{}", hex::encode(hasher.finalize()))
}

fn verify_password(password: &str, stored: &str) -> bool {
    let Some((salt_hex, expected_hex)) = stored.split_once(':') else {
        return false;
    };
    let mut hasher = Sha256::new();
    hasher.update(salt_hex.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    let actual_hex = hex::encode(hasher.finalize());
    constant_time_eq(actual_hex.as_bytes(), expected_hex.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ")?.trim();
    (!token.is_empty()).then(|| token.to_string())
}

pub fn actor_from_principal(principal: &Principal) -> PlazaActor {
    let email = principal
        .email
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "admin@hive.untouched.dev".into());
    let username = email
        .split('@')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("admin")
        .to_string();
    let display_name = principal
        .agent_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| username.clone());
    PlazaActor {
        id: principal.id.clone(),
        email,
        username,
        display_name,
        role: principal.role.as_str().to_string(),
    }
}

pub fn authenticate_actor(headers: &HeaderMap, auth: &AuthManager) -> Result<PlazaActor, PlazaError> {
    if let Some(tok) = extract_bearer_token(headers) {
        if tok.starts_with("hdp_") {
            let store = PlazaStore::open_default()?;
            if let Some(actor) = store.verify_token(&tok)? {
                return Ok(actor);
            }
            return Err(PlazaError::Unauthorized("Invalid or expired Plaza session.".into()));
        }
    }
    if let Some(principal) = auth.authenticate_principal(headers) {
        return Ok(actor_from_principal(&principal));
    }
    Err(PlazaError::Unauthorized("Authentication required.".into()))
}

pub fn login_user(
    identity: &str,
    password: &str,
    client: Option<&str>,
) -> Result<PlazaAuthResponse, PlazaError> {
    PlazaStore::open_default()?.login(identity, password, client)
}

pub fn logout_bearer(headers: &HeaderMap) {
    if let Some(tok) = extract_bearer_token(headers) {
        if tok.starts_with("hdp_") {
            if let Ok(store) = PlazaStore::open_default() {
                let _ = store.logout_token(&tok);
            }
        }
    }
}

// ── Axum HTTP handlers ───────────────────────────────────────────────────────

pub async fn http_register(Json(req): Json<RegisterRequest>) -> Response {
    match PlazaStore::open_default().and_then(|s| {
        s.register(
            &req.email,
            req.username.as_deref(),
            req.name.as_deref(),
            &req.password,
            req.client.as_deref(),
        )
    }) {
        Ok(res) => (StatusCode::CREATED, Json(res)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_me(headers: HeaderMap, auth: &AuthManager) -> Response {
    match authenticate_actor(&headers, auth) {
        Ok(actor) => (
            StatusCode::OK,
            Json(json!({
                "email": actor.email,
                "name": actor.display_name,
                "username": actor.username,
                "role": actor.role,
            })),
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_list_cards(
    headers: HeaderMap,
    auth: &AuthManager,
    Query(q): Query<CatalogQuery>,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let limit = q.limit.unwrap_or(20);
    let offset = q.offset.unwrap_or(0);
    match PlazaStore::open_default().and_then(|s| s.list_cards(&actor, q.q.as_deref(), limit, offset)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_publish_card(
    headers: HeaderMap,
    auth: &AuthManager,
    Json(card): Json<Value>,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.publish_card(&actor, &card)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_delete_card(
    headers: HeaderMap,
    auth: &AuthManager,
    AxumPath(card_id): AxumPath<String>,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.delete_card(&actor, &card_id)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_set_like(
    headers: HeaderMap,
    auth: &AuthManager,
    AxumPath(card_id): AxumPath<String>,
    liked: bool,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.set_like(&actor, &card_id, liked)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_set_favorite(
    headers: HeaderMap,
    auth: &AuthManager,
    AxumPath(card_id): AxumPath<String>,
    favorited: bool,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.set_favorite(&actor, &card_id, favorited)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_list_comments(
    headers: HeaderMap,
    auth: &AuthManager,
    AxumPath(card_id): AxumPath<String>,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.list_comments(&actor, &card_id)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_add_comment(
    headers: HeaderMap,
    auth: &AuthManager,
    AxumPath(card_id): AxumPath<String>,
    Json(req): Json<CommentRequest>,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.add_comment(&actor, &card_id, &req.content)) {
        Ok(body) => (StatusCode::CREATED, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn http_delete_comment(
    headers: HeaderMap,
    auth: &AuthManager,
    AxumPath((card_id, comment_id)): AxumPath<(String, i64)>,
) -> Response {
    let actor = match authenticate_actor(&headers, auth) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    match PlazaStore::open_default().and_then(|s| s.delete_comment(&actor, &card_id, comment_id)) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (tempfile::TempDir, PlazaStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = PlazaStore::open(&dir.path().join("plaza.sqlite3")).unwrap();
        (dir, store)
    }

    #[test]
    fn register_login_verify_and_logout_roundtrip() {
        let (_dir, store) = temp_store();
        let reg = store
            .register("Alice@Example.com", Some("alice"), Some("Alice"), "strong-pass-123", Some("hivedock"))
            .unwrap();
        assert!(reg.token.starts_with("hdp_"));
        assert_eq!(reg.email, "alice@example.com");

        assert!(matches!(
            store.register("alice@example.com", Some("alice2"), None, "strong-pass-123", None),
            Err(PlazaError::Conflict(_))
        ));

        let login = store.login("alice", "strong-pass-123", None).unwrap();
        let actor = store.verify_token(&login.token).unwrap().unwrap();
        assert_eq!(actor.username, "alice");
        assert_eq!(actor.display_name, "Alice");

        assert!(store.login("alice", "wrong-password", None).is_err());
        store.logout_token(&login.token).unwrap();
        assert!(store.verify_token(&login.token).unwrap().is_none());
    }

    #[test]
    fn cards_likes_favorites_comments_and_ownership() {
        let (_dir, store) = temp_store();
        let alice_res = store
            .register("alice@example.com", Some("alice"), None, "strong-pass-123", None)
            .unwrap();
        let alice = store.verify_token(&alice_res.token).unwrap().unwrap();
        let bob_res = store
            .register("bob@example.com", Some("bob"), None, "strong-pass-456", None)
            .unwrap();
        let bob = store.verify_token(&bob_res.token).unwrap().unwrap();

        let card = json!({
            "schema": "hivedock.plaza.card/v1",
            "id": "rust-tips-01",
            "version": 1,
            "kind": "document",
            "title": "Rust Tips",
            "summary": "Practical Rust patterns",
            "author": { "name": "Alice" },
            "items": []
        });
        let pub_res = store.publish_card(&alice, &card).unwrap();
        assert_eq!(pub_res["status"], "published");

        // Bob cannot overwrite or delete Alice's card
        assert!(matches!(store.publish_card(&bob, &card), Err(PlazaError::Forbidden(_))));
        assert!(matches!(store.delete_card(&bob, "rust-tips-01"), Err(PlazaError::Forbidden(_))));

        // Update by owner
        let mut updated = card.clone();
        updated["version"] = json!(2);
        assert_eq!(store.publish_card(&alice, &updated).unwrap()["status"], "updated");

        // Like & favorite
        assert_eq!(store.set_like(&bob, "rust-tips-01", true).unwrap()["likes"], 1);
        assert_eq!(store.set_favorite(&bob, "rust-tips-01", true).unwrap()["favorites"], 1);

        // Comment create, list, forbidden delete, owner delete
        let added = store.add_comment(&bob, "rust-tips-01", "Great card!").unwrap();
        let cid = added["comment"]["id"].as_i64().unwrap();
        let list = store.list_comments(&alice, "rust-tips-01").unwrap();
        assert_eq!(list["comments"].as_array().unwrap().len(), 1);
        assert_eq!(list["comments"][0]["mine"], false);
        assert!(matches!(store.delete_comment(&alice, "rust-tips-01", cid), Err(PlazaError::Forbidden(_))));

        // Catalog search sees counts and user flags
        let catalog = store.list_cards(&bob, Some("rust"), 20, 0).unwrap();
        assert_eq!(catalog["total"], 1);
        let item = &catalog["items"][0];
        assert_eq!(item["version"], 2);
        assert_eq!(item["likes"], 1);
        assert_eq!(item["favorites"], 1);
        assert_eq!(item["comments"], 1);
        assert_eq!(item["liked"], true);
        assert_eq!(item["favorited"], true);

        store.delete_comment(&bob, "rust-tips-01", cid).unwrap();
        assert_eq!(store.set_like(&bob, "rust-tips-01", false).unwrap()["likes"], 0);
        assert_eq!(store.set_favorite(&bob, "rust-tips-01", false).unwrap()["favorites"], 0);
        assert_eq!(store.delete_card(&alice, "rust-tips-01").unwrap()["status"], "deleted");
        assert_eq!(store.list_cards(&alice, None, 20, 0).unwrap()["total"], 0);
    }
}
