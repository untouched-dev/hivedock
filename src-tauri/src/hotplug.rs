//! Isolated Plugin Registry & Safe Reload (Masterplan v2 §2.12 & §6.3).
//!
//! Security rules:
//! - NEVER loads native dynamic libraries (`dlopen`) into the API process.
//! - Plugins are validated manifests (`version`, `entrypoint`, `capabilities`,
//!   SHA-256 integrity hash) executed exclusively as isolated subprocesses
//!   (with stripped secrets via `sandbox::run_isolated_command`), HTTP, or MCP.
//! - Registry state is persisted in Agora PG (`hd_plugins`) when connected.

use crate::agora::{AgoraHub, PgInt};
use crate::auth::sha256_hex;
use crate::sandbox;
use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    pub kind: String, // "command" | "http" | "mcp"
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_version() -> String {
    "0.1.0".into()
}
fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginRecord {
    pub manifest: PluginManifest,
    pub manifest_sha256: String,
    pub reloads: u64,
    pub status: String,
    pub last_loaded_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInvokeResult {
    pub id: String,
    pub ok: bool,
    pub output: String,
}

static REGISTRY: OnceLock<Mutex<HashMap<String, PluginRecord>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, PluginRecord>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn plugins_dir() -> Result<PathBuf, String> {
    let dir = crate::app_paths::config_root()?.join("plugins");
    fs::create_dir_all(&dir).map_err(|e| format!("create plugins dir: {e}"))?;
    Ok(dir)
}

fn validate_manifest(m: &PluginManifest) -> Result<(), String> {
    if m.id.trim().is_empty() || m.id.contains('/') || m.id.contains("..") {
        return Err("Invalid plugin id".into());
    }
    if !matches!(m.kind.as_str(), "command" | "http" | "mcp") {
        return Err(format!("Unsupported plugin kind '{}' (no native dlopen allowed)", m.kind));
    }
    if m.entrypoint.trim().is_empty() {
        return Err("Plugin entrypoint is required".into());
    }
    if m.kind == "http" && !m.entrypoint.starts_with("http://") && !m.entrypoint.starts_with("https://") {
        return Err("HTTP plugin entrypoint must start with http:// or https://".into());
    }
    Ok(())
}

pub fn hotplug_reload(app: AppHandle) -> Result<Vec<PluginRecord>, String> {
    let dir = plugins_dir()?;
    let mut loaded = Vec::new();
    let mut map = registry().lock().map_err(|_| "plugin registry lock".to_string())?;

    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let manifest_path = entry.path().join("plugin.json");
            if !manifest_path.is_file() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<PluginManifest>(&raw) else {
                continue;
            };
            if validate_manifest(&manifest).is_err() {
                continue;
            }
            let hash = sha256_hex(&raw);
            let reloads = map.get(&manifest.id).map(|p| p.reloads + 1).unwrap_or(1);
            let now = Utc::now().to_rfc3339();
            let rec = PluginRecord {
                status: if manifest.enabled { "active" } else { "disabled" }.into(),
                manifest_sha256: hash.clone(),
                reloads,
                last_loaded_at: now.clone(),
                manifest: manifest.clone(),
            };
            if let Some(hub) = AgoraHub::try_global() {
                let caps_json = serde_json::to_string(&manifest.capabilities).unwrap_or_else(|_| "[]".into());
                let en = PgInt(if manifest.enabled { 1 } else { 0 });
                let rel_i = PgInt(reloads as i64);
                let _ = crate::agora::block_on_agora(hub.pg.execute(
                    "INSERT INTO hd_plugins (id, name, version, kind, entrypoint, capabilities_json, manifest_sha256, enabled, reloads, status, updated_at)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
                     ON CONFLICT (id) DO UPDATE SET name=$2, version=$3, kind=$4, entrypoint=$5, capabilities_json=$6, manifest_sha256=$7, enabled=$8, reloads=$9, status=$10, updated_at=$11",
                    &[&manifest.id, &manifest.name, &manifest.version, &manifest.kind, &manifest.entrypoint, &caps_json, &hash, &en, &rel_i, &rec.status, &now],
                ));
            }
            map.insert(manifest.id.clone(), rec.clone());
            loaded.push(rec);
        }
    }
    drop(map);
    let _ = app.emit("hotplug-updated", ());
    Ok(loaded)
}

pub fn hotplug_reload_all(app: AppHandle) -> Result<Vec<PluginRecord>, String> {
    hotplug_reload(app)
}

pub fn hotplug_upsert(app: AppHandle, manifest: PluginManifest) -> Result<PluginRecord, String> {
    validate_manifest(&manifest)?;
    let dir = plugins_dir()?.join(&manifest.id);
    fs::create_dir_all(&dir).map_err(|e| format!("create plugin dir: {e}"))?;
    let raw = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(dir.join("plugin.json"), &raw).map_err(|e| format!("write plugin.json: {e}"))?;
    let list = hotplug_reload(app)?;
    list.into_iter()
        .find(|p| p.manifest.id == manifest.id)
        .ok_or_else(|| "Failed to load saved plugin".into())
}

pub fn hotplug_delete(app: AppHandle, id: String) -> Result<(), String> {
    if id.trim().is_empty() || id.contains('/') || id.contains("..") {
        return Err("Invalid plugin id".into());
    }
    let dir = plugins_dir()?.join(&id);
    if dir.is_dir() {
        let _ = fs::remove_dir_all(&dir);
    }
    if let Ok(mut map) = registry().lock() {
        map.remove(&id);
    }
    if let Some(hub) = AgoraHub::try_global() {
        let _ = crate::agora::block_on_agora(
            hub.pg.execute("DELETE FROM hd_plugins WHERE id = $1", &[&id]),
        );
    }
    let _ = app.emit("hotplug-updated", ());
    Ok(())
}

pub fn hotplug_list() -> Result<Vec<PluginRecord>, String> {
    let map = registry().lock().map_err(|_| "plugin registry lock".to_string())?;
    Ok(map.values().cloned().collect())
}

pub async fn hotplug_invoke(
    _app: AppHandle,
    id: String,
    payload: Option<String>,
) -> Result<PluginInvokeResult, String> {
    let rec = {
        let map = registry().lock().map_err(|_| "plugin registry lock".to_string())?;
        map.get(&id).cloned()
    }
    .ok_or_else(|| format!("Plugin '{id}' not found"))?;

    if !rec.manifest.enabled {
        return Err(format!("Plugin '{id}' is disabled"));
    }

    match rec.manifest.kind.as_str() {
        "command" => {
            let mut args = rec.manifest.args.clone();
            if let Some(p) = payload.filter(|s| !s.is_empty()) {
                args.push(p);
            }
            let cwd = plugins_dir()?.join(&rec.manifest.id);
            let work = if cwd.is_dir() { cwd } else { std::env::temp_dir() };
            let res = sandbox::run_isolated_command(
                &rec.manifest.entrypoint,
                &args,
                &work,
                60,
                &HashMap::new(),
            )
            .await?;
            Ok(PluginInvokeResult {
                id,
                ok: res.exit_code == 0 && !res.timed_out,
                output: if res.stdout_tail.is_empty() { res.stderr_tail } else { res.stdout_tail },
            })
        }
        "http" | "mcp" => {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client
                .post(&rec.manifest.entrypoint)
                .header("Content-Type", "application/json")
                .body(payload.unwrap_or_else(|| "{}".into()))
                .send()
                .await
                .map_err(|e| format!("plugin http error: {e}"))?;
            let ok = resp.status().is_success();
            let text = resp.text().await.unwrap_or_default();
            Ok(PluginInvokeResult { id, ok, output: text })
        }
        other => Err(format!("Unsupported plugin kind '{other}'")),
    }
}
