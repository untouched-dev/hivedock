//! Dolt-inspired Git-like Versioning (Branches, Commits, Diffs) for HiveDock's
//! Knowledge & Spec state.
//!
//! Stores immutable snapshots in `<config_root>/vault-history.db` so agents and
//! users can commit, branch, diff, and inspect history without external binaries.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const UPDATED_EVENT: &str = "vault-history-updated";
static HIST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn hist_guard() -> &'static Mutex<()> {
    HIST_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultCommit {
    pub hash: String,
    pub branch: String,
    pub parent_hash: Option<String>,
    pub message: String,
    pub author: String,
    pub doc_count: usize,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultDiffEntry {
    pub path: String,
    pub change: String, // "added" | "modified" | "deleted"
}

fn db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("vault-history.db"))
}

fn open_db() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(&path).map_err(|e| format!("open vault-history db: {e}"))?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS vh_branches (
            name TEXT PRIMARY KEY,
            head_hash TEXT
        );
        CREATE TABLE IF NOT EXISTS vh_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS vh_commits (
            hash TEXT PRIMARY KEY,
            branch TEXT NOT NULL,
            parent_hash TEXT,
            message TEXT NOT NULL,
            author TEXT NOT NULL,
            snapshot_json TEXT NOT NULL,
            doc_count INTEGER NOT NULL,
            created_at TEXT NOT NULL
        );
        INSERT OR IGNORE INTO vh_branches (name, head_hash) VALUES ('main', NULL);
        INSERT OR IGNORE INTO vh_meta (key, value) VALUES ('current_branch', 'main');
        "#,
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    format!("{:x}", h.finalize())
}

fn collect_vault_snapshot() -> Result<HashMap<String, String>, String> {
    let mut map = HashMap::new();
    let root = crate::app_paths::config_root()?.join("knowledge");
    if !root.is_dir() {
        return Ok(map);
    }
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Ok(content) = fs::read_to_string(&p) {
                    let rel = p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    map.insert(rel, sha256_hex(&content));
                }
            }
        }
    }
    Ok(map)
}

pub fn vault_commit(app: AppHandle, message: String, author: Option<String>) -> Result<VaultCommit, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("Commit message is required".into());
    }
    let commit = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let branch: String = conn
            .query_row("SELECT value FROM vh_meta WHERE key = 'current_branch'", [], |r| r.get(0))
            .unwrap_or_else(|_| "main".into());
        let parent_hash: Option<String> = conn
            .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![&branch], |r| r.get(0))
            .ok()
            .flatten();

        let snapshot = collect_vault_snapshot()?;
        let doc_count = snapshot.len();
        let snap_json = serde_json::to_string(&snapshot).map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let hash = sha256_hex(&format!("{branch}:{}:{msg}:{now}:{snap_json}", parent_hash.as_deref().unwrap_or("")))[..12].to_string();
        let auth = author.unwrap_or_else(|| "hivedock".into());

        conn.execute(
            "INSERT INTO vh_commits (hash, branch, parent_hash, message, author, snapshot_json, doc_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![&hash, &branch, &parent_hash, msg, &auth, &snap_json, doc_count as i64, &now],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO vh_branches (name, head_hash) VALUES (?1, ?2)",
            params![&branch, &hash],
        )
        .map_err(|e| e.to_string())?;

        VaultCommit {
            hash,
            branch,
            parent_hash,
            message: msg.to_string(),
            author: auth,
            doc_count,
            created_at: now,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(commit)
}

pub fn vault_log(branch: Option<String>, limit: Option<usize>) -> Result<Vec<VaultCommit>, String> {
    let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
    let conn = open_db()?;
    let b = match branch.filter(|s| !s.trim().is_empty()) {
        Some(b) => b,
        None => conn
            .query_row("SELECT value FROM vh_meta WHERE key = 'current_branch'", [], |r| r.get(0))
            .unwrap_or_else(|_| "main".into()),
    };
    let lim = limit.unwrap_or(30).clamp(1, 200) as i64;
    let mut stmt = conn
        .prepare("SELECT hash, branch, parent_hash, message, author, doc_count, created_at FROM vh_commits WHERE branch = ?1 ORDER BY created_at DESC LIMIT ?2")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![b, lim], |r| {
            Ok(VaultCommit {
                hash: r.get(0)?,
                branch: r.get(1)?,
                parent_hash: r.get(2)?,
                message: r.get(3)?,
                author: r.get(4)?,
                doc_count: r.get::<_, i64>(5)? as usize,
                created_at: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn vault_diff(from_hash: String, to_hash: String) -> Result<Vec<VaultDiffEntry>, String> {
    let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
    let conn = open_db()?;
    let load_snap = |h: &str| -> Result<HashMap<String, String>, String> {
        let raw: String = conn
            .query_row("SELECT snapshot_json FROM vh_commits WHERE hash = ?1", params![h], |r| r.get(0))
            .map_err(|e| format!("Commit '{h}' not found: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())
    };
    let a = load_snap(&from_hash)?;
    let b = load_snap(&to_hash)?;
    let mut diffs = Vec::new();
    for (k, v) in &b {
        match a.get(k) {
            None => diffs.push(VaultDiffEntry { path: k.clone(), change: "added".into() }),
            Some(old) if old != v => diffs.push(VaultDiffEntry { path: k.clone(), change: "modified".into() }),
            _ => {}
        }
    }
    for k in a.keys() {
        if !b.contains_key(k) {
            diffs.push(VaultDiffEntry { path: k.clone(), change: "deleted".into() });
        }
    }
    diffs.sort_by(|x, y| x.path.cmp(&y.path));
    Ok(diffs)
}
