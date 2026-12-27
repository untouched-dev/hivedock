//! Native Axum HTTP + SSE WebUI server replacing Tauri's desktop WebView shell.
//!
//! Endpoints:
//! - `GET  /api/health`              — server liveness & version metadata
//! - `GET  /api/events`              — SSE stream of backend events & IPC channels
//! - `POST /api/invoke/:cmd`         — typed RPC dispatch to all HiveDock commands
//! - `POST /api/fs/list`             — server-side directory browser for WebUI picker modal
//! - `POST /api/fs/mkdir`            — create directory inside server-side picker modal
//! - `GET  /api/fs/download`         — download a server file as a browser download
//! - `POST /api/fs/upload`           — upload a file from the browser into server temp storage
//! - `GET  /api/skillcorpus/stats`   — SkillCorpus statistics & taxonomy overview
//! - `GET  /api/skillcorpus/search`  — query active SkillCorpus entries
//! - `POST /api/skillcorpus/match`   — task-specific skill matching & context generation
//! - `GET  /api/skillcorpus/export`  — JSONL corpus export download
//! - `/*`                            — static files from `frontend/dist` (SPA fallback)

use crate::auth::{self, AuthManager, LoginRequest, SendKeyRequest, SESSION_COOKIE_NAME};
use crate::hub_mcp;
use crate::skillcorpus;
use crate::web_dispatch;
use crate::web_runtime::{AppHandle, ServerEvent};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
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

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "mode": "web",
        "version": env!("CARGO_PKG_VERSION"),
        "skillcorpus": true,
    }))
}

async fn events_sse(
    State(state): State<ServerState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.app.subscribe();
    let stream = async_stream_events(rx);
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

fn async_stream_events(
    rx: tokio::sync::broadcast::Receiver<ServerEvent>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let data = serde_json::to_string(&ev.payload).unwrap_or_else(|_| "null".into());
                    let sse_ev = Event::default().event(ev.event).data(data);
                    return Some((Ok(sse_ev), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

async fn invoke_handler(
    State(state): State<ServerState>,
    AxumPath(cmd): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Response {
    let args = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match web_dispatch::dispatch(&state.app, &cmd, args).await {
        Ok(value) => (StatusCode::OK, Json(json!({ "ok": true, "data": value }))).into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": error })),
        )
            .into_response(),
    }
}

fn fs_roots() -> Vec<String> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        for c in b'A'..=b'Z' {
            let p = format!("{}:\\", c as char);
            if Path::new(&p).exists() {
                out.push(p);
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        let mut out = vec!["/".to_string()];
        if let Some(home) = dirs_next::home_dir() {
            let s = home.to_string_lossy().to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }
}

async fn fs_list(Json(req): Json<FsListRequest>) -> Response {
    let home = dirs_next::home_dir();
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

    let parent_path = canonical.parent().map(|p| p.to_string_lossy().to_string());
    (
        StatusCode::OK,
        Json(FsListResponse {
            current_path: canonical.to_string_lossy().to_string(),
            parent_path,
            home_path: home.map(|h| h.to_string_lossy().to_string()),
            roots: fs_roots(),
            entries,
        }),
    )
        .into_response()
}

async fn fs_mkdir(Json(req): Json<FsMkdirRequest>) -> Response {
    let name = req.name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid directory name" })),
        )
            .into_response();
    }
    let path = PathBuf::from(&req.parent).join(name);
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

async fn fs_download(Query(q): Query<FsDownloadQuery>) -> Response {
    let path = PathBuf::from(&q.path);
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
            if let Ok(val) =
                HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            {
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

async fn fs_upload(mut multipart: Multipart) -> Response {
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

async fn auth_status(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    (StatusCode::OK, Json(state.auth.status(&headers))).into_response()
}

async fn auth_login(
    State(state): State<ServerState>,
    Json(req): Json<LoginRequest>,
) -> Response {
    match state.auth.login(&req.email, &req.api_key) {
        Ok((token, email)) => {
            let secure = if state.auth.cookie_secure() { "; Secure" } else { "" };
            let cookie = format!(
                "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=1209600{secure}"
            );
            let mut resp = (StatusCode::OK, Json(json!({ "ok": true, "email": email }))).into_response();
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, val);
            }
            resp
        }
        Err(e) => (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn auth_logout(State(state): State<ServerState>, headers: HeaderMap) -> Response {
    if let Some(tok) = auth::extract_cookie(&headers, SESSION_COOKIE_NAME) {
        state.auth.logout(&tok);
    }
    let secure = if state.auth.cookie_secure() { "; Secure" } else { "" };
    let cookie = format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure}");
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn auth_send_key(
    State(state): State<ServerState>,
    Json(req): Json<SendKeyRequest>,
) -> Response {
    match state.auth.send_login_key_email(&req.email).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "message": "If that email is authorized, your API key has been sent."
            })),
        )
            .into_response(),
        Err(e) => (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn require_auth(
    State(state): State<ServerState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    let is_protected = path.starts_with("/api/") || path == "/mcp" || path.starts_with("/mcp/");
    if !is_protected
        || path == "/api/health"
        || path.starts_with("/api/auth/")
    {
        return next.run(req).await;
    }
    if state.auth.authenticate_headers(req.headers()).is_some() {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "Authentication required" })),
        )
            .into_response()
    }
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

    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/auth/send-key", post(auth_send_key))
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
        .route("/mcp", post(hub_mcp::http_mcp_handler).with_state(app.clone()))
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
