//! Dolt-inspired Git-like Versioning (Branches, Commits, Tags, Diffs,
//! 3-Way Merge, Conflict Tracking & Time-Travel Restore) for HiveDock's
//! Knowledge Vault.
//!
//! Stores immutable content-addressed snapshots in `<config_root>/vault-history.db`.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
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
pub struct VaultBranch {
    pub name: String,
    pub head_hash: Option<String>,
    pub is_current: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultTag {
    pub name: String,
    pub commit_hash: String,
    pub created_at: String,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultMergeReport {
    pub merged_commit: Option<VaultCommit>,
    pub applied_changes: usize,
    pub conflicts: Vec<String>,
}

fn db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("vault-history.db"))
}

fn knowledge_root() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("knowledge"))
}

fn open_db() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    open_db_at(&path)
}

fn open_db_at(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("open vault-history db: {e}"))?;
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
            contents_json TEXT NOT NULL DEFAULT '{}',
            doc_count INTEGER NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS vh_tags (
            name TEXT PRIMARY KEY,
            commit_hash TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        INSERT OR IGNORE INTO vh_branches (name, head_hash) VALUES ('main', NULL);
        INSERT OR IGNORE INTO vh_meta (key, value) VALUES ('current_branch', 'main');
        "#,
    )
    .map_err(|e| e.to_string())?;
    // Backfill column for older databases created before contents_json existed.
    let _ = conn.execute("ALTER TABLE vh_commits ADD COLUMN contents_json TEXT NOT NULL DEFAULT '{}'", []);
    Ok(conn)
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    format!("{:x}", h.finalize())
}

fn collect_vault_state(root: &Path) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut hashes = HashMap::new();
    let mut contents = HashMap::new();
    if !root.is_dir() {
        return (hashes, contents);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Ok(content) = fs::read_to_string(&p) {
                    let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    hashes.insert(rel.clone(), sha256_hex(&content));
                    contents.insert(rel, content);
                }
            }
        }
    }
    (hashes, contents)
}

fn write_vault_state(root: &Path, contents: &HashMap<String, String>) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let (existing_hashes, _) = collect_vault_state(root);
    for rel in existing_hashes.keys() {
        if !contents.contains_key(rel) {
            let _ = fs::remove_file(root.join(rel));
        }
    }
    for (rel, body) in contents {
        let dest = root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&dest, body).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn current_branch(conn: &Connection) -> String {
    conn.query_row("SELECT value FROM vh_meta WHERE key = 'current_branch'", [], |r| r.get(0))
        .unwrap_or_else(|_| "main".into())
}

fn load_commit_maps(conn: &Connection, hash_or_tag: &str) -> Result<(String, HashMap<String, String>, HashMap<String, String>), String> {
    let resolved: String = conn
        .query_row("SELECT commit_hash FROM vh_tags WHERE name = ?1", params![hash_or_tag], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| hash_or_tag.to_string());
    let (snap_raw, cont_raw): (String, String) = conn
        .query_row(
            "SELECT snapshot_json, contents_json FROM vh_commits WHERE hash = ?1",
            params![&resolved],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| format!("Commit/tag '{hash_or_tag}' not found: {e}"))?;
    let hashes: HashMap<String, String> = serde_json::from_str(&snap_raw).map_err(|e| e.to_string())?;
    let contents: HashMap<String, String> = serde_json::from_str(&cont_raw).unwrap_or_default();
    Ok((resolved, hashes, contents))
}

fn commit_on_branch(
    conn: &Connection,
    branch: &str,
    message: &str,
    author: &str,
    hashes: &HashMap<String, String>,
    contents: &HashMap<String, String>,
) -> Result<VaultCommit, String> {
    let parent_hash: Option<String> = conn
        .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![branch], |r| r.get(0))
        .ok()
        .flatten();
    let snap_json = serde_json::to_string(hashes).map_err(|e| e.to_string())?;
    let cont_json = serde_json::to_string(contents).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let hash = sha256_hex(&format!("{branch}:{}:{message}:{now}:{snap_json}", parent_hash.as_deref().unwrap_or("")))[..12].to_string();
    let doc_count = hashes.len();

    conn.execute(
        "INSERT INTO vh_commits (hash, branch, parent_hash, message, author, snapshot_json, contents_json, doc_count, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![&hash, branch, &parent_hash, message, author, &snap_json, &cont_json, doc_count as i64, &now],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO vh_branches (name, head_hash) VALUES (?1, ?2)",
        params![branch, &hash],
    )
    .map_err(|e| e.to_string())?;

    Ok(VaultCommit {
        hash,
        branch: branch.to_string(),
        parent_hash,
        message: message.to_string(),
        author: author.to_string(),
        doc_count,
        created_at: now,
    })
}

fn find_common_ancestor(conn: &Connection, a: &str, b: &str) -> Option<String> {
    let mut ancestors = HashSet::new();
    let mut cur = Some(a.to_string());
    while let Some(h) = cur {
        ancestors.insert(h.clone());
        cur = conn
            .query_row("SELECT parent_hash FROM vh_commits WHERE hash = ?1", params![&h], |r| r.get::<_, Option<String>>(0))
            .ok()
            .flatten();
    }
    let mut cur_b = Some(b.to_string());
    while let Some(h) = cur_b {
        if ancestors.contains(&h) {
            return Some(h);
        }
        cur_b = conn
            .query_row("SELECT parent_hash FROM vh_commits WHERE hash = ?1", params![&h], |r| r.get::<_, Option<String>>(0))
            .ok()
            .flatten();
    }
    None
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn vault_branches() -> Result<Vec<VaultBranch>, String> {
    let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
    let conn = open_db()?;
    let cur = current_branch(&conn);
    let mut stmt = conn.prepare("SELECT name, head_hash FROM vh_branches ORDER BY name").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(0)?;
            Ok(VaultBranch {
                is_current: name == cur,
                name,
                head_hash: r.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn vault_create_branch(app: AppHandle, name: String, from_branch: Option<String>) -> Result<VaultBranch, String> {
    let clean = name.trim();
    if clean.is_empty() || clean.contains(' ') {
        return Err("Invalid branch name".into());
    }
    let branch = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let src = from_branch.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| current_branch(&conn));
        let head: Option<String> = conn
            .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![&src], |r| r.get(0))
            .ok()
            .flatten();
        conn.execute(
            "INSERT INTO vh_branches (name, head_hash) VALUES (?1, ?2)",
            params![clean, &head],
        )
        .map_err(|e| format!("Branch '{clean}' already exists or failed: {e}"))?;
        VaultBranch {
            name: clean.to_string(),
            head_hash: head,
            is_current: false,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(branch)
}

pub fn vault_checkout_branch(app: AppHandle, name: String) -> Result<VaultBranch, String> {
    let branch = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let head: Option<String> = conn
            .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![name.trim()], |r| r.get(0))
            .map_err(|_| format!("Branch '{}' does not exist", name.trim()))?;
        conn.execute(
            "INSERT OR REPLACE INTO vh_meta (key, value) VALUES ('current_branch', ?1)",
            params![name.trim()],
        )
        .map_err(|e| e.to_string())?;
        if let Some(ref h) = head {
            let (_, _, contents) = load_commit_maps(&conn, h)?;
            if !contents.is_empty() {
                write_vault_state(&knowledge_root()?, &contents)?;
            }
        }
        VaultBranch {
            name: name.trim().to_string(),
            head_hash: head,
            is_current: true,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(branch)
}

pub fn vault_delete_branch(app: AppHandle, name: String) -> Result<(), String> {
    {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        if name == "main" || name == current_branch(&conn) {
            return Err("Cannot delete 'main' or the currently checked-out branch".into());
        }
        conn.execute("DELETE FROM vh_branches WHERE name = ?1", params![&name]).map_err(|e| e.to_string())?;
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

pub fn vault_commit(app: AppHandle, message: String, author: Option<String>) -> Result<VaultCommit, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("Commit message is required".into());
    }
    let commit = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let branch = current_branch(&conn);
        let (hashes, contents) = collect_vault_state(&knowledge_root()?);
        let auth = author.unwrap_or_else(|| "hivedock".into());
        commit_on_branch(&conn, &branch, msg, &auth, &hashes, &contents)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(commit)
}

pub fn vault_status() -> Result<Vec<VaultDiffEntry>, String> {
    let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
    let conn = open_db()?;
    let branch = current_branch(&conn);
    let head: Option<String> = conn
        .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![&branch], |r| r.get(0))
        .ok()
        .flatten();
    let base = match head {
        Some(h) => load_commit_maps(&conn, &h)?.1,
        None => HashMap::new(),
    };
    let (work, _) = collect_vault_state(&knowledge_root()?);
    Ok(compute_diff(&base, &work))
}

fn compute_diff(a: &HashMap<String, String>, b: &HashMap<String, String>) -> Vec<VaultDiffEntry> {
    let mut diffs = Vec::new();
    for (k, v) in b {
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
    diffs
}

pub fn vault_log(branch: Option<String>, limit: Option<usize>) -> Result<Vec<VaultCommit>, String> {
    let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
    let conn = open_db()?;
    let b = branch.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| current_branch(&conn));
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
    let (_, a, _) = load_commit_maps(&conn, &from_hash)?;
    let (_, b, _) = load_commit_maps(&conn, &to_hash)?;
    Ok(compute_diff(&a, &b))
}

pub fn vault_tag(app: AppHandle, name: String, commit_hash: String) -> Result<VaultTag, String> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err("Tag name is required".into());
    }
    let tag = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let (resolved, _, _) = load_commit_maps(&conn, &commit_hash)?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT OR REPLACE INTO vh_tags (name, commit_hash, created_at) VALUES (?1, ?2, ?3)",
            params![clean, &resolved, &now],
        )
        .map_err(|e| e.to_string())?;
        VaultTag {
            name: clean.to_string(),
            commit_hash: resolved,
            created_at: now,
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(tag)
}

pub fn vault_tags() -> Result<Vec<VaultTag>, String> {
    let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut stmt = conn.prepare("SELECT name, commit_hash, created_at FROM vh_tags ORDER BY created_at DESC").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(VaultTag {
                name: r.get(0)?,
                commit_hash: r.get(1)?,
                created_at: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn vault_restore(app: AppHandle, commit_or_tag: String) -> Result<VaultCommit, String> {
    let commit = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let (resolved, hashes, contents) = load_commit_maps(&conn, &commit_or_tag)?;
        write_vault_state(&knowledge_root()?, &contents)?;
        let branch = current_branch(&conn);
        commit_on_branch(&conn, &branch, &format!("Restore to {resolved}"), "time-travel", &hashes, &contents)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(commit)
}

/// 3-way merge of `source_branch` into the currently checked-out branch.
/// `strategy`: "abort" | "ours" | "theirs"
pub fn vault_merge(app: AppHandle, source_branch: String, strategy: Option<String>) -> Result<VaultMergeReport, String> {
    let strat = strategy.unwrap_or_else(|| "abort".into());
    let report = {
        let _g = hist_guard().lock().map_err(|_| "vault history lock poisoned".to_string())?;
        let conn = open_db()?;
        let target = current_branch(&conn);
        if target == source_branch {
            return Err("Cannot merge a branch into itself".into());
        }
        let ours_head: Option<String> = conn
            .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![&target], |r| r.get(0))
            .ok()
            .flatten();
        let theirs_head: String = conn
            .query_row("SELECT head_hash FROM vh_branches WHERE name = ?1", params![&source_branch], |r| r.get::<_, Option<String>>(0))
            .map_err(|_| format!("Source branch '{source_branch}' not found"))?
            .ok_or_else(|| format!("Source branch '{source_branch}' has no commits"))?;

        let (base_h, base_c) = if let Some(ref oh) = ours_head {
            if let Some(anc) = find_common_ancestor(&conn, oh, &theirs_head) {
                let (_, h, c) = load_commit_maps(&conn, &anc)?;
                (h, c)
            } else {
                (HashMap::new(), HashMap::new())
            }
        } else {
            (HashMap::new(), HashMap::new())
        };
        let (ours_h, ours_c) = match ours_head {
            Some(ref oh) => {
                let (_, h, c) = load_commit_maps(&conn, oh)?;
                (h, c)
            }
            None => (HashMap::new(), HashMap::new()),
        };
        let (_, theirs_h, theirs_c) = load_commit_maps(&conn, &theirs_head)?;
        let _ = base_c;

        let mut all_keys: HashSet<String> = HashSet::new();
        all_keys.extend(base_h.keys().cloned());
        all_keys.extend(ours_h.keys().cloned());
        all_keys.extend(theirs_h.keys().cloned());

        let mut merged_h = ours_h.clone();
        let mut merged_c = ours_c.clone();
        let mut conflicts = Vec::new();
        let mut applied_changes = 0usize;

        for k in all_keys {
            let b = base_h.get(&k);
            let o = ours_h.get(&k);
            let t = theirs_h.get(&k);
            if o == t {
                continue;
            }
            if o == b {
                // Only theirs changed -> apply cleanly.
                if let Some(th) = t {
                    merged_h.insert(k.clone(), th.clone());
                    if let Some(tc) = theirs_c.get(&k) {
                        merged_c.insert(k.clone(), tc.clone());
                    }
                } else {
                    merged_h.remove(&k);
                    merged_c.remove(&k);
                }
                applied_changes += 1;
            } else if t == b {
                // Only ours changed -> keep ours.
            } else {
                // Conflict: both sides modified differently.
                match strat.as_str() {
                    "ours" => {}
                    "theirs" => {
                        if let Some(th) = t {
                            merged_h.insert(k.clone(), th.clone());
                            if let Some(tc) = theirs_c.get(&k) {
                                merged_c.insert(k.clone(), tc.clone());
                            }
                        } else {
                            merged_h.remove(&k);
                            merged_c.remove(&k);
                        }
                        applied_changes += 1;
                    }
                    _ => conflicts.push(k),
                }
            }
        }

        if !conflicts.is_empty() {
            VaultMergeReport {
                merged_commit: None,
                applied_changes,
                conflicts,
            }
        } else {
            write_vault_state(&knowledge_root()?, &merged_c)?;
            let c = commit_on_branch(
                &conn,
                &target,
                &format!("Merge branch '{source_branch}' into '{target}'"),
                "merge",
                &merged_h,
                &merged_c,
            )?;
            VaultMergeReport {
                merged_commit: Some(c),
                applied_changes,
                conflicts: vec![],
            }
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_branch_diff_and_merge_work() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_db_at(&dir.path().join("vh.db")).unwrap();

        let mut h1 = HashMap::new();
        h1.insert("a.md".into(), "hash1".into());
        let mut c1 = HashMap::new();
        c1.insert("a.md".into(), "# A".into());
        let cm1 = commit_on_branch(&conn, "main", "init", "test", &h1, &c1).unwrap();

        conn.execute("INSERT INTO vh_branches (name, head_hash) VALUES ('feat', ?1)", params![&cm1.hash]).unwrap();

        let mut h2 = h1.clone();
        h2.insert("b.md".into(), "hash2".into());
        let mut c2 = c1.clone();
        c2.insert("b.md".into(), "# B".into());
        let cm2 = commit_on_branch(&conn, "feat", "add b", "test", &h2, &c2).unwrap();

        let diff = compute_diff(&h1, &h2);
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].path, "b.md");
        assert_eq!(diff[0].change, "added");
        assert_eq!(find_common_ancestor(&conn, &cm1.hash, &cm2.hash).as_deref(), Some(cm1.hash.as_str()));
    }
}
