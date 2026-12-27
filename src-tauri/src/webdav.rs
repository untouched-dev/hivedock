//! Native RFC 4918 WebDAV server powered by `dav-server` (`messense/dav-server-rs`).
//!
//! Mounts two authenticated WebDAV endpoints directly inside the HiveDock Axum server:
//! - `/dav`       -> general file storage (`HIVEDOCK_WEBDAV_ROOT` or `<data_root>/webdav`)
//! - `/vault-dav` -> Knowledge Vault Markdown directory (`<config_root>/knowledge`)

use crate::auth::Principal;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use dav_server::{localfs::LocalFs, memls::MemLs, DavHandler};
use serde::Serialize;
use std::fs;
use std::path::PathBuf;

pub const FILES_PREFIX: &str = "/dav";
pub const VAULT_PREFIX: &str = "/vault-dav";

#[derive(Clone)]
pub struct WebDavHandlers {
    pub files: DavHandler,
    pub vault: DavHandler,
    pub files_root: PathBuf,
    pub vault_root: PathBuf,
}

#[derive(Clone, Debug, Serialize)]
pub struct WebDavStatus {
    pub enabled: bool,
    pub engine: String,
    pub files_endpoint: String,
    pub vault_endpoint: String,
    pub files_root: String,
    pub vault_root: String,
    pub public_files_url: String,
    pub public_vault_url: String,
}

pub fn files_root() -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("HIVEDOCK_WEBDAV_ROOT") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    Ok(crate::app_paths::data_root()?.join("webdav"))
}

pub fn vault_root() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("knowledge"))
}

fn make_handler(root: &PathBuf, strip_prefix: &str) -> Result<DavHandler, String> {
    fs::create_dir_all(root)
        .map_err(|e| format!("Failed to create WebDAV root {}: {e}", root.display()))?;
    Ok(DavHandler::builder()
        .filesystem(LocalFs::new(root, false, false, false))
        .locksystem(MemLs::new())
        .strip_prefix(strip_prefix)
        .autoindex(true)
        .build_handler())
}

pub fn build_handlers() -> Result<WebDavHandlers, String> {
    let f_root = files_root()?;
    let v_root = vault_root()?;
    let files = make_handler(&f_root, FILES_PREFIX)?;
    let vault = make_handler(&v_root, VAULT_PREFIX)?;
    Ok(WebDavHandlers {
        files,
        vault,
        files_root: f_root,
        vault_root: v_root,
    })
}

pub async fn handle_dav(
    handler: DavHandler,
    principal: Option<Principal>,
    req: Request,
) -> Response {
    if principal.as_ref().is_some_and(|p| p.read_only) {
        let method = req.method();
        let read_only_ok = matches!(method, &Method::GET | &Method::HEAD | &Method::OPTIONS)
            || method.as_str().eq_ignore_ascii_case("PROPFIND");
        if !read_only_ok {
            return (
                StatusCode::FORBIDDEN,
                "Forbidden: read-only principal cannot modify WebDAV resources",
            )
                .into_response();
        }
    }
    let resp = handler.handle(req).await;
    let (parts, body) = resp.into_parts();
    Response::from_parts(parts, Body::new(body))
}

pub fn webdav_status() -> Result<WebDavStatus, String> {
    let f_root = files_root()?;
    let v_root = vault_root()?;
    let public_url = std::env::var("HIVEDOCK_PUBLIC_URL")
        .unwrap_or_else(|_| "https://hive.untouched.dev".into())
        .trim_end_matches('/')
        .to_string();
    Ok(WebDavStatus {
        enabled: true,
        engine: "dav-server-rs (0.12)".into(),
        files_endpoint: FILES_PREFIX.into(),
        vault_endpoint: VAULT_PREFIX.into(),
        files_root: f_root.to_string_lossy().into_owned(),
        vault_root: v_root.to_string_lossy().into_owned(),
        public_files_url: format!("{public_url}{FILES_PREFIX}"),
        public_vault_url: format!("{public_url}{VAULT_PREFIX}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method as HttpMethod;

    #[tokio::test]
    async fn webdav_supports_options_mkcol_put_get_propfind_delete() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let handler = make_handler(&root, FILES_PREFIX).unwrap();

        // OPTIONS
        let req = Request::builder()
            .method(HttpMethod::OPTIONS)
            .uri("/dav/")
            .body(Body::empty())
            .unwrap();
        let resp = handle_dav(handler.clone(), None, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().contains_key("dav"));

        // MKCOL
        let req = Request::builder()
            .method("MKCOL")
            .uri("/dav/notes")
            .body(Body::empty())
            .unwrap();
        let resp = handle_dav(handler.clone(), None, req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);

        // PUT
        let req = Request::builder()
            .method(HttpMethod::PUT)
            .uri("/dav/notes/hello.txt")
            .body(Body::from("hello webdav"))
            .unwrap();
        let resp = handle_dav(handler.clone(), None, req).await;
        assert!(resp.status() == StatusCode::CREATED || resp.status() == StatusCode::NO_CONTENT);

        // GET
        let req = Request::builder()
            .method(HttpMethod::GET)
            .uri("/dav/notes/hello.txt")
            .body(Body::empty())
            .unwrap();
        let resp = handle_dav(handler.clone(), None, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&bytes[..], b"hello webdav");

        // PROPFIND
        let req = Request::builder()
            .method("PROPFIND")
            .uri("/dav/notes/")
            .header("Depth", "1")
            .body(Body::empty())
            .unwrap();
        let resp = handle_dav(handler.clone(), None, req).await;
        assert_eq!(resp.status(), StatusCode::MULTI_STATUS);

        // Read-only principal blocked on DELETE
        let mut ro = Principal::local_dev();
        ro.read_only = true;
        let req = Request::builder()
            .method(HttpMethod::DELETE)
            .uri("/dav/notes/hello.txt")
            .body(Body::empty())
            .unwrap();
        let resp = handle_dav(handler.clone(), Some(ro), req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // DELETE
        let req = Request::builder()
            .method(HttpMethod::DELETE)
            .uri("/dav/notes/hello.txt")
            .body(Body::empty())
            .unwrap();
        let resp = handle_dav(handler.clone(), None, req).await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }
}
