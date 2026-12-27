//! Local Repository Code Graph & Source-Cited Memory Anchors for HiveDock.
//!
//! Absorbs the core ideas of a local Rust code graph + cited project memory:
//! - Scans repositories (Rust, TypeScript/TSX, JavaScript/JSX, Python, Go) into
//!   a local SQLite graph of files, types, functions, imports, and call edges.
//! - Anchors project memories to exact `file:symbol:line` locations with a
//!   SHA-256 content hash.
//! - Supports human-in-the-loop review (`draft` -> `approved` / `rejected`).
//! - Automatically flags memories as `stale` whenever the anchored code changes.
//!
//! Pure native Rust implementation — zero external parsers or copied code.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use regex::Regex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const UPDATED_EVENT: &str = "code-graph-updated";
const MAX_FILES: usize = 1500;
const MAX_FILE_BYTES: u64 = 512 * 1024;

static GRAPH_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn graph_guard() -> &'static Mutex<()> {
    GRAPH_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeNode {
    pub id: String,
    pub repo_path: String,
    pub file_path: String,
    pub symbol: String,
    pub kind: String, // "file" | "function" | "struct" | "class" | "interface" | "trait" | "enum"
    pub line: i64,
    pub file_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeEdge {
    pub from_id: String,
    pub to_name: String,
    pub edge_kind: String, // "import" | "call" | "defines"
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeGraphSummary {
    pub repo_path: String,
    pub files: i64,
    pub symbols: i64,
    pub edges: i64,
    pub memories_approved: i64,
    pub memories_draft: i64,
    pub memories_stale: i64,
    pub last_indexed_at: Option<String>,
    pub nodes: Vec<CodeNode>,
    pub edges_sample: Vec<CodeEdge>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeMemory {
    pub id: String,
    pub repo_path: String,
    pub file_path: String,
    pub symbol: Option<String>,
    pub line: i64,
    pub title: String,
    pub content: String,
    pub anchor_hash: String,
    pub status: String, // "draft" | "approved" | "rejected" | "stale"
    pub stale_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftCodeMemoryInput {
    pub repo_path: String,
    pub file_path: String,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default = "default_line")]
    pub line: i64,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub auto_approve: bool,
}

fn default_line() -> i64 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexReport {
    pub repo_path: String,
    pub files_scanned: usize,
    pub symbols_indexed: usize,
    pub edges_indexed: usize,
    pub newly_stale: usize,
    pub indexed_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SymbolImpact {
    pub node: CodeNode,
    pub callers: Vec<CodeNode>,
    pub memories: Vec<CodeMemory>,
}

fn db_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("code-graph.db"))
}

fn open_db() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    open_db_at(&path)
}

fn open_db_at(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("open code-graph db: {e}"))?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS cg_nodes (
            id TEXT PRIMARY KEY,
            repo_path TEXT NOT NULL,
            file_path TEXT NOT NULL,
            symbol TEXT NOT NULL,
            kind TEXT NOT NULL,
            line INTEGER NOT NULL,
            file_hash TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_cg_nodes_repo ON cg_nodes(repo_path);
        CREATE INDEX IF NOT EXISTS idx_cg_nodes_symbol ON cg_nodes(symbol);

        CREATE TABLE IF NOT EXISTS cg_edges (
            repo_path TEXT NOT NULL,
            from_id TEXT NOT NULL,
            to_name TEXT NOT NULL,
            edge_kind TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_cg_edges_repo ON cg_edges(repo_path);
        CREATE INDEX IF NOT EXISTS idx_cg_edges_to ON cg_edges(to_name);

        CREATE TABLE IF NOT EXISTS cg_memories (
            id TEXT PRIMARY KEY,
            repo_path TEXT NOT NULL,
            file_path TEXT NOT NULL,
            symbol TEXT,
            line INTEGER NOT NULL DEFAULT 1,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            anchor_hash TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'draft',
            stale_reason TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_cg_mem_repo ON cg_memories(repo_path);

        CREATE TABLE IF NOT EXISTS cg_meta (
            repo_path TEXT PRIMARY KEY,
            last_indexed_at TEXT NOT NULL
        );
        "#,
    )
    .map_err(|e| format!("init code-graph schema: {e}"))?;
    Ok(conn)
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    format!("{:x}", h.finalize())
}

fn is_code_file(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_lowercase().as_str() {
        "rs" => Some("rust"),
        "ts" | "tsx" => Some("ts"),
        "js" | "jsx" | "mjs" | "cjs" => Some("js"),
        "py" => Some("py"),
        "go" => Some("go"),
        _ => None,
    }
}

fn extract_symbols_and_imports(lang: &str, source: &str) -> (Vec<(String, String, i64)>, Vec<String>) {
    // Returns ([(symbol, kind, line)], [imported_or_called_names])
    let mut defs = Vec::new();
    let mut refs = HashSet::new();

    let rs_fn = Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let rs_ty = Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(struct|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let rs_use = Regex::new(r"^\s*use\s+([^;]+);").unwrap();

    let ts_fn = Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let ts_ty = Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(class|interface|type)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let ts_imp = Regex::new(r#"from\s+['"]([^'"]+)['"]"#).unwrap();

    let py_def = Regex::new(r"^\s*(?:async\s+)?(def|class)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let py_imp = Regex::new(r"^\s*(?:from\s+([A-Za-z0-9_.]+)\s+import|import\s+([A-Za-z0-9_.]+))").unwrap();

    let go_fn = Regex::new(r"^func\s+(?:\([^)]*\)\s+)?([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let go_ty = Regex::new(r"^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+(struct|interface)").unwrap();

    for (idx, line) in source.lines().enumerate() {
        let ln = (idx + 1) as i64;
        match lang {
            "rust" => {
                if let Some(c) = rs_fn.captures(line) {
                    defs.push((c[1].to_string(), "function".into(), ln));
                } else if let Some(c) = rs_ty.captures(line) {
                    defs.push((c[2].to_string(), c[1].to_string(), ln));
                } else if let Some(c) = rs_use.captures(line) {
                    refs.insert(c[1].trim().to_string());
                }
            }
            "ts" | "js" => {
                if let Some(c) = ts_fn.captures(line) {
                    defs.push((c[1].to_string(), "function".into(), ln));
                } else if let Some(c) = ts_ty.captures(line) {
                    defs.push((c[2].to_string(), c[1].to_string(), ln));
                } else if let Some(c) = ts_imp.captures(line) {
                    refs.insert(c[1].to_string());
                }
            }
            "py" => {
                if let Some(c) = py_def.captures(line) {
                    let kind = if &c[1] == "class" { "class" } else { "function" };
                    defs.push((c[2].to_string(), kind.into(), ln));
                } else if let Some(c) = py_imp.captures(line) {
                    if let Some(m) = c.get(1).or_else(|| c.get(2)) {
                        refs.insert(m.as_str().to_string());
                    }
                }
            }
            "go" => {
                if let Some(c) = go_fn.captures(line) {
                    defs.push((c[1].to_string(), "function".into(), ln));
                } else if let Some(c) = go_ty.captures(line) {
                    defs.push((c[1].to_string(), c[2].to_string(), ln));
                }
            }
            _ => {}
        }
    }

    (defs, refs.into_iter().collect())
}

fn index_repo_with_conn(conn: &Connection, repo_path: &str) -> Result<IndexReport, String> {
    let root = PathBuf::from(repo_path);
    if !root.is_dir() {
        return Err(format!("Repository directory does not exist: {repo_path}"));
    }
    let repo_key = fs::canonicalize(&root)
        .unwrap_or(root.clone())
        .to_string_lossy()
        .to_string();

    let mut file_hashes: HashMap<String, String> = HashMap::new();
    let mut stack = vec![root.clone()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        if files.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "dist" | "__pycache__" | ".git") {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if let Some(lang) = is_code_file(&p) {
                if let Ok(meta) = fs::metadata(&p) {
                    if meta.len() <= MAX_FILE_BYTES {
                        files.push((p, lang));
                    }
                }
            }
        }
    }

    conn.execute("DELETE FROM cg_nodes WHERE repo_path = ?1", params![&repo_key]).map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM cg_edges WHERE repo_path = ?1", params![&repo_key]).map_err(|e| e.to_string())?;

    let mut symbols_indexed = 0usize;
    let mut edges_indexed = 0usize;

    for (path, lang) in &files {
        let Ok(source) = fs::read_to_string(path) else { continue };
        let rel = path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        let fhash = sha256_hex(&source);
        file_hashes.insert(rel.clone(), fhash.clone());

        let file_node_id = format!("file:{rel}");
        conn.execute(
            "INSERT OR REPLACE INTO cg_nodes (id, repo_path, file_path, symbol, kind, line, file_hash) VALUES (?1, ?2, ?3, ?4, 'file', 1, ?5)",
            params![&file_node_id, &repo_key, &rel, &rel, &fhash],
        )
        .map_err(|e| e.to_string())?;

        let (defs, imports) = extract_symbols_and_imports(lang, &source);
        for (sym, kind, ln) in defs {
            let sid = format!("{rel}:{sym}:{ln}");
            conn.execute(
                "INSERT OR REPLACE INTO cg_nodes (id, repo_path, file_path, symbol, kind, line, file_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![&sid, &repo_key, &rel, &sym, &kind, ln, &fhash],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO cg_edges (repo_path, from_id, to_name, edge_kind) VALUES (?1, ?2, ?3, 'defines')",
                params![&repo_key, &file_node_id, &sym],
            )
            .map_err(|e| e.to_string())?;
            symbols_indexed += 1;
            edges_indexed += 1;
        }
        for imp in imports {
            conn.execute(
                "INSERT INTO cg_edges (repo_path, from_id, to_name, edge_kind) VALUES (?1, ?2, ?3, 'import')",
                params![&repo_key, &file_node_id, &imp],
            )
            .map_err(|e| e.to_string())?;
            edges_indexed += 1;
        }
    }

    // Automatic stale memory detection!
    let mut mem_stmt = conn
        .prepare("SELECT id, file_path, anchor_hash, status FROM cg_memories WHERE repo_path = ?1 AND status = 'approved'")
        .map_err(|e| e.to_string())?;
    let mems: Vec<(String, String, String, String)> = mem_stmt
        .query_map(params![&repo_key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(mem_stmt);

    let now = Utc::now().to_rfc3339();
    let mut newly_stale = 0usize;
    for (mid, fpath, old_hash, _status) in mems {
        let reason = match file_hashes.get(&fpath) {
            None => Some(format!("Anchored file '{fpath}' no longer exists in repository")),
            Some(new_hash) if new_hash != &old_hash => {
                Some(format!("Anchored file '{fpath}' changed (hash {} -> {})", &old_hash[..8.min(old_hash.len())], &new_hash[..8.min(new_hash.len())]))
            }
            _ => None,
        };
        if let Some(r) = reason {
            conn.execute(
                "UPDATE cg_memories SET status = 'stale', stale_reason = ?2, updated_at = ?3 WHERE id = ?1",
                params![mid, r, now],
            )
            .map_err(|e| e.to_string())?;
            newly_stale += 1;
        }
    }

    conn.execute(
        "INSERT OR REPLACE INTO cg_meta (repo_path, last_indexed_at) VALUES (?1, ?2)",
        params![&repo_key, &now],
    )
    .map_err(|e| e.to_string())?;

    Ok(IndexReport {
        repo_path: repo_key,
        files_scanned: files.len(),
        symbols_indexed,
        edges_indexed,
        newly_stale,
        indexed_at: now,
    })
}

fn row_to_mem(r: &rusqlite::Row<'_>) -> rusqlite::Result<CodeMemory> {
    Ok(CodeMemory {
        id: r.get(0)?,
        repo_path: r.get(1)?,
        file_path: r.get(2)?,
        symbol: r.get(3)?,
        line: r.get(4)?,
        title: r.get(5)?,
        content: r.get(6)?,
        anchor_hash: r.get(7)?,
        status: r.get(8)?,
        stale_reason: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn code_graph_index(app: AppHandle, repo_path: String) -> Result<IndexReport, String> {
    let report = {
        let _g = graph_guard().lock().map_err(|_| "code graph lock poisoned".to_string())?;
        let conn = open_db()?;
        index_repo_with_conn(&conn, &repo_path)?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(report)
}

pub fn code_graph_summary(repo_path: Option<String>, q: Option<String>) -> Result<CodeGraphSummary, String> {
    let _g = graph_guard().lock().map_err(|_| "code graph lock poisoned".to_string())?;
    let conn = open_db()?;
    let target = match repo_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => fs::canonicalize(&p).unwrap_or_else(|_| PathBuf::from(p)).to_string_lossy().to_string(),
        None => conn
            .query_row("SELECT repo_path FROM cg_meta ORDER BY last_indexed_at DESC LIMIT 1", [], |r| r.get(0))
            .unwrap_or_default(),
    };
    if target.is_empty() {
        return Ok(CodeGraphSummary {
            repo_path: String::new(),
            files: 0,
            symbols: 0,
            edges: 0,
            memories_approved: 0,
            memories_draft: 0,
            memories_stale: 0,
            last_indexed_at: None,
            nodes: vec![],
            edges_sample: vec![],
        });
    }

    let files: i64 = conn.query_row("SELECT COUNT(*) FROM cg_nodes WHERE repo_path = ?1 AND kind = 'file'", params![&target], |r| r.get(0)).unwrap_or(0);
    let symbols: i64 = conn.query_row("SELECT COUNT(*) FROM cg_nodes WHERE repo_path = ?1 AND kind != 'file'", params![&target], |r| r.get(0)).unwrap_or(0);
    let edges: i64 = conn.query_row("SELECT COUNT(*) FROM cg_edges WHERE repo_path = ?1", params![&target], |r| r.get(0)).unwrap_or(0);
    let memories_approved: i64 = conn.query_row("SELECT COUNT(*) FROM cg_memories WHERE repo_path = ?1 AND status = 'approved'", params![&target], |r| r.get(0)).unwrap_or(0);
    let memories_draft: i64 = conn.query_row("SELECT COUNT(*) FROM cg_memories WHERE repo_path = ?1 AND status = 'draft'", params![&target], |r| r.get(0)).unwrap_or(0);
    let memories_stale: i64 = conn.query_row("SELECT COUNT(*) FROM cg_memories WHERE repo_path = ?1 AND status = 'stale'", params![&target], |r| r.get(0)).unwrap_or(0);
    let last_indexed_at: Option<String> = conn.query_row("SELECT last_indexed_at FROM cg_meta WHERE repo_path = ?1", params![&target], |r| r.get(0)).ok();

    let like = format!("%{}%", q.unwrap_or_default().trim().to_lowercase());
    let mut nstmt = conn
        .prepare("SELECT id, repo_path, file_path, symbol, kind, line, file_hash FROM cg_nodes WHERE repo_path = ?1 AND kind != 'file' AND (LOWER(symbol) LIKE ?2 OR LOWER(file_path) LIKE ?2) ORDER BY file_path, line LIMIT 150")
        .map_err(|e| e.to_string())?;
    let nodes = nstmt
        .query_map(params![&target, &like], |r| {
            Ok(CodeNode {
                id: r.get(0)?,
                repo_path: r.get(1)?,
                file_path: r.get(2)?,
                symbol: r.get(3)?,
                kind: r.get(4)?,
                line: r.get(5)?,
                file_hash: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    let mut estmt = conn
        .prepare("SELECT from_id, to_name, edge_kind FROM cg_edges WHERE repo_path = ?1 LIMIT 200")
        .map_err(|e| e.to_string())?;
    let edges_sample = estmt
        .query_map(params![&target], |r| {
            Ok(CodeEdge {
                from_id: r.get(0)?,
                to_name: r.get(1)?,
                edge_kind: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    Ok(CodeGraphSummary {
        repo_path: target,
        files,
        symbols,
        edges,
        memories_approved,
        memories_draft,
        memories_stale,
        last_indexed_at,
        nodes,
        edges_sample,
    })
}

pub fn code_graph_list_memories(repo_path: Option<String>, status: Option<String>) -> Result<Vec<CodeMemory>, String> {
    let _g = graph_guard().lock().map_err(|_| "code graph lock poisoned".to_string())?;
    let conn = open_db()?;
    let mut clauses = Vec::new();
    let mut bind: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(p) = repo_path.filter(|s| !s.trim().is_empty()) {
        let canon = fs::canonicalize(&p).unwrap_or_else(|_| PathBuf::from(p)).to_string_lossy().to_string();
        clauses.push("repo_path = ?".to_string());
        bind.push(canon.into());
    }
    if let Some(st) = status.filter(|s| !s.trim().is_empty() && s != "all") {
        clauses.push("status = ?".to_string());
        bind.push(st.into());
    }
    let where_sql = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
    let sql = format!("SELECT id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, stale_reason, created_at, updated_at FROM cg_memories {where_sql} ORDER BY updated_at DESC LIMIT 200");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind.iter()), row_to_mem)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn code_graph_draft_memory(app: AppHandle, input: DraftCodeMemoryInput) -> Result<CodeMemory, String> {
    let mem = {
        let _g = graph_guard().lock().map_err(|_| "code graph lock poisoned".to_string())?;
        let conn = open_db()?;
        let repo_key = fs::canonicalize(&input.repo_path)
            .unwrap_or_else(|_| PathBuf::from(&input.repo_path))
            .to_string_lossy()
            .to_string();
        let abs = PathBuf::from(&repo_key).join(&input.file_path);
        let anchor_hash = fs::read_to_string(&abs)
            .map(|c| sha256_hex(&c))
            .unwrap_or_else(|_| sha256_hex(&input.file_path));
        let id = format!("cm-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();
        let status = if input.auto_approve { "approved" } else { "draft" };
        conn.execute(
            "INSERT INTO cg_memories (id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, stale_reason, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, ?10, ?11)",
            params![id, repo_key, input.file_path, input.symbol, input.line, input.title, input.content, anchor_hash, status, now, now],
        )
        .map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, stale_reason, created_at, updated_at FROM cg_memories WHERE id = ?1",
            params![id],
            row_to_mem,
        )
        .map_err(|e| e.to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(mem)
}

/// Generate an AOCI-CODE style FRAS (File, Relationships, API, Security/Stability)
/// whole-system context map and persist it to `<repo>/.aoci/fras.txt`.
pub fn code_graph_export_fras(repo_path: String) -> Result<String, String> {
    let _g = graph_guard().lock().map_err(|_| "code graph lock poisoned".to_string())?;
    let conn = open_db()?;
    let canon = fs::canonicalize(&repo_path)
        .unwrap_or_else(|_| PathBuf::from(&repo_path))
        .to_string_lossy()
        .to_string();

    let mut fstmt = conn
        .prepare("SELECT DISTINCT file_path FROM cg_nodes WHERE repo_path = ?1 ORDER BY file_path")
        .map_err(|e| e.to_string())?;
    let files: Vec<String> = fstmt
        .query_map(params![&canon], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    let mut out = vec![
        format!("# AOCI FRAS Whole-System Context Map"),
        format!("# Repository: {canon}"),
        format!("# Generated: {}", Utc::now().to_rfc3339()),
        String::new(),
    ];

    for file in &files {
        let mut sstmt = conn
            .prepare("SELECT symbol, kind, line FROM cg_nodes WHERE repo_path = ?1 AND file_path = ?2 AND kind != 'file' ORDER BY line")
            .map_err(|e| e.to_string())?;
        let syms: Vec<String> = sstmt
            .query_map(params![&canon, file], |r| {
                Ok(format!("{} {}:L{}", r.get::<_, String>(1)?, r.get::<_, String>(0)?, r.get::<_, i64>(2)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        let mut estmt = conn
            .prepare("SELECT DISTINCT to_name FROM cg_edges WHERE repo_path = ?1 AND from_id = ?2 AND edge_kind = 'import' LIMIT 16")
            .map_err(|e| e.to_string())?;
        let fid = format!("file:{file}");
        let imps: Vec<String> = estmt
            .query_map(params![&canon, &fid], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        out.push(format!("F: {file}"));
        if !imps.is_empty() {
            out.push(format!("R: imports [{}]", imps.join(", ")));
        }
        if !syms.is_empty() {
            out.push(format!("A: {}", syms.join(" | ")));
        }
        out.push("S: local-indexed".to_string());
        out.push(String::new());
    }

    let fras = out.join("\n");
    let aoci_dir = PathBuf::from(&canon).join(".aoci");
    if fs::create_dir_all(&aoci_dir).is_ok() {
        let _ = fs::write(aoci_dir.join("fras.txt"), &fras);
    }
    Ok(fras)
}

pub fn code_graph_review_memory(app: AppHandle, id: String, action: String) -> Result<CodeMemory, String> {
    let mem = {
        let _g = graph_guard().lock().map_err(|_| "code graph lock poisoned".to_string())?;
        let conn = open_db()?;
        let next_status = match action.as_str() {
            "approve" | "approved" => "approved",
            "reject" | "rejected" => "rejected",
            "revalidate" => "approved",
            other => return Err(format!("Unsupported review action '{other}'")),
        };
        let now = Utc::now().to_rfc3339();
        if action == "revalidate" {
            let (repo_path, fpath): (String, String) = conn
                .query_row("SELECT repo_path, file_path FROM cg_memories WHERE id = ?1", params![&id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?;
            let abs = PathBuf::from(&repo_path).join(&fpath);
            let new_hash = fs::read_to_string(&abs).map(|c| sha256_hex(&c)).unwrap_or_default();
            conn.execute(
                "UPDATE cg_memories SET status = 'approved', anchor_hash = ?2, stale_reason = NULL, updated_at = ?3 WHERE id = ?1",
                params![&id, new_hash, now],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE cg_memories SET status = ?2, stale_reason = NULL, updated_at = ?3 WHERE id = ?1",
                params![&id, next_status, now],
            )
            .map_err(|e| e.to_string())?;
        }
        conn.query_row(
            "SELECT id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, stale_reason, created_at, updated_at FROM cg_memories WHERE id = ?1",
            params![&id],
            row_to_mem,
        )
        .map_err(|e| e.to_string())?
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(mem)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_rust_symbols_and_detects_stale_memories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lib.rs");
        fs::write(&file, "pub struct Engine;\npub fn start_engine() {}\n").unwrap();
        let conn = open_db_at(&dir.path().join("cg.db")).unwrap();

        let report = index_repo_with_conn(&conn, dir.path().to_str().unwrap()).unwrap();
        assert_eq!(report.files_scanned, 1);
        assert_eq!(report.symbols_indexed, 2);

        let hash = sha256_hex(&fs::read_to_string(&file).unwrap());
        conn.execute(
            "INSERT INTO cg_memories (id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, created_at, updated_at)
             VALUES ('m1', ?1, 'lib.rs', 'start_engine', 2, 'Startup note', 'Must run before worker', ?2, 'approved', 'now', 'now')",
            params![report.repo_path, hash],
        ).unwrap();

        // Modify anchored file -> re-index must flag memory as stale.
        fs::write(&file, "pub struct Engine;\npub fn start_engine_v2() {}\n").unwrap();
        let report2 = index_repo_with_conn(&conn, dir.path().to_str().unwrap()).unwrap();
        assert_eq!(report2.newly_stale, 1);

        let status: String = conn.query_row("SELECT status FROM cg_memories WHERE id = 'm1'", [], |r| r.get(0)).unwrap();
        assert_eq!(status, "stale");
    }
}
