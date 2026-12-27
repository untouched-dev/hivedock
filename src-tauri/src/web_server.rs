//! Native Axum HTTP + SSE + Streamable-HTTP MCP server for HiveDock (`mango`).
//!
//! Security & platform contract (Masterplan v2 §5 & §6):
//! - Public: `GET /api/health`, `GET /api/auth/status`, `POST /api/auth/login`,
//!   `POST /api/auth/logout`, `POST /api/auth/email-challenge`,
//!   `POST /api/auth/verify-challenge`, `POST /api/auth/send-key` (challenge alias).
//! - Authenticated (Cookie + CSRF/Origin, Bearer agent/bootstrap key, or X-API-Key):
//!   all `/api/*` and `/mcp` endpoints, injecting verified `Principal`.
//! - `GET /api/ready` & `GET /api/openapi.json`.
//! - `GET /api/events` — durable cursor-based SSE replay + live stream.
//! - `POST|GET|DELETE /mcp` — Streamable-HTTP MCP (revision `2025-03-26`).
//! - Typed `/api/v1/*` routes sharing the exact same AuthZ/Audit policy layer.

use crate::agora::{AgoraHub, PgInt};
use crate::auth::{
    self, AuthManager, CreateAgentKeyInput, Principal, SendKeyRequest,
    VerifyChallengeRequest, SESSION_COOKIE_NAME,
};
use crate::doctor;
use crate::events;
use crate::hub_mcp;
use crate::jobs;
use crate::openapi;
use crate::plaza_server;
use crate::skillcorpus;
use crate::web_dispatch;
use crate::web_runtime::{AppHandle, ServerEvent};
use crate::webdav;
use crate::workflows;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Extension, Json, Router};
use futures_util::stream::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

pub const DEFAULT_WEB_HOST: &str = "127.0.0.1";
pub const DEFAULT_WEB_PORT: u16 = 8080;

#[derive(Clone)]
struct ServerState {
    app: AppHandle,
    auth: AuthManager,
}

#[derive(Deserialize)]
struct FsListRequest {
    path: Option<String>,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default)]
    directories_only: bool,
    #[serde(default)]
    extensions: Vec<String>,
}

#[derive(Serialize)]
struct FsEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
}

#[derive(Serialize)]
struct FsListResponse {
    current_path: String,
    parent_path: Option<String>,
    home_path: Option<String>,
    roots: Vec<String>,
    entries: Vec<FsEntry>,
}

#[derive(Deserialize)]
struct FsMkdirRequest {
    parent: String,
    name: String,
}

#[derive(Deserialize)]
struct FsDownloadQuery {
    path: String,
}

#[derive(Deserialize)]
struct EventsQuery {
    after_seq: Option<i64>,
}

#[derive(Deserialize)]
struct CorpusSearchParams {
    q: Option<String>,
    category: Option<String>,
    source: Option<String>,
    license_tier: Option<String>,
    min_quality: Option<f64>,
    limit: Option<usize>,
    offset: Option<usize>,
    include_body: Option<bool>,
}

#[derive(Deserialize)]
struct ExportParams {
    green_only: Option<bool>,
}

fn resolve_dist_dir(explicit: Option<&str>) -> PathBuf {
    if let Some(dir) = explicit.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(dir);
    }
    if let Ok(env_dir) = std::env::var("HIVEDOCK_DIST") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    let candidates = [
        PathBuf::from("frontend/dist"),
        PathBuf::from("../frontend/dist"),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("frontend/dist")))
            .unwrap_or_default(),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("dist")))
            .unwrap_or_default(),
    ];
    for c in candidates {
        if c.join("index.html").is_file() {
            return c;
        }
    }
    PathBuf::from("frontend/dist")
}

fn allowed_fs_roots() -> Vec<PathBuf> {
    if let Ok(env_roots) = std::env::var("HIVEDOCK_FS_ROOTS") {
        let roots: Vec<PathBuf> = env_roots
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|p| fs::canonicalize(p).ok())
            .collect();
        if !roots.is_empty() {
            return roots;
        }
    }
    let mut out = Vec::new();
    if let Ok(cfg) = crate::app_paths::config_root() {
        let _ = fs::create_dir_all(&cfg);
        if let Ok(c) = fs::canonicalize(cfg) {
            out.push(c);
        }
    }
    if let Some(home) = dirs_next::home_dir().and_then(|h| fs::canonicalize(h).ok()) {
        if !out.contains(&home) {
            out.push(home);
        }
    }
    if out.is_empty() {
        out.push(PathBuf::from("/"));
    }
    out
}

fn is_path_within_allowed(path: &Path) -> bool {
    let Ok(canon) = fs::canonicalize(path) else {
        return false;
    };
    allowed_fs_roots().iter().any(|root| canon.starts_with(root))
}

fn classify_invoke_scope(cmd: &str) -> &'static str {
    let lower = cmd.to_lowercase();
    if lower.contains("delete")
        || lower.contains("purge")
        || lower.contains("restore")
        || lower.contains("save")
        || lower.contains("upsert")
        || lower.contains("create")
        || lower.contains("update")
        || lower.contains("install")
        || lower.contains("commit")
        || lower.contains("merge")
        || lower.contains("remember")
        || lower.contains("claim")
        || lower.contains("post")
        || lower.contains("resolve")
        || lower.contains("import")
        || lower.contains("reload")
        || lower.contains("configure")
        || lower.contains("cancel")
        || lower.contains("retry")
        || lower == "k2p_call"
    {
        "mcp:write"
    } else if lower.contains("run")
        || lower.contains("verify")
        || lower.contains("invoke")
        || lower.contains("enqueue")
    {
        "runner:exec"
    } else {
        "mcp:read"
    }
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "mode": "web",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn ready(Extension(principal): Extension<Principal>) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    let report = doctor::run_doctor_async().await;
    let code = if report.overall == "unhealthy" {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (code, Json(report)).into_response()
}

async fn openapi_json() -> impl IntoResponse {
    Json(openapi::build_openapi_spec())
}

async fn events_sse(
    State(state): State<ServerState>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok())
        .or(q.after_seq)
        .unwrap_or(0);

    // Replay missed durable events from Agora PG if configured.
    let mut replay_items: Vec<Event> = Vec::new();
    if let Some(hub) = AgoraHub::try_global() {
        if let Ok((evts, reset_req)) = events::replay_events(&hub.pg, &principal, last_event_id, 200).await {
            if reset_req {
                replay_items.push(
                    Event::default()
                        .event("reset")
                        .data(json!({ "reason": "cursor_expired", "reload_snapshot": true }).to_string()),
                );
            }
            for ev in evts {
                let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                replay_items.push(
                    Event::default()
                        .id(ev.seq.to_string())
                        .event(ev.event_type)
                        .data(data),
                );
            }
        }
    }

    let legacy_rx = state.app.subscribe();
    let durable_rx = events::subscribe();
    let stream = async_stream_events(replay_items, legacy_rx, durable_rx, principal);
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

fn async_stream_events(
    replay: Vec<Event>,
    legacy_rx: tokio::sync::broadcast::Receiver<ServerEvent>,
    durable_rx: tokio::sync::broadcast::Receiver<events::DurableEvent>,
    principal: Principal,
) -> impl Stream<Item = Result<Event, Infallible>> {
    futures_util::stream::unfold(
        (replay.into_iter(), legacy_rx, durable_rx, principal),
        |(mut replay, mut legacy_rx, mut durable_rx, principal)| async move {
            if let Some(ev) = replay.next() {
                return Some((Ok(ev), (replay, legacy_rx, durable_rx, principal)));
            }
            loop {
                tokio::select! {
                    res = legacy_rx.recv() => match res {
                        Ok(ev) => {
                            let data = serde_json::to_string(&ev.payload).unwrap_or_else(|_| "null".into());
                            let sse_ev = Event::default().event(ev.event).data(data);
                            return Some((Ok(sse_ev), (replay, legacy_rx, durable_rx, principal)));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                    res = durable_rx.recv() => match res {
                        Ok(ev) => {
                            if !principal.can_access_project(ev.project_id.as_deref()) {
                                continue;
                            }
                            let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                            let sse_ev = Event::default().id(ev.seq.to_string()).event(ev.event_type).data(data);
                            return Some((Ok(sse_ev), (replay, legacy_rx, durable_rx, principal)));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        },
    )
}

async fn invoke_handler(
    State(state): State<ServerState>,
    Extension(principal): Extension<Principal>,
    AxumPath(cmd): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Response {
    let required = classify_invoke_scope(&cmd);
    if let Err(err) = auth::authorize(&principal, required, None) {
        auth::record_audit(&principal, "rpc.invoke", &cmd, None, false, &err).await;
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "code": "FORBIDDEN", "error": err })),
        )
            .into_response();
    }
    let args = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match web_dispatch::dispatch(&state.app, &cmd, args).await {
        Ok(value) => (StatusCode::OK, Json(json!({ "ok": true, "data": value }))).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "code": "BAD_REQUEST", "error": error })),
        )
            .into_response(),
    }
}

async fn fs_list(
    Extension(principal): Extension<Principal>,
    Json(req): Json<FsListRequest>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": e }))).into_response();
    }
    let roots = allowed_fs_roots();
    let home = roots.first().cloned();
    let target = req
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.clone())
        .unwrap_or_else(|| PathBuf::from("."));

    let canonical = match fs::canonicalize(&target) {
        Ok(p) if p.is_dir() => p,
        Ok(p) => p.parent().map(Path::to_path_buf).unwrap_or(target),
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Cannot access path: {e}") })),
            )
                .into_response()
        }
    };
    if !roots.iter().any(|r| canonical.starts_with(r)) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Path outside allowed server roots" })),
        )
            .into_response();
    }

    let mut entries = Vec::new();
    let exts: Vec<String> = req
        .extensions
        .iter()
        .map(|e| e.trim_start_matches('.').to_lowercase())
        .filter(|e| !e.is_empty())
        .collect();

    if let Ok(read_dir) = fs::read_dir(&canonical) {
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().to_string();
            if !req.show_hidden && name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let meta = fs::metadata(&path).ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            if req.directories_only && !is_dir {
                continue;
            }
            if !is_dir && !exts.is_empty() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_default();
                if !exts.contains(&ext) {
                    continue;
                }
            }
            entries.push(FsEntry {
                name,
                path: path.to_string_lossy().to_string(),
                is_dir,
                size: meta.map(|m| m.len()).unwrap_or(0),
            });
        }
    }

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });

    let parent_path = canonical
        .parent()
        .filter(|p| roots.iter().any(|r| p.starts_with(r)))
        .map(|p| p.to_string_lossy().to_string());
    (
        StatusCode::OK,
        Json(FsListResponse {
            current_path: canonical.to_string_lossy().to_string(),
            parent_path,
            home_path: home.map(|h| h.to_string_lossy().to_string()),
            roots: roots.into_iter().map(|r| r.to_string_lossy().to_string()).collect(),
            entries,
        }),
    )
        .into_response()
}

async fn fs_mkdir(
    Extension(principal): Extension<Principal>,
    Json(req): Json<FsMkdirRequest>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:write", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": e }))).into_response();
    }
    let name = req.name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid directory name" })),
        )
            .into_response();
    }
    let parent = Path::new(&req.parent);
    if !is_path_within_allowed(parent) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Parent directory outside allowed server roots" })),
        )
            .into_response();
    }
    let path = parent.join(name);
    match fs::create_dir_all(&path) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "path": path.to_string_lossy().to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Failed to create directory: {e}") })),
        )
            .into_response(),
    }
}

async fn fs_download(
    Extension(principal): Extension<Principal>,
    Query(q): Query<FsDownloadQuery>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": e }))).into_response();
    }
    let path = PathBuf::from(&q.path);
    if !is_path_within_allowed(&path) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Path outside allowed server roots" })),
        )
            .into_response();
    }
    match fs::read(&path) {
        Ok(bytes) => {
            let filename = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("download.bin")
                .replace('"', "");
            let mut resp = Response::new(Body::from(bytes));
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
            }
            resp
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Cannot read file: {e}") })),
        )
            .into_response(),
    }
}

async fn fs_upload(
    Extension(principal): Extension<Principal>,
    mut multipart: Multipart,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "workspace:write", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": e }))).into_response();
    }
    let upload_dir = match crate::app_paths::config_root() {
        Ok(r) => r.join("web-uploads"),
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e })),
            )
                .into_response()
        }
    };
    if let Err(e) = fs::create_dir_all(&upload_dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    let mut saved = Vec::new();
    while let Ok(Some(field)) = multipart.next_field().await {
        let orig = field
            .file_name()
            .map(|n| Path::new(n).file_name().unwrap_or_default().to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("upload-{}", uuid::Uuid::new_v4()));
        let safe_name = format!("{}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8], orig);
        let dest = upload_dir.join(&safe_name);
        match field.bytes().await {
            Ok(data) => {
                if let Err(e) = fs::write(&dest, &data) {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": e.to_string() })),
                    )
                        .into_response();
                }
                saved.push(dest.to_string_lossy().to_string());
            }
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response()
            }
        }
    }
    (StatusCode::OK, Json(json!({ "paths": saved }))).into_response()
}

// ── SkillCorpus REST ─────────────────────────────────────────────────────────

async fn sc_stats() -> Response {
    match skillcorpus::skillcorpus_stats() {
        Ok(stats) => (StatusCode::OK, Json(stats)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))).into_response(),
    }
}

async fn sc_search(Query(params): Query<CorpusSearchParams>) -> Response {
    let query = skillcorpus::CorpusQuery {
        q: params.q.unwrap_or_default(),
        category: params.category,
        source: params.source,
        license_tier: params.license_tier,
        min_quality: params.min_quality,
        active_only: true,
        include_deleted: false,
        include_body: params.include_body.unwrap_or(false),
        limit: params.limit.unwrap_or(50),
        offset: params.offset.unwrap_or(0),
    };
    match skillcorpus::skillcorpus_search(query) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))).into_response(),
    }
}

async fn sc_match(Json(req): Json<skillcorpus::MatchRequest>) -> Response {
    match skillcorpus::skillcorpus_match(req) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))).into_response(),
    }
}

async fn sc_export(Query(p): Query<ExportParams>) -> Response {
    match skillcorpus::skillcorpus_export_jsonl(p.green_only.unwrap_or(true)) {
        Ok(jsonl) => {
            let mut resp = Response::new(Body::from(jsonl));
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
            );
            resp.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"skillcorpus-export.jsonl\""),
            );
            resp
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e }))).into_response(),
    }
}

// ── Auth endpoints ───────────────────────────────────────────────────────────

fn session_cookie_header(auth: &AuthManager, token: &str, max_age: i64) -> String {
    let secure = if auth.cookie_secure() { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

async fn auth_status(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    (StatusCode::OK, Json(state.auth.status(&headers))).into_response()
}

#[derive(Deserialize)]
struct FlexibleLoginRequest {
    #[serde(default)]
    email: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    identity: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    client: Option<String>,
}

async fn auth_login(
    State(state): State<ServerState>,
    Json(req): Json<FlexibleLoginRequest>,
) -> Response {
    let rate_key = if !req.email.trim().is_empty() {
        req.email.trim().to_lowercase()
    } else {
        req.identity.trim().to_lowercase()
    };
    if !state.auth.check_rate_limit(&format!("login:{rate_key}")) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "Too many login attempts" })),
        )
            .into_response();
    }

    if !req.api_key.trim().is_empty() {
        return match state.auth.login(&req.email, &req.api_key) {
            Ok((token, principal)) => {
                auth::record_audit(&principal, "auth.login", "/api/auth/login", None, true, "api_key").await;
                let cookie = session_cookie_header(&state.auth, &token, 1209600);
                let mut resp = (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "token": token,
                        "email": principal.email,
                        "role": principal.role.as_str(),
                    })),
                )
                    .into_response();
                if let Ok(val) = HeaderValue::from_str(&cookie) {
                    resp.headers_mut().insert(header::SET_COOKIE, val);
                }
                resp
            }
            Err(e) => (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error": e }))).into_response(),
        };
    }

    if !req.identity.trim().is_empty() && !req.password.is_empty() {
        if let Ok((token, principal)) = state.auth.login(&req.identity, &req.password) {
            auth::record_audit(&principal, "auth.login", "/api/auth/login", None, true, "plaza_api_key").await;
            let actor = plaza_server::actor_from_principal(&principal);
            let cookie = session_cookie_header(&state.auth, &token, 1209600);
            let mut resp = (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "token": token,
                    "email": actor.email,
                    "name": actor.display_name,
                    "username": actor.username,
                    "role": actor.role,
                })),
            )
                .into_response();
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, val);
            }
            return resp;
        }
        return match plaza_server::login_user(&req.identity, &req.password, req.client.as_deref()) {
            Ok(auth_resp) => (StatusCode::OK, Json(auth_resp)).into_response(),
            Err(e) => e.into_response(),
        };
    }

    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": "Email and credentials are required." })),
    )
        .into_response()
}

async fn auth_me(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    plaza_server::http_me(headers, &state.auth).await
}

async fn auth_logout(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    if let Some(tok) = auth::extract_cookie(&headers, SESSION_COOKIE_NAME) {
        state.auth.logout(&tok);
    }
    plaza_server::logout_bearer(&headers);
    let cookie = session_cookie_header(&state.auth, "", 0);
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn plaza_list_cards(
    State(state): State<ServerState>,
    headers: HeaderMap,
    query: Query<plaza_server::CatalogQuery>,
) -> Response {
    plaza_server::http_list_cards(headers, &state.auth, query).await
}

async fn plaza_publish_card(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Json<Value>,
) -> Response {
    plaza_server::http_publish_card(headers, &state.auth, body).await
}

async fn plaza_delete_card(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
) -> Response {
    plaza_server::http_delete_card(headers, &state.auth, path).await
}

async fn plaza_add_like(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
) -> Response {
    plaza_server::http_set_like(headers, &state.auth, path, true).await
}

async fn plaza_remove_like(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
) -> Response {
    plaza_server::http_set_like(headers, &state.auth, path, false).await
}

async fn plaza_add_favorite(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
) -> Response {
    plaza_server::http_set_favorite(headers, &state.auth, path, true).await
}

async fn plaza_remove_favorite(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
) -> Response {
    plaza_server::http_set_favorite(headers, &state.auth, path, false).await
}

async fn plaza_list_comments(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
) -> Response {
    plaza_server::http_list_comments(headers, &state.auth, path).await
}

async fn plaza_add_comment(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<String>,
    body: Json<plaza_server::CommentRequest>,
) -> Response {
    plaza_server::http_add_comment(headers, &state.auth, path, body).await
}

async fn plaza_delete_comment(
    State(state): State<ServerState>,
    headers: HeaderMap,
    path: AxumPath<(String, i64)>,
) -> Response {
    plaza_server::http_delete_comment(headers, &state.auth, path).await
}

async fn auth_email_challenge(
    State(state): State<ServerState>,
    Json(req): Json<SendKeyRequest>,
) -> Response {
    if !state.auth.check_rate_limit(&format!("chal:{}", req.email.to_lowercase())) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "Too many challenge requests" })),
        )
            .into_response();
    }
    match state.auth.send_login_challenge_email(&req.email).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "message": "If that email is authorized, a short-lived one-time login challenge has been sent."
            })),
        )
            .into_response(),
        Err(e) => (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn auth_verify_challenge(
    State(state): State<ServerState>,
    Json(req): Json<VerifyChallengeRequest>,
) -> Response {
    if !state.auth.check_rate_limit(&format!("verify:{}", req.email.to_lowercase())) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "Too many attempts" })),
        )
            .into_response();
    }
    match state.auth.verify_email_challenge(&req.email, &req.challenge) {
        Ok((token, principal)) => {
            auth::record_audit(&principal, "auth.login", "/api/auth/verify-challenge", None, true, "email_challenge").await;
            let cookie = session_cookie_header(&state.auth, &token, 1209600);
            let mut resp = (
                StatusCode::OK,
                Json(json!({ "ok": true, "email": principal.email, "role": principal.role.as_str() })),
            )
                .into_response();
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, val);
            }
            resp
        }
        Err(e) => (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

// ── Admin v1 endpoints ───────────────────────────────────────────────────────

async fn v1_list_agent_keys(
    State(state): State<ServerState>,
    Extension(principal): Extension<Principal>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match state.auth.list_agent_keys() {
        Ok(keys) => (StatusCode::OK, Json(json!({ "ok": true, "data": keys }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_create_agent_key(
    State(state): State<ServerState>,
    Extension(principal): Extension<Principal>,
    Json(input): Json<CreateAgentKeyInput>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:write", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match state.auth.create_agent_key(input, &principal.id) {
        Ok(created) => {
            auth::record_audit(&principal, "agent_key.create", &created.summary.id, None, true, &created.summary.agent_id).await;
            (StatusCode::CREATED, Json(json!({ "ok": true, "data": created }))).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_revoke_agent_key(
    State(state): State<ServerState>,
    Extension(principal): Extension<Principal>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:write", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match state.auth.revoke_agent_key(&id) {
        Ok(true) => {
            auth::record_audit(&principal, "agent_key.revoke", &id, None, true, "revoked").await;
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "Key not found" }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_rotate_agent_key(
    State(state): State<ServerState>,
    Extension(principal): Extension<Principal>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:write", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    match state.auth.rotate_agent_key(&id, &principal.id) {
        Ok(created) => {
            auth::record_audit(&principal, "agent_key.rotate", &id, None, true, &created.summary.id).await;
            (StatusCode::OK, Json(json!({ "ok": true, "data": created }))).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_doctor(Extension(principal): Extension<Principal>) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    (StatusCode::OK, Json(doctor::run_doctor_async().await)).into_response()
}

async fn v1_audit_list(Extension(principal): Extension<Principal>) -> Response {
    if let Err(e) = auth::authorize(&principal, "admin:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    let Some(hub) = AgoraHub::try_global() else {
        return (StatusCode::OK, Json(json!({ "ok": true, "data": [] }))).into_response();
    };
    match hub
        .pg
        .query(
            "SELECT id, actor_id, actor_kind, action, resource, project_id, allowed, detail, created_at
             FROM hd_audit_log ORDER BY created_at DESC LIMIT 200",
            &[],
        )
        .await
    {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    json!({
                        "id": r.get::<_, String>(0),
                        "actor_id": r.get::<_, String>(1),
                        "actor_kind": r.get::<_, String>(2),
                        "action": r.get::<_, String>(3),
                        "resource": r.get::<_, String>(4),
                        "project_id": r.get::<_, Option<String>>(5),
                        "allowed": r.get::<_, PgInt>(6).0 != 0,
                        "detail": r.get::<_, String>(7),
                        "created_at": r.get::<_, String>(8),
                    })
                })
                .collect();
            (StatusCode::OK, Json(json!({ "ok": true, "data": items }))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_jobs_list(Extension(principal): Extension<Principal>) -> Response {
    if let Err(e) = auth::authorize(&principal, "runner:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    let Some(hub) = AgoraHub::try_global() else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "ok": false, "error": "Agora not connected" }))).into_response();
    };
    match jobs::list_jobs(&hub.pg, None, 100).await {
        Ok(list) => (StatusCode::OK, Json(json!({ "ok": true, "data": list }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_jobs_enqueue(
    Extension(principal): Extension<Principal>,
    Json(input): Json<jobs::EnqueueJobInput>,
) -> Response {
    if let Err(e) = auth::authorize(&principal, "runner:exec", input.project_id.as_deref()) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    let Some(hub) = AgoraHub::try_global() else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "ok": false, "error": "Agora not connected" }))).into_response();
    };
    match jobs::enqueue_job(&hub.pg, &principal.id, input).await {
        Ok(job) => (StatusCode::CREATED, Json(json!({ "ok": true, "data": job }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_workflows_list(Extension(principal): Extension<Principal>) -> Response {
    if let Err(e) = auth::authorize(&principal, "workspace:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    let Some(hub) = AgoraHub::try_global() else {
        return (StatusCode::OK, Json(json!({ "ok": true, "data": [] }))).into_response();
    };
    match workflows::list_workflows(&hub.pg).await {
        Ok(list) => (StatusCode::OK, Json(json!({ "ok": true, "data": list }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn v1_notifications_list(Extension(principal): Extension<Principal>) -> Response {
    if let Err(e) = auth::authorize(&principal, "workspace:read", None) {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": e }))).into_response();
    }
    let Some(hub) = AgoraHub::try_global() else {
        return (StatusCode::OK, Json(json!({ "ok": true, "data": [] }))).into_response();
    };
    match workflows::list_notifications(&hub.pg, 100).await {
        Ok(list) => (StatusCode::OK, Json(json!({ "ok": true, "data": list }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

// ── Auth + CSRF middleware ───────────────────────────────────────────────────

async fn require_auth(
    State(state): State<ServerState>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let is_dav = path == "/dav"
        || path.starts_with("/dav/")
        || path == "/vault-dav"
        || path.starts_with("/vault-dav/");
    let is_plaza = path == "/api/hive/cards" || path.starts_with("/api/hive/cards/");
    let is_protected = path.starts_with("/api/") || path == "/mcp" || path.starts_with("/mcp/") || is_dav;
    if !is_protected || path == "/api/health" || path.starts_with("/api/auth/") || is_plaza {
        return next.run(req).await;
    }
    let Some(principal) = state.auth.authenticate_principal(req.headers()) else {
        let mut resp = (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "code": "UNAUTHORIZED", "error": "Authentication required" })),
        )
            .into_response();
        if is_dav {
            resp.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"HiveDock WebDAV\""),
            );
        }
        return resp;
    };
    if !is_dav {
        if let Err(csrf_err) = state.auth.check_csrf_origin(req.method(), req.headers()) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "code": "CSRF_REJECTED", "error": csrf_err })),
            )
                .into_response();
        }
    }
    req.extensions_mut().insert(principal);
    next.run(req).await
}

pub async fn start_web_server(
    app: AppHandle,
    host: &str,
    port: u16,
    dist_dir: Option<&str>,
) -> Result<(), String> {
    let dist = resolve_dist_dir(dist_dir);
    let index = dist.join("index.html");
    let serve_dir = ServeDir::new(&dist).not_found_service(ServeFile::new(&index));

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let state = ServerState {
        app: app.clone(),
        auth: AuthManager::from_env(),
    };

    let dav_handlers = webdav::build_handlers()?;
    eprintln!(
        "[HiveDock WebDAV] {} -> {}",
        webdav::FILES_PREFIX,
        dav_handlers.files_root.display()
    );
    eprintln!(
        "[HiveDock WebDAV] {} -> {}",
        webdav::VAULT_PREFIX,
        dav_handlers.vault_root.display()
    );
    let dav_files = dav_handlers.files.clone();
    let dav_files_sub = dav_handlers.files.clone();
    let dav_vault = dav_handlers.vault.clone();
    let dav_vault_sub = dav_handlers.vault.clone();

    let dav_router = Router::new()
        .route(
            "/dav",
            any(move |principal: Option<Extension<Principal>>, req: Request| {
                webdav::handle_dav(dav_files.clone(), principal.map(|p| p.0), req)
            }),
        )
        .route(
            "/dav/*path",
            any(move |principal: Option<Extension<Principal>>, req: Request| {
                webdav::handle_dav(dav_files_sub.clone(), principal.map(|p| p.0), req)
            }),
        )
        .route(
            "/vault-dav",
            any(move |principal: Option<Extension<Principal>>, req: Request| {
                webdav::handle_dav(dav_vault.clone(), principal.map(|p| p.0), req)
            }),
        )
        .route(
            "/vault-dav/*path",
            any(move |principal: Option<Extension<Principal>>, req: Request| {
                webdav::handle_dav(dav_vault_sub.clone(), principal.map(|p| p.0), req)
            }),
        )
        .layer(DefaultBodyLimit::disable());

    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/ready", get(ready))
        .route("/api/openapi.json", get(openapi_json))
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/register", post(plaza_server::http_register))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/auth/email-challenge", post(auth_email_challenge))
        .route("/api/auth/verify-challenge", post(auth_verify_challenge))
        .route("/api/auth/send-key", post(auth_email_challenge))
        .route("/api/hive/cards", get(plaza_list_cards).post(plaza_publish_card))
        .route("/api/hive/cards/:card_id", delete(plaza_delete_card))
        .route("/api/hive/cards/:card_id/like", post(plaza_add_like).delete(plaza_remove_like))
        .route("/api/hive/cards/:card_id/favorite", post(plaza_add_favorite).delete(plaza_remove_favorite))
        .route("/api/hive/cards/:card_id/comments", get(plaza_list_comments).post(plaza_add_comment))
        .route("/api/hive/cards/:card_id/comments/:comment_id", delete(plaza_delete_comment))
        .route("/api/events", get(events_sse))
        .route("/api/invoke/:cmd", post(invoke_handler))
        .route("/api/fs/list", post(fs_list))
        .route("/api/fs/mkdir", post(fs_mkdir))
        .route("/api/fs/download", get(fs_download))
        .route("/api/fs/upload", post(fs_upload))
        .route("/api/skillcorpus/stats", get(sc_stats))
        .route("/api/skillcorpus/search", get(sc_search))
        .route("/api/skillcorpus/match", post(sc_match))
        .route("/api/skillcorpus/export", get(sc_export))
        .route("/api/hub/health", get(hub_mcp::http_hub_health))
        .route("/api/hub/context", post(hub_mcp::http_hub_context))
        .route("/api/hub/code/fras", post(hub_mcp::http_hub_fras).with_state(app.clone()))
        .route("/api/v1/admin/agent-keys", get(v1_list_agent_keys).post(v1_create_agent_key))
        .route("/api/v1/admin/agent-keys/:id", delete(v1_revoke_agent_key))
        .route("/api/v1/admin/agent-keys/:id/rotate", post(v1_rotate_agent_key))
        .route("/api/v1/admin/doctor", get(v1_doctor))
        .route("/api/v1/admin/audit", get(v1_audit_list))
        .route("/api/v1/runner/jobs", get(v1_jobs_list).post(v1_jobs_enqueue))
        .route("/api/v1/workflows", get(v1_workflows_list))
        .route("/api/v1/notifications", get(v1_notifications_list))
        .route(
            "/mcp",
            post(hub_mcp::http_mcp_handler)
                .get(hub_mcp::http_mcp_sse)
                .delete(hub_mcp::http_mcp_delete)
                .with_state(app.clone()),
        )
        .merge(dav_router)
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(cors)
        .with_state(state)
        .fallback_service(serve_dir);

    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("Invalid bind address '{host}:{port}': {e}"))?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Failed to bind WebUI server on {addr}: {e}"))?;

    eprintln!("[HiveDock WebUI] listening on http://{addr}");
    eprintln!("[HiveDock WebUI] serving static assets from {}", dist.display());

    let mut shutdown_rx = app.shutdown_receiver();
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("[HiveDock WebUI] received Ctrl+C, shutting down...");
                }
                res = shutdown_rx.changed() => {
                    if res.is_ok() {
                        eprintln!("[HiveDock WebUI] shutdown requested");
                    }
                }
            }
        })
        .await
        .map_err(|e| format!("WebUI server error: {e}"))?;

    Ok(())
}
