//! Native Rust Hot-Load Plugin System for HiveDock.
//!
//! Absorbs the hot-reloadable runner/plugin architecture:
//! - Discovers & hot-reloads plugins from `<config_root>/plugins/<id>/plugin.json`
//!   without restarting HiveDock.
//! - Supports `http` (webhook/service), `command` (CLI runner), and `mcp` plugin kinds.
//! - Tracks live state (`loaded`, `disabled`, `error`), reload count, and execution history.
//! - Emits `hotplug-updated` SSE events on load/reload/invoke.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "hotplug-updated";
const MAX_OUTPUT_CHARS: usize = 4000;

static PLUGIN_STATE: OnceLock<Mutex<PluginRegistry>> = OnceLock::new();

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_kind")]
    pub kind: String, // "command" | "http" | "mcp"
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_version() -> String { "0.1.0".into() }
fn default_kind() -> String { "command".into() }
fn default_true() -> bool { true }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoadedPlugin {
    pub manifest: PluginManifest,
    pub status: String, // "loaded" | "disabled" | "error"
    pub path: String,
    pub reload_count: u64,
    pub loaded_at: String,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInvokeResult {
    pub plugin_id: String,
    pub ok: bool,
    pub exit_code: i32,
    pub output: String,
    pub duration_ms: u128,
}

#[derive(Default)]
struct PluginRegistry {
    plugins: HashMap<String, LoadedPlugin>,
}

fn registry() -> &'static Mutex<PluginRegistry> {
    PLUGIN_STATE.get_or_init(|| Mutex::new(PluginRegistry::default()))
}

fn plugins_root() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("plugins"))
}

fn scan_plugins_dir(root: &Path, reg: &mut PluginRegistry) -> Result<Vec<LoadedPlugin>, String> {
    fs::create_dir_all(root).map_err(|e| format!("create plugins dir: {e}"))?;
    let mut seen = Vec::new();
    let entries = fs::read_dir(root).map_err(|e| format!("read plugins dir: {e}"))?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("plugin.json");
        if !manifest_path.is_file() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        let prev_count = reg.plugins.get(&dir_name).map(|p| p.reload_count).unwrap_or(0);
        let loaded = match fs::read_to_string(&manifest_path)
            .map_err(|e| e.to_string())
            .and_then(|raw| serde_json::from_str::<PluginManifest>(&raw).map_err(|e| e.to_string()))
        {
            Ok(m) => {
                let status = if m.enabled { "loaded" } else { "disabled" }.to_string();
                LoadedPlugin {
                    manifest: m,
                    status,
                    path: dir.to_string_lossy().to_string(),
                    reload_count: prev_count + 1,
                    loaded_at: Utc::now().to_rfc3339(),
                    last_error: None,
                }
            }
            Err(err) => LoadedPlugin {
                manifest: PluginManifest {
                    id: dir_name.clone(),
                    name: dir_name.clone(),
                    version: "0.0.0".into(),
                    description: String::new(),
                    kind: "command".into(),
                    entrypoint: String::new(),
                    args: vec![],
                    env: HashMap::new(),
                    enabled: false,
                },
                status: "error".into(),
                path: dir.to_string_lossy().to_string(),
                reload_count: prev_count + 1,
                loaded_at: Utc::now().to_rfc3339(),
                last_error: Some(err),
            },
        };
        seen.push(loaded.manifest.id.clone());
        reg.plugins.insert(loaded.manifest.id.clone(), loaded);
    }
    reg.plugins.retain(|k, _| seen.contains(k));
    let mut out: Vec<LoadedPlugin> = reg.plugins.values().cloned().collect();
    out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    Ok(out)
}

pub fn hotplug_list() -> Result<Vec<LoadedPlugin>, String> {
    let root = plugins_root()?;
    let mut reg = registry().lock().map_err(|_| "hotplug lock poisoned".to_string())?;
    if reg.plugins.is_empty() {
        return scan_plugins_dir(&root, &mut reg);
    }
    let mut out: Vec<LoadedPlugin> = reg.plugins.values().cloned().collect();
    out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    Ok(out)
}

pub fn hotplug_reload_all(app: AppHandle) -> Result<Vec<LoadedPlugin>, String> {
    let root = plugins_root()?;
    let out = {
        let mut reg = registry().lock().map_err(|_| "hotplug lock poisoned".to_string())?;
        scan_plugins_dir(&root, &mut reg)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(out)
}

pub fn hotplug_upsert(app: AppHandle, manifest: PluginManifest) -> Result<LoadedPlugin, String> {
    let id = manifest.id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err("Invalid plugin id".into());
    }
    let dir = plugins_root()?.join(id);
    fs::create_dir_all(&dir).map_err(|e| format!("create plugin dir: {e}"))?;
    let json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(dir.join("plugin.json"), json).map_err(|e| format!("write plugin.json: {e}"))?;
    let all = hotplug_reload_all(app)?;
    all.into_iter()
        .find(|p| p.manifest.id == id)
        .ok_or_else(|| "Plugin missing after reload".to_string())
}

pub fn hotplug_delete(app: AppHandle, id: String) -> Result<(), String> {
    let dir = plugins_root()?.join(id.trim());
    if dir.is_dir() {
        fs::remove_dir_all(&dir).map_err(|e| format!("remove plugin dir: {e}"))?;
    }
    let _ = hotplug_reload_all(app)?;
    Ok(())
}

pub async fn hotplug_invoke(
    app: AppHandle,
    id: String,
    payload: Option<String>,
) -> Result<PluginInvokeResult, String> {
    let plugin = {
        let reg = registry().lock().map_err(|_| "hotplug lock poisoned".to_string())?;
        reg.plugins
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{id}' not found"))?
    };
    if !plugin.manifest.enabled {
        return Err(format!("Plugin '{id}' is disabled"));
    }

    let started = std::time::Instant::now();
    let res = if plugin.manifest.kind == "http" {
        let client = crate::network_proxy::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client
            .post(&plugin.manifest.entrypoint)
            .header("Content-Type", "application/json")
            .body(payload.unwrap_or_else(|| "{}".into()))
            .send()
            .await
            .map_err(|e| format!("HTTP plugin error: {e}"))?;
        let ok = resp.status().is_success();
        let code = resp.status().as_u16() as i32;
        let text = resp.text().await.unwrap_or_default();
        PluginInvokeResult {
            plugin_id: id,
            ok,
            exit_code: code,
            output: text.chars().take(MAX_OUTPUT_CHARS).collect(),
            duration_ms: started.elapsed().as_millis(),
        }
    } else {
        let entry = plugin.manifest.entrypoint.clone();
        let args = plugin.manifest.args.clone();
        let env = plugin.manifest.env.clone();
        let workdir = plugin.path.clone();
        tokio::task::spawn_blocking(move || {
            let mut cmd = Command::new(&entry);
            cmd.args(&args).current_dir(&workdir);
            for (k, v) in env {
                cmd.env(k, v);
            }
            if let Some(p) = payload {
                cmd.env("HIVEDOCK_PLUGIN_PAYLOAD", p);
            }
            match cmd.output() {
                Ok(out) => {
                    let code = out.status.code().unwrap_or(-1);
                    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
                    let err = String::from_utf8_lossy(&out.stderr);
                    if !err.is_empty() {
                        if !text.is_empty() { text.push('\n'); }
                        text.push_str(&err);
                    }
                    PluginInvokeResult {
                        plugin_id: id,
                        ok: code == 0,
                        exit_code: code,
                        output: text.chars().take(MAX_OUTPUT_CHARS).collect(),
                        duration_ms: started.elapsed().as_millis(),
                    }
                }
                Err(e) => PluginInvokeResult {
                    plugin_id: id,
                    ok: false,
                    exit_code: -1,
                    output: format!("Failed to spawn plugin: {e}"),
                    duration_ms: started.elapsed().as_millis(),
                },
            }
        })
        .await
        .map_err(|_| "Plugin task interrupted".to_string())?
    };

    let _ = app.emit(UPDATED_EVENT, ());
    Ok(res)
}
