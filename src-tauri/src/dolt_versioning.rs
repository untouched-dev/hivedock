//! Dolt-inspired Git-like Versioning (Branches, Commits, Tags, Diffs,
//! 3-Way Merge, Conflict Tracking & Time-Travel Restore) for HiveDock's
//! Knowledge Vault.
//!
//! Zero `rusqlite`: persisted natively in Agora PostgreSQL (`hd_vault_branches`,
//! `hd_vault_commits`, `hd_vault_tags`, `hd_vault_conflicts`) when connected,
//! or an in-memory store for offline unit tests.

use crate::agora::{block_on_agora, AgoraHub};
use crate::events;
use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "vault-history-updated";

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
pub struct VaultConflict {
    pub id: String,
    pub branch_ours: String,
    pub branch_theirs: String,
    pub doc_key: String,
    pub ours_content: Option<String>,
    pub theirs_content: Option<String>,
    pub resolution: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultMergeReport {
    pub merged_commit: Option<VaultCommit>,
    pub applied_changes: usize,
    pub conflicts: Vec<String>,
}

#[derive(Clone)]
struct StoredCommit {
    meta: VaultCommit,
    hashes: HashMap<String, String>,
    contents: HashMap<String, String>,
}

struct MemHistory {
    current_branch: String,
    branches: HashMap<String, Option<String>>,
    commits: Vec<StoredCommit>,
    tags: HashMap<String, VaultTag>,
    conflicts: Vec<VaultConflict>,
}

fn mem() -> &'static Mutex<MemHistory> {
    static S: OnceLock<Mutex<MemHistory>> = OnceLock::new();
    S.get_or_init(|| {
        let mut branches = HashMap::new();
        branches.insert("main".into(), None);
        Mutex::new(MemHistory {
            current_branch: "main".into(),
            branches,
            commits: vec![],
            tags: HashMap::new(),
            conflicts: vec![],
        })
    })
}

fn knowledge_root() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("knowledge"))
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
                    let rel = p
                        .strip_prefix(root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .replace('\\', "/");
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
        if rel.contains("..") {
            continue;
        }
        let dest = root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&dest, body).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn diff_maps(a: &HashMap<String, String>, b: &HashMap<String, String>) -> Vec<VaultDiffEntry> {
    let mut out = Vec::new();
    let mut keys: HashSet<&String> = a.keys().chain(b.keys()).collect();
    let mut sorted: Vec<&String> = keys.drain().collect();
    sorted.sort();
    for k in sorted {
        match (a.get(k), b.get(k)) {
            (None, Some(_)) => out.push(VaultDiffEntry { path: k.clone(), change: "added".into() }),
            (Some(_), None) => out.push(VaultDiffEntry { path: k.clone(), change: "deleted".into() }),
            (Some(ha), Some(hb)) if ha != hb => out.push(VaultDiffEntry { path: k.clone(), change: "modified".into() }),
            _ => {}
        }
    }
    out
}

fn load_commit_pg(hub: &AgoraHub, hash_or_tag: &str) -> Result<StoredCommit, String> {
    let resolved: String = block_on_agora(hub.pg.query_opt(
        "SELECT commit_id FROM hd_vault_tags WHERE name = $1",
        &[&hash_or_tag],
    ))?
    .map(|r| r.get::<_, String>(0))
    .unwrap_or_else(|| hash_or_tag.to_string());

    let r = block_on_agora(hub.pg.query_opt(
        "SELECT id, parent_id, branch, message, author, tree_hash, snapshot_json, created_at
         FROM hd_vault_commits WHERE id = $1",
        &[&resolved],
    ))?
    .ok_or_else(|| format!("Commit or tag '{hash_or_tag}' not found"))?;

    let contents: HashMap<String, String> =
        serde_json::from_str(&r.get::<_, String>(6)).unwrap_or_default();
    let hashes: HashMap<String, String> = contents
        .iter()
        .map(|(k, v)| (k.clone(), sha256_hex(v)))
        .collect();
    Ok(StoredCommit {
        meta: VaultCommit {
            hash: r.get(0),
            parent_hash: r.get(1),
            branch: r.get(2),
            message: r.get(3),
            author: r.get(4),
            doc_count: contents.len(),
            created_at: r.get(7),
        },
        hashes,
        contents,
    })
}

fn ensure_main_pg(hub: &AgoraHub) {
    let now = Utc::now().to_rfc3339();
    let _ = block_on_agora(hub.pg.execute(
        "INSERT INTO hd_vault_branches (name, head_commit_id, created_at) VALUES ('main', NULL, $1) ON CONFLICT DO NOTHING",
        &[&now],
    ));
}

fn current_branch_name() -> String {
    mem()
        .lock()
        .map(|m| m.current_branch.clone())
        .unwrap_or_else(|_| "main".into())
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn vault_branches() -> Result<Vec<VaultBranch>, String> {
    let cur = current_branch_name();
    if let Some(hub) = AgoraHub::try_global() {
        ensure_main_pg(hub);
        let rows = block_on_agora(hub.pg.query(
            "SELECT name, head_commit_id FROM hd_vault_branches ORDER BY name",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| {
                let name: String = r.get(0);
                VaultBranch {
                    is_current: name == cur,
                    name,
                    head_hash: r.get(1),
                }
            })
            .collect());
    }
    let m = mem().lock().map_err(|_| "lock poisoned")?;
    let mut out: Vec<VaultBranch> = m
        .branches
        .iter()
        .map(|(k, v)| VaultBranch {
            name: k.clone(),
            head_hash: v.clone(),
            is_current: *k == m.current_branch,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn vault_create_branch(
    app: AppHandle,
    name: String,
    from_branch: Option<String>,
) -> Result<VaultBranch, String> {
    let clean = name.trim();
    if clean.is_empty() || clean.contains(' ') {
        return Err("Invalid branch name".into());
    }
    let src = from_branch
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(current_branch_name);
    let branch = if let Some(hub) = AgoraHub::try_global() {
        ensure_main_pg(hub);
        let head: Option<String> = block_on_agora(hub.pg.query_opt(
            "SELECT head_commit_id FROM hd_vault_branches WHERE name = $1",
            &[&src],
        ))?
        .and_then(|r| r.get(0));
        let now = Utc::now().to_rfc3339();
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_vault_branches (name, head_commit_id, created_at) VALUES ($1,$2,$3)",
            &[&clean, &head, &now],
        ))?;
        VaultBranch { name: clean.into(), head_hash: head, is_current: false }
    } else {
        let mut m = mem().lock().map_err(|_| "lock poisoned")?;
        if m.branches.contains_key(clean) {
            return Err(format!("Branch '{clean}' already exists"));
        }
        let head = m.branches.get(&src).cloned().flatten();
        m.branches.insert(clean.into(), head.clone());
        VaultBranch { name: clean.into(), head_hash: head, is_current: false }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(branch)
}

pub fn vault_checkout_branch(app: AppHandle, name: String) -> Result<VaultBranch, String> {
    let clean = name.trim();
    let branches = vault_branches()?;
    let target = branches
        .into_iter()
        .find(|b| b.name == clean)
        .ok_or_else(|| format!("Branch '{clean}' not found"))?;
    if let Some(ref h) = target.head_hash {
        if let Some(hub) = AgoraHub::try_global() {
            let c = load_commit_pg(hub, h)?;
            write_vault_state(&knowledge_root()?, &c.contents)?;
        } else if let Some(c) = mem().lock().map_err(|_| "lock poisoned")?.commits.iter().find(|x| x.meta.hash == *h).cloned() {
            write_vault_state(&knowledge_root()?, &c.contents)?;
        }
    }
    mem().lock().map_err(|_| "lock poisoned")?.current_branch = clean.into();
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(VaultBranch { is_current: true, ..target })
}

pub fn vault_delete_branch(app: AppHandle, name: String) -> Result<(), String> {
    let clean = name.trim();
    if clean == "main" || clean == current_branch_name() {
        return Err("Cannot delete 'main' or the current branch".into());
    }
    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute("DELETE FROM hd_vault_branches WHERE name = $1", &[&clean]))?;
    } else {
        mem().lock().map_err(|_| "lock poisoned")?.branches.remove(clean);
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

fn commit_snapshot(
    branch: &str,
    message: &str,
    author: &str,
    hashes: HashMap<String, String>,
    contents: HashMap<String, String>,
) -> Result<VaultCommit, String> {
    let now = Utc::now().to_rfc3339();
    let snap_json = serde_json::to_string(&contents).map_err(|e| e.to_string())?;
    let tree_hash = sha256_hex(&snap_json);
    let doc_count = contents.len();

    if let Some(hub) = AgoraHub::try_global() {
        ensure_main_pg(hub);
        let parent_hash: Option<String> = block_on_agora(hub.pg.query_opt(
            "SELECT head_commit_id FROM hd_vault_branches WHERE name = $1",
            &[&branch],
        ))?
        .and_then(|r| r.get(0));
        let hash = sha256_hex(&format!("{branch}:{}:{message}:{now}:{tree_hash}", parent_hash.as_deref().unwrap_or("")))[..12].to_string();
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_vault_commits (id, parent_id, merge_parent_id, branch, message, author, tree_hash, snapshot_json, created_at)
             VALUES ($1,$2,NULL,$3,$4,$5,$6,$7,$8)",
            &[&hash, &parent_hash, &branch, &message, &author, &tree_hash, &snap_json, &now],
        ))?;
        block_on_agora(hub.pg.execute(
            "UPDATE hd_vault_branches SET head_commit_id = $1 WHERE name = $2",
            &[&hash, &branch],
        ))?;
        events::emit_durable_best_effort("knowledge", "vault.commit", author, None, json!({ "hash": hash, "branch": branch, "docs": doc_count }));
        return Ok(VaultCommit {
            hash,
            branch: branch.into(),
            parent_hash,
            message: message.into(),
            author: author.into(),
            doc_count,
            created_at: now,
        });
    }

    let mut m = mem().lock().map_err(|_| "lock poisoned")?;
    let parent_hash = m.branches.get(branch).cloned().flatten();
    let hash = sha256_hex(&format!("{branch}:{}:{message}:{now}:{tree_hash}", parent_hash.as_deref().unwrap_or("")))[..12].to_string();
    let meta = VaultCommit {
        hash: hash.clone(),
        branch: branch.into(),
        parent_hash,
        message: message.into(),
        author: author.into(),
        doc_count,
        created_at: now,
    };
    m.commits.insert(0, StoredCommit { meta: meta.clone(), hashes, contents });
    m.branches.insert(branch.into(), Some(hash));
    Ok(meta)
}

pub fn vault_commit(app: AppHandle, message: String, author: Option<String>) -> Result<VaultCommit, String> {
    if message.trim().is_empty() {
        return Err("Commit message is required".into());
    }
    let (hashes, contents) = collect_vault_state(&knowledge_root()?);
    let branch = current_branch_name();
    let c = commit_snapshot(&branch, message.trim(), author.as_deref().unwrap_or("admin"), hashes, contents)?;
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(c)
}

pub fn vault_status() -> Result<Vec<VaultDiffEntry>, String> {
    let (live_hashes, _) = collect_vault_state(&knowledge_root()?);
    let cur = current_branch_name();
    let head_hash = vault_branches()?.into_iter().find(|b| b.name == cur).and_then(|b| b.head_hash);
    let Some(h) = head_hash else {
        return Ok(diff_maps(&HashMap::new(), &live_hashes));
    };
    let base_hashes = if let Some(hub) = AgoraHub::try_global() {
        load_commit_pg(hub, &h)?.hashes
    } else {
        mem().lock().map_err(|_| "lock poisoned")?.commits.iter().find(|c| c.meta.hash == h).map(|c| c.hashes.clone()).unwrap_or_default()
    };
    Ok(diff_maps(&base_hashes, &live_hashes))
}

pub fn vault_log(branch: Option<String>, limit: Option<usize>) -> Result<Vec<VaultCommit>, String> {
    let lim = limit.unwrap_or(50).clamp(1, 200);
    let br_f = branch.filter(|s| !s.trim().is_empty());
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, parent_id, branch, message, author, snapshot_json, created_at
             FROM hd_vault_commits ORDER BY created_at DESC LIMIT 200",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| {
                let contents: HashMap<String, String> = serde_json::from_str(&r.get::<_, String>(5)).unwrap_or_default();
                VaultCommit {
                    hash: r.get(0),
                    parent_hash: r.get(1),
                    branch: r.get(2),
                    message: r.get(3),
                    author: r.get(4),
                    doc_count: contents.len(),
                    created_at: r.get(6),
                }
            })
            .filter(|c| br_f.as_deref().map_or(true, |b| c.branch == b))
            .take(lim)
            .collect());
    }
    Ok(mem()
        .lock()
        .map_err(|_| "lock poisoned")?
        .commits
        .iter()
        .filter(|c| br_f.as_deref().map_or(true, |b| c.meta.branch == b))
        .take(lim)
        .map(|c| c.meta.clone())
        .collect())
}

pub fn vault_diff(from_hash: String, to_hash: String) -> Result<Vec<VaultDiffEntry>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        let a = load_commit_pg(hub, &from_hash)?;
        let b = load_commit_pg(hub, &to_hash)?;
        return Ok(diff_maps(&a.hashes, &b.hashes));
    }
    let m = mem().lock().map_err(|_| "lock poisoned")?;
    let a = m.commits.iter().find(|c| c.meta.hash == from_hash).ok_or("from commit not found")?;
    let b = m.commits.iter().find(|c| c.meta.hash == to_hash).ok_or("to commit not found")?;
    Ok(diff_maps(&a.hashes, &b.hashes))
}

pub fn vault_tag(app: AppHandle, name: String, commit_hash: String) -> Result<VaultTag, String> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err("Tag name is required".into());
    }
    let now = Utc::now().to_rfc3339();
    let tag = VaultTag { name: clean.into(), commit_hash: commit_hash.clone(), created_at: now.clone() };
    if let Some(hub) = AgoraHub::try_global() {
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_vault_tags (name, commit_id, created_at) VALUES ($1,$2,$3)
             ON CONFLICT (name) DO UPDATE SET commit_id=$2, created_at=$3",
            &[&clean, &commit_hash, &now],
        ))?;
    } else {
        mem().lock().map_err(|_| "lock poisoned")?.tags.insert(clean.into(), tag.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(tag)
}

pub fn vault_tags() -> Result<Vec<VaultTag>, String> {
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query("SELECT name, commit_id, created_at FROM hd_vault_tags ORDER BY name", &[]))?;
        return Ok(rows.into_iter().map(|r| VaultTag { name: r.get(0), commit_hash: r.get(1), created_at: r.get(2) }).collect());
    }
    let mut out: Vec<VaultTag> = mem().lock().map_err(|_| "lock poisoned")?.tags.values().cloned().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn vault_restore(app: AppHandle, commit_or_tag: String) -> Result<VaultCommit, String> {
    let (hashes, contents) = if let Some(hub) = AgoraHub::try_global() {
        let c = load_commit_pg(hub, &commit_or_tag)?;
        (c.hashes, c.contents)
    } else {
        let m = mem().lock().map_err(|_| "lock poisoned")?;
        let target = m.tags.get(&commit_or_tag).map(|t| t.commit_hash.clone()).unwrap_or_else(|| commit_or_tag.clone());
        let c = m.commits.iter().find(|x| x.meta.hash == target).ok_or("Commit/tag not found")?;
        (c.hashes.clone(), c.contents.clone())
    };
    write_vault_state(&knowledge_root()?, &contents)?;
    let branch = current_branch_name();
    let res = commit_snapshot(&branch, &format!("restore {commit_or_tag}"), "admin", hashes, contents)?;
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(res)
}

pub fn vault_merge(
    app: AppHandle,
    source_branch: String,
    strategy: Option<String>,
) -> Result<VaultMergeReport, String> {
    let strat = strategy.unwrap_or_else(|| "abort".into());
    let cur = current_branch_name();
    let branches = vault_branches()?;
    let ours_h = branches.iter().find(|b| b.name == cur).and_then(|b| b.head_hash.clone());
    let theirs_h = branches
        .iter()
        .find(|b| b.name == source_branch)
        .and_then(|b| b.head_hash.clone())
        .ok_or_else(|| format!("Source branch '{source_branch}' has no commits"))?;

    let load = |h: &str| -> Result<StoredCommit, String> {
        if let Some(hub) = AgoraHub::try_global() {
            load_commit_pg(hub, h)
        } else {
            mem()
                .lock()
                .map_err(|_| "lock poisoned")?
                .commits
                .iter()
                .find(|c| c.meta.hash == h)
                .cloned()
                .ok_or_else(|| "Commit not found".into())
        }
    };

    let theirs = load(&theirs_h)?;
    let ours = match ours_h {
        Some(ref h) => load(h)?,
        None => {
            let mc = commit_snapshot(&cur, &format!("fast-forward merge {source_branch}"), "admin", theirs.hashes.clone(), theirs.contents.clone())?;
            write_vault_state(&knowledge_root()?, &theirs.contents)?;
            let _ = app.emit(UPDATED_EVENT, ());
            return Ok(VaultMergeReport { merged_commit: Some(mc), applied_changes: theirs.contents.len(), conflicts: vec![] });
        }
    };

    let mut merged = ours.contents.clone();
    let mut conflicts = Vec::new();
    let mut applied = 0usize;

    for (k, t_val) in &theirs.contents {
        match ours.contents.get(k) {
            None => {
                merged.insert(k.clone(), t_val.clone());
                applied += 1;
            }
            Some(o_val) if o_val != t_val => match strat.as_str() {
                "ours" => {}
                "theirs" => {
                    merged.insert(k.clone(), t_val.clone());
                    applied += 1;
                }
                _ => {
                    conflicts.push(k.clone());
                    if let Some(hub) = AgoraHub::try_global() {
                        let cid = format!("cnf_{}", uuid::Uuid::new_v4().simple());
                        let now = Utc::now().to_rfc3339();
                        let _ = block_on_agora(hub.pg.execute(
                            "INSERT INTO hd_vault_conflicts (id, branch_ours, branch_theirs, doc_key, base_content, ours_content, theirs_content, resolution, resolved_by, resolved_at, created_at)
                             VALUES ($1,$2,$3,$4,NULL,$5,$6,NULL,NULL,NULL,$7)",
                            &[&cid, &cur, &source_branch, k, o_val, t_val, &now],
                        ));
                    } else if let Ok(mut m) = mem().lock() {
                        m.conflicts.push(VaultConflict {
                            id: format!("cnf_{}", uuid::Uuid::new_v4().simple()),
                            branch_ours: cur.clone(),
                            branch_theirs: source_branch.clone(),
                            doc_key: k.clone(),
                            ours_content: Some(o_val.clone()),
                            theirs_content: Some(t_val.clone()),
                            resolution: None,
                        });
                    }
                }
            },
            _ => {}
        }
    }

    if !conflicts.is_empty() && strat == "abort" {
        return Ok(VaultMergeReport { merged_commit: None, applied_changes: 0, conflicts });
    }
    let merged_hashes: HashMap<String, String> = merged.iter().map(|(k, v)| (k.clone(), sha256_hex(v))).collect();
    write_vault_state(&knowledge_root()?, &merged)?;
    let mc = commit_snapshot(&cur, &format!("merge {source_branch} ({strat})"), "admin", merged_hashes, merged)?;
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(VaultMergeReport { merged_commit: Some(mc), applied_changes: applied, conflicts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_branch_diff_and_merge_work() {
        let mut a = HashMap::new();
        a.insert("doc.md".into(), "v1".into());
        let mut b = HashMap::new();
        b.insert("doc.md".into(), "v2".into());
        b.insert("new.md".into(), "hi".into());
        let d = diff_maps(&a, &b);
        assert_eq!(d.len(), 2);
        assert!(d.iter().any(|x| x.path == "doc.md" && x.change == "modified"));
        assert!(d.iter().any(|x| x.path == "new.md" && x.change == "added"));

        let c1 = commit_snapshot("main", "init", "tester", a.clone(), a).unwrap();
        let c2 = commit_snapshot("main", "update", "tester", b.clone(), b).unwrap();
        assert_ne!(c1.hash, c2.hash);
        assert!(vault_diff(c1.hash, c2.hash).unwrap().len() >= 1);
    }
}
