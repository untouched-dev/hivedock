//! LM Studio (llmster) Admin — backend for the HiveDock "LM Studio" plugin
//! page. Talks to the llmster sidecar inside bkg_net via its LM Studio REST
//! v1 API:
//!   GET  /api/v1/models                downloaded models + loaded instances
//!   POST /api/v1/models/load           {model}        -> {instance_id, status}
//!   POST /api/v1/models/unload         {instance_id}  -> {instance_id}
//!   POST /api/v1/models/download       {model: HF-URL|publisher/name, quantization?} -> {job_id}
//!   GET  /api/v1/models/download/{id}  job status (fallback: POST .../download/status)
//!
//! Base URL: HIVEDOCK_LM_STUDIO_URL env, default http://hivedock-lmstudio:1234.
//! The server token comes from HIVEDOCK_LM_API_TOKEN_FILE (Docker Secret
//! mount); current llmster builds ignore it, but we send it when present so
//! enforcing builds work unchanged.
//!
//! API keys: llmster has no key-management API, so the plugin issues its own
//! named keys (stored v2-encrypted in app_settings) for clients that go
//! through HiveDock, and can stage a rotation of the llmster server token
//! (apply = write the revealed value to the lm_api_token secret file and
//! restart the lmstudio service).

use aes_gcm::aead::{rand_core::RngCore, OsRng};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

const SETTING_KEYS: &str = "lm_admin.plugin_keys";
const SETTING_PENDING_TOKEN: &str = "lm_admin.pending_server_token";

fn base_url() -> String {
    std::env::var("HIVEDOCK_LM_STUDIO_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://hivedock-lmstudio:1234".to_string())
}

fn server_token() -> Option<String> {
    let path = std::env::var("HIVEDOCK_LM_API_TOKEN_FILE").ok()?;
    let raw = std::fs::read_to_string(path.trim()).ok()?;
    let v = raw.trim().to_string();
    (!v.is_empty()).then_some(v)
}

fn mask_key(key: &str) -> String {
    if key.len() <= 12 {
        return "••••".to_string();
    }
    let prefix: String = key.chars().take(6).collect();
    let tail: String = key.chars().rev().take(4).collect::<String>().chars().rev().collect();
    format!("{prefix}••••{tail}")
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| format!("LM-Studio-Client konnte nicht erstellt werden: {e}"))
}

async fn request(
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
    timeout_secs: u64,
) -> Result<(u16, Value), String> {
    let url = format!("{}{path}", base_url());
    let mut req = client(timeout_secs)?.request(method, &url);
    if let Some(tok) = server_token() {
        req = req.bearer_auth(tok);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("LM Studio (llmster) nicht erreichbar unter {url}: {} — läuft der Container hivedock-lmstudio?", sanitize(e)))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let value: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    Ok((status, value))
}

fn sanitize(e: reqwest::Error) -> String {
    let s = e.to_string();
    // strip any URL query material defensively
    s.split('?').next().unwrap_or(&s).to_string()
}

fn lm_error(status: u16, value: &Value) -> String {
    let msg = value
        .pointer("/error/message")
        .and_then(|v| v.as_str())
        .or_else(|| value.pointer("/error").and_then(|v| v.as_str()))
        .unwrap_or("unbekannter Fehler");
    format!("LM Studio HTTP {status}: {msg}")
}

fn ok_or_err(status: u16, value: Value) -> Result<Value, String> {
    if (200..300).contains(&status) {
        Ok(value)
    } else {
        Err(lm_error(status, &value))
    }
}

// ---------- Status / Modelle ----------

#[derive(Serialize)]
pub struct LmModel {
    pub key: String,
    /// Human-readable model name (always non-empty: falls back to key).
    pub name: String,
    pub display_name: String,
    pub publisher: String,
    #[serde(rename = "type")]
    pub model_type: String,
    pub format: String,
    pub size_bytes: u64,
    pub quantization: String,
    pub max_context_length: Option<u64>,
    pub loaded_instances: Vec<String>,
}

#[derive(Serialize)]
pub struct LmStatus {
    pub base_url: String,
    pub reachable: bool,
    pub models: Vec<LmModel>,
    pub server_token_configured: bool,
    pub server_token_masked: Option<String>,
    pub pending_token_staged: bool,
}

pub async fn status() -> Result<Value, String> {
    let store = crate::telemetry_store::shared_store();
    let pending = store
        .as_ref()
        .and_then(|s| s.app_setting_get::<String>(SETTING_PENDING_TOKEN))
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let token = server_token();
    let (code, value) = request(reqwest::Method::GET, "/api/v1/models", None, 10).await?;
    if code == 404 {
        // Older builds without the REST API: fall back to the OpenAI list.
        let (c2, v2) = request(reqwest::Method::GET, "/v1/models", None, 10).await?;
        ok_or_err(c2, v2)?;
        return Err("llmster antwortet ohne /api/v1/models — diese Version unterstützt Laden/Entladen/Download über die REST-API nicht.".into());
    }
    let value = ok_or_err(code, value)?;
    let mut models = Vec::new();
    if let Some(arr) = value.pointer("/models").and_then(|v| v.as_array()) {
        for m in arr {
            let get = |p: &str| m.pointer(p).and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let loaded: Vec<String> = m
                .pointer("/loaded_instances")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|i| i.pointer("/id").and_then(|v| v.as_str()).map(str::to_string)).collect())
                .unwrap_or_default();
            let key = get("/key");
            let display_name = get("/display_name");
            models.push(LmModel {
                name: if display_name.trim().is_empty() { key.clone() } else { display_name.clone() },
                key,
                display_name,
                publisher: get("/publisher"),
                model_type: get("/type"),
                format: get("/format"),
                size_bytes: m.pointer("/size_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                quantization: m.pointer("/quantization/name").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
                max_context_length: m.pointer("/max_context_length").and_then(|v| v.as_u64()),
                loaded_instances: loaded,
            });
        }
    }
    serde_json::to_value(LmStatus {
        base_url: base_url(),
        reachable: true,
        models,
        server_token_configured: token.is_some(),
        server_token_masked: token.as_deref().map(mask_key),
        pending_token_staged: pending,
    })
    .map_err(|e| e.to_string())
}

pub async fn load(model: String) -> Result<Value, String> {
    if model.trim().is_empty() {
        return Err("Kein Modell angegeben.".into());
    }
    // Loading a big GGUF on CPU can take minutes: generous timeout.
    let (code, value) = request(
        reqwest::Method::POST,
        "/api/v1/models/load",
        Some(json!({ "model": model.trim() })),
        900,
    )
    .await?;
    ok_or_err(code, value)
}

pub async fn unload(instance_id: String) -> Result<Value, String> {
    if instance_id.trim().is_empty() {
        return Err("Keine Instanz angegeben.".into());
    }
    let (code, value) = request(
        reqwest::Method::POST,
        "/api/v1/models/unload",
        Some(json!({ "instance_id": instance_id.trim() })),
        60,
    )
    .await?;
    ok_or_err(code, value)
}

const SETTING_DL_JOBS: &str = "lm_admin.download_jobs";

#[derive(Clone, Serialize, Deserialize)]
struct DlJobRecord {
    job_id: String,
    model: String,
    started_at: String,
}

fn record_dl_job(job_id: &str, model: &str) {
    if let Some(s) = crate::telemetry_store::shared_store() {
        let mut jobs: Vec<DlJobRecord> = s.app_setting_get(SETTING_DL_JOBS).unwrap_or_default();
        jobs.retain(|j| j.job_id != job_id);
        jobs.push(DlJobRecord {
            job_id: job_id.to_string(),
            model: model.to_string(),
            started_at: chrono::Utc::now().to_rfc3339(),
        });
        if jobs.len() > 50 {
            jobs.drain(..jobs.len() - 50);
        }
        let _ = s.app_setting_set(SETTING_DL_JOBS, &jobs);
    }
}

fn dl_job_model(job_id: &str) -> Option<String> {
    let s = crate::telemetry_store::shared_store()?;
    let jobs: Vec<DlJobRecord> = s.app_setting_get(SETTING_DL_JOBS).unwrap_or_default();
    jobs.iter().find(|j| j.job_id == job_id).map(|j| j.model.clone())
}

/// Reduce a download model spec (HF URL or publisher/name) to the repo slug
/// llmster lists in /api/v1/models keys ("publisher/name").
/// "nomic-ai/nomic-embed-text-v1-GGUF" -> "nomic-embed-text-v1";
/// "text-embedding-nomic-embed-text-v1" -> handled by caller prefix strip.
fn base_model_name(s: &str) -> String {
    let lower = s.trim().to_ascii_lowercase();
    let last = lower.rsplit('/').next().unwrap_or(&lower);
    last.strip_suffix("-gguf").unwrap_or(last).to_string()
}

fn model_slug(model: &str) -> String {
    model
        .trim()
        .trim_start_matches("https://huggingface.co/")
        .trim_start_matches("http://huggingface.co/")
        .trim_end_matches('/')
        .to_string()
}

pub async fn download(model: String, quantization: Option<String>) -> Result<Value, String> {
    if model.trim().is_empty() {
        return Err("Kein Modell angegeben (HuggingFace-URL oder publisher/name).".into());
    }
    let mut body = json!({ "model": model.trim() });
    if let Some(q) = quantization.filter(|s| !s.trim().is_empty()) {
        body["quantization"] = json!(q.trim());
    }
    let (code, value) = request(reqwest::Method::POST, "/api/v1/models/download", Some(body), 120).await?;
    let value = ok_or_err(code, value)?;
    if let Some(job_id) = value.pointer("/job_id").and_then(|v| v.as_str()) {
        record_dl_job(job_id, model.trim());
    }
    Ok(value)
}

pub async fn download_status(job_id: String) -> Result<Value, String> {
    if job_id.trim().is_empty() {
        return Err("Keine Job-ID angegeben.".into());
    }
    let job_id = job_id.trim();
    // Newer llmster builds expose a job-status route; try those first.
    let (code, value) = request(
        reqwest::Method::GET,
        &format!("/api/v1/models/download/{job_id}"),
        None,
        15,
    )
    .await?;
    if code != 404 {
        return ok_or_err(code, value);
    }
    let (code2, value2) = request(
        reqwest::Method::POST,
        "/api/v1/models/download/status",
        Some(json!({ "job_id": job_id })),
        15,
    )
    .await?;
    if code2 != 404 {
        return ok_or_err(code2, value2);
    }
    // This llmster build has no job-status endpoint (verified 2026-12-29):
    // a download is done when its model appears in /api/v1/models.
    let Some(model) = dl_job_model(job_id) else {
        return Err(format!(
            "Unbekannte Job-ID {job_id} (kein Status-Endpunkt auf diesem llmster verfügbar)."
        ));
    };
    let (code3, value3) = request(reqwest::Method::GET, "/api/v1/models", None, 15).await?;
    let value3 = ok_or_err(code3, value3)?;
    let slug = model_slug(&model);
    let slug_base = base_model_name(&slug);
    let present = value3
        .pointer("/models")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter().any(|m| {
                let key = m.pointer("/key").and_then(|v| v.as_str()).unwrap_or_default();
                let kb = base_model_name(key);
                let kn = kb.strip_prefix("text-embedding-").unwrap_or(&kb);
                !kn.is_empty()
                    && (kn == slug_base || kn.contains(&slug_base) || slug_base.contains(kn))
            })
        })
        .unwrap_or(false);
    Ok(json!({
        "job_id": job_id,
        "model": model,
        "state": if present { "completed" } else { "downloading" },
        "status": if present { "completed" } else { "downloading" },
    }))
}

// ---------- Plugin-API-Schlüssel ----------

#[derive(Clone, Serialize, Deserialize)]
struct StoredKey {
    id: String,
    name: String,
    key_enc: String,
    created_at: String,
}

#[derive(Serialize)]
struct KeyView {
    id: String,
    name: String,
    masked: String,
    created_at: String,
}

fn store() -> Result<std::sync::Arc<crate::telemetry_store::TelemetryStore>, String> {
    crate::telemetry_store::shared_store().ok_or_else(|| "Telemetry-Store nicht verfügbar.".to_string())
}

fn load_keys() -> Result<Vec<StoredKey>, String> {
    let s = store()?;
    Ok(s.app_setting_get::<Vec<StoredKey>>(SETTING_KEYS).unwrap_or_default())
}

fn save_keys(keys: &[StoredKey]) -> Result<(), String> {
    store()?.app_setting_set(SETTING_KEYS, &keys)
}

pub fn create_key(name: String) -> Result<Value, String> {
    let name = if name.trim().is_empty() { "llmster-client".to_string() } else { name.trim().to_string() };
    let api_key = format!("sk-lm-{}", random_hex(32));
    let id = random_hex(16);
    let created_at = chrono::Utc::now().to_rfc3339();
    let mut keys = load_keys()?;
    keys.push(StoredKey {
        id: id.clone(),
        name: name.clone(),
        key_enc: crate::llm::encrypt_api_key(&api_key)?,
        created_at: created_at.clone(),
    });
    save_keys(&keys)?;
    Ok(json!({
        "id": id,
        "name": name,
        "api_key": api_key,
        "masked": mask_key(&api_key),
        "created_at": created_at,
    }))
}

pub fn list_keys() -> Result<Value, String> {
    let keys = load_keys()?;
    let views: Vec<KeyView> = keys
        .iter()
        .map(|k| KeyView {
            id: k.id.clone(),
            name: k.name.clone(),
            masked: mask_key(&crate::llm::decrypt_api_key(&k.key_enc)),
            created_at: k.created_at.clone(),
        })
        .collect();
    Ok(json!({ "keys": views }))
}

pub fn revoke_key(id: String) -> Result<Value, String> {
    let mut keys = load_keys()?;
    let before = keys.len();
    keys.retain(|k| k.id != id.trim());
    if keys.len() == before {
        return Err("Schlüssel nicht gefunden.".into());
    }
    save_keys(&keys)?;
    Ok(json!({ "revoked": id.trim() }))
}

pub fn rotate_server_token() -> Result<Value, String> {
    let token = format!("sk-lm-{}", random_hex(32));
    let enc = crate::llm::encrypt_api_key(&token)?;
    store()?.app_setting_set(SETTING_PENDING_TOKEN, &enc)?;
    Ok(json!({
        "api_key": token,
        "masked": mask_key(&token),
        "note": "Zum Aktivieren den Wert in /srv/workspace/secrets/hivedock/lm_api_token schreiben und den lmstudio-Service neu starten (docker compose restart lmstudio).",
    }))
}

pub fn clear_pending_token() -> Result<Value, String> {
    store()?.app_setting_set(SETTING_PENDING_TOKEN, &String::new())?;
    Ok(json!({ "cleared": true }))
}
