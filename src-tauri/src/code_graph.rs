//! Local Repository Code Graph, Impact Analysis & Source-Cited Memory Anchors.
//!
//! Zero `rusqlite`: persisted natively in Agora PostgreSQL (`hd_code_repos`,
//! `hd_code_nodes`, `hd_code_edges`, `hd_code_memories`) when connected, or
//! an in-memory store for offline unit tests.
//!
//! Adds Hyperfide-style intelligence queries: `code_graph_neighbors`,
//! `code_graph_shortest_path`, `code_graph_affected_by`, `code_graph_survey`,
//! `code_graph_routes`, `code_graph_test_impact`, and token-budgeted
//! `code_graph_context` with explicit `omitted` counter.

use crate::agora::{block_on_agora, AgoraHub, PgInt};
use crate::web_runtime::{AppHandle, Emitter};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "code-graph-updated";
const MAX_FILES: usize = 1500;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const CODE_EXTS: &[&str] = &["rs", "ts", "tsx", "js", "jsx", "mjs", "py", "go"];
const IGNORE_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", ".next", "__pycache__"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeNode {
    pub id: String,
    pub repo_path: String,
    pub file_path: String,
    pub symbol: String,
    pub kind: String,
    pub line: i64,
    pub file_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeEdge {
    pub from_id: String,
    pub to_name: String,
    pub edge_kind: String,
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
    pub status: String,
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

fn default_line() -> i64 { 1 }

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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BudgetedContext {
    pub markdown: String,
    pub included: usize,
    pub omitted: usize,
    pub estimated_tokens: usize,
}

#[derive(Default)]
struct MemGraph {
    nodes: Vec<CodeNode>,
    edges: Vec<(String, CodeEdge)>, // (repo_path, edge)
    memories: Vec<CodeMemory>,
    last_indexed: HashMap<String, String>,
}

fn mem() -> &'static Mutex<MemGraph> {
    static S: OnceLock<Mutex<MemGraph>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(MemGraph::default()))
}

fn sha256_bytes(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn git_head(repo: &Path) -> Option<String> {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(repo)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn collect_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                if !IGNORE_DIRS.contains(&name.as_str()) {
                    stack.push(p);
                }
            } else if let Some(ext) = p.extension().and_then(|x| x.to_str()) {
                if CODE_EXTS.contains(&ext.to_lowercase().as_str()) {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

fn parse_symbols_and_edges(repo: &str, rel: &str, source: &str, file_hash: &str) -> (Vec<CodeNode>, Vec<CodeEdge>) {
    let sym_re = Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:export\s+)?(?:async\s+)?(?:fn|struct|enum|trait|function|class|interface|def)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let call_re = Regex::new(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\(").unwrap();

    let file_id = format!("{repo}:{rel}:<file>");
    let mut nodes = vec![CodeNode {
        id: file_id.clone(),
        repo_path: repo.into(),
        file_path: rel.into(),
        symbol: rel.into(),
        kind: "file".into(),
        line: 1,
        file_hash: file_hash.into(),
    }];
    let mut edges = Vec::new();
    let mut seen_calls = HashSet::new();

    for (idx, line) in source.lines().enumerate() {
        if let Some(c) = sym_re.captures(line) {
            let sym = c[1].to_string();
            let kind = if line.contains("struct ") { "struct" }
                else if line.contains("enum ") { "enum" }
                else if line.contains("trait ") { "trait" }
                else if line.contains("interface ") { "interface" }
                else if line.contains("class ") { "class" }
                else { "function" };
            let nid = format!("{repo}:{rel}:{sym}:{}", idx + 1);
            edges.push(CodeEdge { from_id: file_id.clone(), to_name: sym.clone(), edge_kind: "defines".into() });
            nodes.push(CodeNode {
                id: nid,
                repo_path: repo.into(),
                file_path: rel.into(),
                symbol: sym,
                kind: kind.into(),
                line: (idx + 1) as i64,
                file_hash: file_hash.into(),
            });
        }
        if seen_calls.len() < 80 {
            for c in call_re.captures_iter(line) {
                let target = c[1].to_string();
                if target.len() >= 3 && !matches!(target.as_str(), "if" | "for" | "while" | "match" | "return" | "println" | "format") && seen_calls.insert(target.clone()) {
                    edges.push(CodeEdge { from_id: file_id.clone(), to_name: target, edge_kind: "call".into() });
                }
            }
        }
    }
    (nodes, edges)
}

pub fn code_graph_index(app: AppHandle, repo_path: String) -> Result<IndexReport, String> {
    let root = Path::new(repo_path.trim());
    if !root.is_dir() {
        return Err(format!("Repository directory does not exist: {repo_path}"));
    }
    let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let repo_s = canon.to_string_lossy().to_string();
    let files = collect_files(&canon);
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut file_hashes: HashMap<String, String> = HashMap::new();

    for f in &files {
        let Ok(meta) = fs::metadata(f) else { continue };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(f) else { continue };
        let hash = sha256_bytes(&bytes);
        let rel = f.strip_prefix(&canon).unwrap_or(f).to_string_lossy().replace('\\', "/");
        let source = String::from_utf8_lossy(&bytes);
        let (ns, es) = parse_symbols_and_edges(&repo_s, &rel, &source, &hash);
        file_hashes.insert(rel, hash);
        nodes.extend(ns);
        edges.extend(es);
    }

    let now = Utc::now().to_rfc3339();
    let head = git_head(&canon);
    let mut newly_stale = 0usize;

    if let Some(hub) = AgoraHub::try_global() {
        let rid = format!("cgr_{}", sha256_bytes(repo_s.as_bytes())[..12].to_string());
        let fc = PgInt(files.len() as i64);
        let sc = PgInt(nodes.len() as i64);
        let ec = PgInt(edges.len() as i64);
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_code_repos (id, repo_path, commit_sha, files_count, symbols_count, edges_count, last_indexed_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7)
             ON CONFLICT (repo_path) DO UPDATE SET commit_sha=$3, files_count=$4, symbols_count=$5, edges_count=$6, last_indexed_at=$7",
            &[&rid, &repo_s, &head, &fc, &sc, &ec, &now],
        ))?;
        let _ = block_on_agora(hub.pg.execute("DELETE FROM hd_code_nodes WHERE repo_path = $1", &[&repo_s]));
        let _ = block_on_agora(hub.pg.execute("DELETE FROM hd_code_edges WHERE repo_path = $1", &[&repo_s]));
        for n in nodes.iter().take(400) {
            let line_p = PgInt(n.line);
            let _ = block_on_agora(hub.pg.execute(
                "INSERT INTO hd_code_nodes (id, repo_path, file_path, symbol, kind, signature, line, file_hash)
                 VALUES ($1,$2,$3,$4,$5,'',$6,$7)",
                &[&n.id, &n.repo_path, &n.file_path, &n.symbol, &n.kind, &line_p, &n.file_hash],
            ));
        }
        for e in edges.iter().take(600) {
            let eid = format!("cge_{}", uuid::Uuid::new_v4().simple());
            let _ = block_on_agora(hub.pg.execute(
                "INSERT INTO hd_code_edges (id, repo_path, from_id, to_name, edge_kind) VALUES ($1,$2,$3,$4,$5)",
                &[&eid, &repo_s, &e.from_id, &e.to_name, &e.edge_kind],
            ));
        }
        // Detect stale memories
        let mems = code_graph_list_memories(Some(repo_s.clone()), None)?;
        for m in mems {
            if let Some(new_h) = file_hashes.get(&m.file_path) {
                if new_h != &m.anchor_hash && m.status == "approved" {
                    newly_stale += 1;
                    let reason = format!("File changed (anchor {} != live {})", &m.anchor_hash[..8.min(m.anchor_hash.len())], &new_h[..8]);
                    let _ = block_on_agora(hub.pg.execute(
                        "UPDATE hd_code_memories SET status='stale', stale_reason=$1, updated_at=$2 WHERE id=$3",
                        &[&reason, &now, &m.id],
                    ));
                }
            }
        }
    } else {
        let mut g = mem().lock().map_err(|_| "lock poisoned")?;
        g.nodes.retain(|n| n.repo_path != repo_s);
        g.edges.retain(|(rp, _)| rp != &repo_s);
        g.nodes.extend(nodes.clone());
        g.edges.extend(edges.iter().cloned().map(|e| (repo_s.clone(), e)));
        g.last_indexed.insert(repo_s.clone(), now.clone());
        for m in g.memories.iter_mut().filter(|m| m.repo_path == repo_s) {
            if let Some(new_h) = file_hashes.get(&m.file_path) {
                if new_h != &m.anchor_hash && m.status == "approved" {
                    newly_stale += 1;
                    m.status = "stale".into();
                    m.stale_reason = Some(format!("File hash changed since approval ({})", &new_h[..8]));
                    m.updated_at = now.clone();
                }
            }
        }
    }

    let _ = app.emit(UPDATED_EVENT, ());
    Ok(IndexReport {
        repo_path: repo_s,
        files_scanned: files.len(),
        symbols_indexed: nodes.len(),
        edges_indexed: edges.len(),
        newly_stale,
        indexed_at: now,
    })
}

pub fn code_graph_summary(repo_path: Option<String>, q: Option<String>) -> Result<CodeGraphSummary, String> {
    let q_l = q.unwrap_or_default().to_lowercase();
    let (nodes, edges_sample, last_indexed_at, rp) = if let Some(hub) = AgoraHub::try_global() {
        let rp = repo_path.unwrap_or_default();
        let nrows = block_on_agora(hub.pg.query(
            "SELECT id, repo_path, file_path, symbol, kind, line, file_hash FROM hd_code_nodes LIMIT 500",
            &[],
        ))?;
        let all_n: Vec<CodeNode> = nrows
            .into_iter()
            .map(|r| CodeNode {
                id: r.get(0),
                repo_path: r.get(1),
                file_path: r.get(2),
                symbol: r.get(3),
                kind: r.get(4),
                line: r.get::<_, PgInt>(5).0,
                file_hash: r.get(6),
            })
            .filter(|n| rp.is_empty() || n.repo_path == rp)
            .collect();
        let erows = block_on_agora(hub.pg.query(
            "SELECT from_id, to_name, edge_kind FROM hd_code_edges LIMIT 200",
            &[],
        ))?;
        let es: Vec<CodeEdge> = erows.into_iter().map(|r| CodeEdge { from_id: r.get(0), to_name: r.get(1), edge_kind: r.get(2) }).collect();
        let resolved = if rp.is_empty() { all_n.first().map(|n| n.repo_path.clone()).unwrap_or_default() } else { rp };
        (all_n, es, None, resolved)
    } else {
        let g = mem().lock().map_err(|_| "lock poisoned")?;
        let rp = repo_path.filter(|s| !s.is_empty()).or_else(|| g.last_indexed.keys().next().cloned()).unwrap_or_default();
        let ns: Vec<CodeNode> = g.nodes.iter().filter(|n| rp.is_empty() || n.repo_path == rp).cloned().collect();
        let es: Vec<CodeEdge> = g.edges.iter().filter(|(r, _)| rp.is_empty() || r == &rp).map(|(_, e)| e.clone()).take(200).collect();
        let ts = g.last_indexed.get(&rp).cloned();
        (ns, es, ts, rp)
    };

    let mems = code_graph_list_memories(if rp.is_empty() { None } else { Some(rp.clone()) }, None)?;
    let files = nodes.iter().filter(|n| n.kind == "file").count() as i64;
    let symbols = nodes.iter().filter(|n| n.kind != "file").count() as i64;
    let filtered_nodes: Vec<CodeNode> = nodes
        .into_iter()
        .filter(|n| q_l.is_empty() || n.symbol.to_lowercase().contains(&q_l) || n.file_path.to_lowercase().contains(&q_l))
        .take(200)
        .collect();

    Ok(CodeGraphSummary {
        repo_path: rp,
        files,
        symbols,
        edges: edges_sample.len() as i64,
        memories_approved: mems.iter().filter(|m| m.status == "approved").count() as i64,
        memories_draft: mems.iter().filter(|m| m.status == "draft").count() as i64,
        memories_stale: mems.iter().filter(|m| m.status == "stale").count() as i64,
        last_indexed_at,
        nodes: filtered_nodes,
        edges_sample,
    })
}

pub fn code_graph_list_memories(repo_path: Option<String>, status: Option<String>) -> Result<Vec<CodeMemory>, String> {
    let rf = repo_path.filter(|s| !s.is_empty());
    let sf = status.filter(|s| !s.is_empty() && s != "all");
    if let Some(hub) = AgoraHub::try_global() {
        let rows = block_on_agora(hub.pg.query(
            "SELECT id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, stale_reason, created_at, updated_at
             FROM hd_code_memories ORDER BY updated_at DESC LIMIT 200",
            &[],
        ))?;
        return Ok(rows
            .into_iter()
            .map(|r| CodeMemory {
                id: r.get(0),
                repo_path: r.get(1),
                file_path: r.get(2),
                symbol: r.get(3),
                line: r.get::<_, PgInt>(4).0,
                title: r.get(5),
                content: r.get(6),
                anchor_hash: r.get(7),
                status: r.get(8),
                stale_reason: r.get(9),
                created_at: r.get(10),
                updated_at: r.get(11),
            })
            .filter(|m| rf.as_deref().map_or(true, |rp| m.repo_path == rp))
            .filter(|m| sf.as_deref().map_or(true, |st| m.status == st))
            .collect());
    }
    Ok(mem()
        .lock()
        .map_err(|_| "lock poisoned")?
        .memories
        .iter()
        .filter(|m| rf.as_deref().map_or(true, |rp| m.repo_path == rp))
        .filter(|m| sf.as_deref().map_or(true, |st| m.status == st))
        .cloned()
        .collect())
}

pub fn code_graph_draft_memory(app: AppHandle, input: DraftCodeMemoryInput) -> Result<CodeMemory, String> {
    let full = Path::new(&input.repo_path).join(&input.file_path);
    let anchor_hash = fs::read(&full).map(|b| sha256_bytes(&b)).unwrap_or_else(|_| sha256_bytes(input.content.as_bytes()));
    let id = format!("cm-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let now = Utc::now().to_rfc3339();
    let status = if input.auto_approve { "approved" } else { "draft" };
    let commit_sha = git_head(Path::new(&input.repo_path));
    let m = CodeMemory {
        id: id.clone(),
        repo_path: input.repo_path,
        file_path: input.file_path,
        symbol: input.symbol,
        line: input.line.max(1),
        title: input.title.trim().into(),
        content: input.content.trim().into(),
        anchor_hash,
        status: status.into(),
        stale_reason: None,
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    if let Some(hub) = AgoraHub::try_global() {
        let lp = PgInt(m.line);
        block_on_agora(hub.pg.execute(
            "INSERT INTO hd_code_memories (id, repo_path, file_path, symbol, line, commit_sha, title, content, anchor_hash, status, stale_reason, created_at, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULL,$11,$12)",
            &[&m.id, &m.repo_path, &m.file_path, &m.symbol, &lp, &commit_sha, &m.title, &m.content, &m.anchor_hash, &m.status, &now, &now],
        ))?;
    } else {
        mem().lock().map_err(|_| "lock poisoned")?.memories.insert(0, m.clone());
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(m)
}

pub fn code_graph_review_memory(app: AppHandle, id: String, action: String) -> Result<CodeMemory, String> {
    let new_status = match action.as_str() {
        "approve" | "revalidate" => "approved",
        "reject" => "rejected",
        other => return Err(format!("Unknown review action '{other}'")),
    };
    let now = Utc::now().to_rfc3339();
    if let Some(hub) = AgoraHub::try_global() {
        let all = code_graph_list_memories(None, None)?;
        let mut target = all.into_iter().find(|m| m.id == id).ok_or("Memory not found")?;
        if action == "revalidate" {
            let full = Path::new(&target.repo_path).join(&target.file_path);
            if let Ok(bytes) = fs::read(&full) {
                target.anchor_hash = sha256_bytes(&bytes);
            }
        }
        target.status = new_status.into();
        target.stale_reason = None;
        target.updated_at = now.clone();
        block_on_agora(hub.pg.execute(
            "UPDATE hd_code_memories SET status=$1, anchor_hash=$2, stale_reason=NULL, updated_at=$3 WHERE id=$4",
            &[&target.status, &target.anchor_hash, &now, &id],
        ))?;
        let _ = app.emit(UPDATED_EVENT, ());
        return Ok(target);
    }
    let mut g = mem().lock().map_err(|_| "lock poisoned")?;
    let m = g.memories.iter_mut().find(|x| x.id == id).ok_or("Memory not found")?;
    if action == "revalidate" {
        if let Ok(bytes) = fs::read(Path::new(&m.repo_path).join(&m.file_path)) {
            m.anchor_hash = sha256_bytes(&bytes);
        }
    }
    m.status = new_status.into();
    m.stale_reason = None;
    m.updated_at = now;
    let out = m.clone();
    drop(g);
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(out)
}

pub fn code_graph_export_fras(repo_path: String) -> Result<String, String> {
    let sum = code_graph_summary(Some(repo_path.clone()), None)?;
    let mut out = vec![format!("# AOCI FRAS Map — {repo_path}")];
    for n in sum.nodes.iter().take(120) {
        out.push(format!("F: {} | {} {} (line {})", n.file_path, n.kind, n.symbol, n.line));
    }
    Ok(out.join("\n"))
}

// ── Hyperfide-style intelligence queries ─────────────────────────────────────

pub fn code_graph_neighbors(repo_path: &str, symbol: &str) -> Result<Vec<String>, String> {
    let sum = code_graph_summary(Some(repo_path.to_string()), None)?;
    let mut out = Vec::new();
    for e in sum.edges_sample {
        if e.from_id.contains(symbol) {
            out.push(e.to_name);
        } else if e.to_name == symbol {
            out.push(e.from_id);
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub fn code_graph_shortest_path(repo_path: &str, from: &str, to: &str) -> Result<Option<Vec<String>>, String> {
    let sum = code_graph_summary(Some(repo_path.to_string()), None)?;
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for e in sum.edges_sample {
        adj.entry(e.from_id.clone()).or_default().push(e.to_name.clone());
    }
    let mut q = VecDeque::new();
    let mut visited = HashSet::new();
    q.push_back(vec![from.to_string()]);
    visited.insert(from.to_string());
    while let Some(path) = q.pop_front() {
        let cur = path.last().unwrap();
        if cur == to {
            return Ok(Some(path));
        }
        if path.len() >= 6 {
            continue;
        }
        if let Some(nbrs) = adj.get(cur) {
            for n in nbrs {
                if visited.insert(n.clone()) {
                    let mut next = path.clone();
                    next.push(n.clone());
                    q.push_back(next);
                }
            }
        }
    }
    Ok(None)
}

pub fn code_graph_affected_by(repo_path: &str, symbol: &str) -> Result<Vec<String>, String> {
    code_graph_neighbors(repo_path, symbol)
}

pub fn code_graph_survey(repo_path: &str) -> Result<String, String> {
    let sum = code_graph_summary(Some(repo_path.to_string()), None)?;
    Ok(sum
        .nodes
        .iter()
        .filter(|n| n.kind != "file")
        .take(150)
        .map(|n| format!("{} {} ({}:{})", n.kind, n.symbol, n.file_path, n.line))
        .collect::<Vec<_>>()
        .join("\n"))
}

pub fn code_graph_routes(repo_path: &str) -> Result<Vec<String>, String> {
    let sum = code_graph_summary(Some(repo_path.to_string()), None)?;
    Ok(sum
        .nodes
        .into_iter()
        .filter(|n| n.file_path.contains("server") || n.file_path.contains("route") || n.file_path.contains("http"))
        .map(|n| format!("{}:{} {}", n.file_path, n.line, n.symbol))
        .collect())
}

pub fn code_graph_test_impact(repo_path: &str, symbol: &str) -> Result<Vec<String>, String> {
    let affected = code_graph_affected_by(repo_path, symbol)?;
    Ok(affected.into_iter().filter(|s| s.to_lowercase().contains("test")).collect())
}

pub fn code_graph_context(repo_path: &str, token_budget: usize) -> Result<BudgetedContext, String> {
    let char_budget = token_budget.max(100) * 4;
    let sum = code_graph_summary(Some(repo_path.to_string()), None)?;
    let mut lines = Vec::new();
    let mut used = 0usize;
    let mut omitted = 0usize;
    for n in sum.nodes {
        let line = format!("- {} `{}` ({}:{})", n.kind, n.symbol, n.file_path, n.line);
        if used + line.len() + 1 > char_budget {
            omitted += 1;
            continue;
        }
        used += line.len() + 1;
        lines.push(line);
    }
    let included = lines.len();
    let markdown = lines.join("\n");
    Ok(BudgetedContext {
        estimated_tokens: markdown.len() / 4,
        markdown,
        included,
        omitted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_rust_symbols_and_detects_stale_memories() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("lib.rs");
        fs::write(&src, "pub fn alpha() { beta(); }\npub fn beta() {}\n").unwrap();
        let app = AppHandle::new();
        let repo = dir.path().to_str().unwrap().to_string();
        let rep = code_graph_index(app.clone(), repo.clone()).unwrap();
        assert!(rep.symbols_indexed >= 2);

        let mem = code_graph_draft_memory(
            app.clone(),
            DraftCodeMemoryInput {
                repo_path: repo.clone(),
                file_path: "lib.rs".into(),
                symbol: Some("alpha".into()),
                line: 1,
                title: "Alpha invariant".into(),
                content: "Calls beta".into(),
                auto_approve: true,
            },
        )
        .unwrap();
        assert_eq!(mem.status, "approved");

        fs::write(&src, "pub fn alpha() { beta(); gamma(); }\npub fn beta() {}\npub fn gamma() {}\n").unwrap();
        let rep2 = code_graph_index(app, repo.clone()).unwrap();
        assert_eq!(rep2.newly_stale, 1);

        let ctx = code_graph_context(&repo, 50).unwrap();
        assert!(ctx.included > 0);
    }
}
