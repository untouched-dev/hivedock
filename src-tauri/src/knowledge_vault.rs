//! Unified native Markdown Knowledge Vault & Project Notebooks for HiveDock.
//!
//! Synthesizes the strongest concepts from:
//! - Partitioned maintained documentation (`user` / `project` / `shared`) with
//!   deterministic `read_if` preambles (no fuzzy vector retrieval required).
//! - Project Notebooks attached to local repository folders.
//! - Plain-Markdown vault health checks (`[[wikilinks]]`, orphans, broken links,
//!   duplicate titles, missing frontmatter, daily journal).
//!
//! Zero external code is copied; implemented natively in Rust using HiveDock's
//! existing `yaml-rust2`, `serde`, `chrono`, and `web_runtime` primitives.

use crate::web_runtime::{AppHandle, Emitter};
use chrono::{Local, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const UPDATED_EVENT: &str = "knowledge-vault-updated";
const MAX_DOC_BYTES: u64 = 512 * 1024;
const MAX_SCAN_DOCS: usize = 1000;

static VAULT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
fn vault_guard() -> &'static Mutex<()> {
    VAULT_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notebook {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub created_at: String,
    pub doc_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultDocSummary {
    pub id: String, // "<partition>:<rel_path>"
    pub partition: String, // "user" | "project" | "shared"
    pub rel_path: String,
    pub title: String,
    pub kind: String, // "rule" | "spec" | "decision" | "standard" | "research" | "lesson" | "journal" | "overview" | "note"
    pub status: String, // "active" | "draft" | "deprecated"
    pub tags: Vec<String>,
    pub read_if: Option<String>,
    pub confidence: Option<f64>,
    pub links: Vec<String>,
    pub words: usize,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultDoc {
    pub summary: VaultDocSummary,
    pub body: String,
    pub raw: String,
    pub abs_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveDocInput {
    pub notebook_id: Option<String>,
    pub partition: String, // "user" | "project" | "shared"
    pub rel_path: String,
    pub title: String,
    pub kind: String,
    #[serde(default = "default_active")]
    pub status: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub read_if: Option<String>,
    #[serde(default)]
    pub confidence: Option<f64>,
    pub body: String,
}

fn default_active() -> String {
    "active".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultHealthIssue {
    pub severity: String, // "error" | "warn" | "info"
    pub code: String,
    pub doc_id: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultHealthReport {
    pub total_docs: usize,
    pub total_words: usize,
    pub estimated_tokens: usize,
    pub by_partition: HashMap<String, usize>,
    pub by_kind: HashMap<String, usize>,
    pub broken_links: usize,
    pub orphan_docs: usize,
    pub missing_frontmatter: usize,
    pub issues: Vec<VaultHealthIssue>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreambleResponse {
    pub markdown: String,
    pub estimated_tokens: usize,
    pub included_docs: usize,
    pub conditional_entries: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RegistryFile {
    notebooks: Vec<StoredNotebook>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredNotebook {
    id: String,
    name: String,
    root_path: String,
    created_at: String,
}

fn registry_path() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("knowledge-registry.json"))
}

fn user_partition_root() -> Result<PathBuf, String> {
    Ok(crate::app_paths::config_root()?.join("knowledge").join("user"))
}

fn load_registry() -> Result<RegistryFile, String> {
    let path = registry_path()?;
    if !path.is_file() {
        return Ok(RegistryFile::default());
    }
    let content = fs::read_to_string(&path).map_err(|e| format!("read knowledge registry: {e}"))?;
    serde_json::from_str(&content).map_err(|e| format!("parse knowledge registry: {e}"))
}

fn save_registry(reg: &RegistryFile) -> Result<(), String> {
    let path = registry_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_string_pretty(reg).map_err(|e| e.to_string())?;
    fs::write(&path, data).map_err(|e| e.to_string())
}

fn partition_root(notebook_id: Option<&str>, partition: &str) -> Result<PathBuf, String> {
    match partition {
        "user" => user_partition_root(),
        "project" | "shared" => {
            let nb_id = notebook_id.ok_or_else(|| "Select a project notebook first".to_string())?;
            let reg = load_registry()?;
            let nb = reg
                .notebooks
                .iter()
                .find(|n| n.id == nb_id)
                .ok_or_else(|| format!("Notebook '{nb_id}' not found"))?;
            let sub = if partition == "shared" {
                ".hivedock-shared"
            } else {
                ".hivedock"
            };
            Ok(PathBuf::from(&nb.root_path).join(sub))
        }
        other => Err(format!("Unsupported partition '{other}'")),
    }
}

fn ensure_safe_rel_path(rel: &str) -> Result<String, String> {
    let normalized = rel.trim().replace('\\', "/");
    let cleaned = normalized.trim_start_matches('/').to_string();
    if cleaned.is_empty() || cleaned.contains("..") {
        return Err("Invalid document path".into());
    }
    if cleaned.ends_with(".md") {
        Ok(cleaned)
    } else {
        Ok(format!("{cleaned}.md"))
    }
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let res = out.trim_matches('-').to_string();
    if res.is_empty() { "notebook".into() } else { res }
}

fn wikilink_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[([^\]|#]+)(?:[|#][^\]]*)?\]\]").expect("valid wikilink regex"))
}

fn parse_doc(partition: &str, rel_path: &str, abs_path: &Path, raw: &str) -> (VaultDocSummary, String, bool) {
    let mut has_fm = false;
    let mut title = String::new();
    let mut kind = String::new();
    let mut status = "active".to_string();
    let mut tags = Vec::new();
    let mut read_if = None;
    let mut confidence = None;
    let mut body = raw.to_string();

    if let Some(after_open) = raw.strip_prefix("---\n").or_else(|| raw.strip_prefix("---\r\n")) {
        for marker in ["\n---\n", "\n---\r\n", "\r\n---\r\n", "\r\n---\n"] {
            if let Some(pos) = after_open.find(marker) {
                has_fm = true;
                let fm_src = &after_open[..pos];
                body = after_open[pos + marker.len()..].trim_start().to_string();
                if let Ok(docs) = yaml_rust2::YamlLoader::load_from_str(fm_src) {
                    if let Some(yaml_rust2::Yaml::Hash(map)) = docs.first() {
                        for (k, v) in map {
                            match k.as_str() {
                                Some("title") => if let Some(s) = v.as_str() { title = s.trim().to_string(); },
                                Some("kind") => if let Some(s) = v.as_str() { kind = s.trim().to_lowercase(); },
                                Some("status") => if let Some(s) = v.as_str() { status = s.trim().to_lowercase(); },
                                Some("read_if") => if let Some(s) = v.as_str() {
                                    let t = s.trim();
                                    if !t.is_empty() { read_if = Some(t.to_string()); }
                                },
                                Some("confidence") => {
                                    confidence = v.as_f64().or_else(|| v.as_i64().map(|i| i as f64));
                                }
                                Some("tags") => {
                                    if let Some(arr) = v.as_vec() {
                                        for item in arr {
                                            if let Some(s) = item.as_str() {
                                                let t = s.trim().to_lowercase();
                                                if !t.is_empty() { tags.push(t); }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                break;
            }
        }
    }

    if title.is_empty() {
        title = body
            .lines()
            .find_map(|l| l.trim().strip_prefix("# ").map(|h| h.trim().to_string()))
            .unwrap_or_else(|| {
                Path::new(rel_path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| rel_path.to_string())
            });
    }

    if kind.is_empty() {
        let lower = rel_path.to_lowercase();
        kind = if lower == "operator.md" || lower == "index.md" {
            "overview".into()
        } else if lower.contains("decision") || lower.contains("adr") {
            "decision".into()
        } else if lower.contains("spec") {
            "spec".into()
        } else if lower.contains("rule") {
            "rule".into()
        } else if lower.contains("standard") {
            "standard".into()
        } else if lower.contains("lesson") {
            "lesson".into()
        } else if lower.contains("journal") || lower.contains("daily") {
            "journal".into()
        } else if lower.contains("research") {
            "research".into()
        } else {
            "note".into()
        };
    }

    let mut links = Vec::new();
    for cap in wikilink_re().captures_iter(&body) {
        if let Some(m) = cap.get(1) {
            let target = m.as_str().trim().to_string();
            if !target.is_empty() && !links.contains(&target) {
                links.push(target);
            }
        }
    }

    let words = body.split_whitespace().count();
    let updated_at = fs::metadata(abs_path)
        .and_then(|m| m.modified())
        .map(|t| chrono::DateTime::<Utc>::from(t).to_rfc3339())
        .unwrap_or_else(|_| Utc::now().to_rfc3339());

    (
        VaultDocSummary {
            id: format!("{partition}:{rel_path}"),
            partition: partition.to_string(),
            rel_path: rel_path.to_string(),
            title,
            kind,
            status,
            tags,
            read_if,
            confidence,
            links,
            words,
            updated_at,
        },
        body,
        has_fm,
    )
}

fn scan_partition(root: &Path, partition: &str) -> Vec<(VaultDocSummary, String, PathBuf, bool)> {
    let mut out = Vec::new();
    if !root.is_dir() {
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_SCAN_DOCS {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if name.to_lowercase().ends_with(".md") {
                if let Ok(meta) = fs::metadata(&path) {
                    if meta.len() <= MAX_DOC_BYTES {
                        if let Ok(raw) = fs::read_to_string(&path) {
                            let rel = path
                                .strip_prefix(root)
                                .unwrap_or(&path)
                                .to_string_lossy()
                                .replace('\\', "/");
                            let (summary, body, has_fm) = parse_doc(partition, &rel, &path, &raw);
                            out.push((summary, body, path, has_fm));
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.rel_path.cmp(&b.0.rel_path));
    out
}

fn count_notebook_docs(root_path: &str) -> usize {
    let root = Path::new(root_path);
    scan_partition(&root.join(".hivedock"), "project").len()
        + scan_partition(&root.join(".hivedock-shared"), "shared").len()
}

fn render_doc_markdown(input: &SaveDocInput) -> String {
    let mut fm = vec![
        format!("title: \"{}\"", input.title.replace('"', "\\\"")),
        format!("kind: {}", input.kind.trim().to_lowercase()),
        format!("status: {}", input.status.trim().to_lowercase()),
    ];
    if !input.tags.is_empty() {
        fm.push(format!("tags: [{}]", input.tags.join(", ")));
    }
    if let Some(read_if) = input.read_if.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        fm.push(format!("read_if: \"{}\"", read_if.replace('"', "\\\"")));
    }
    if let Some(conf) = input.confidence {
        fm.push(format!("confidence: {:.2}", conf.clamp(0.0, 1.0)));
    }
    fm.push(format!("updated_at: \"{}\"", Utc::now().to_rfc3339()));
    format!("---\n{}\n---\n\n{}", fm.join("\n"), input.body.trim_start())
}

fn ensure_user_seed() -> Result<(), String> {
    let root = user_partition_root()?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let overview = root.join("operator.md");
    if !overview.exists() {
        let seed = "---\ntitle: \"Personal Operator Rules\"\nkind: overview\nstatus: active\ntags: [user, rules]\nupdated_at: \"2026-01-01T00:00:00Z\"\n---\n\n# Personal Operator Rules\n\nCross-project standards, preferences, and durable corrections maintained for all coding agents.\n\n- Keep changes minimal, verified, and readable.\n- Prefer deterministic documentation over fuzzy transcript replay.\n";
        let _ = fs::write(overview, seed);
    }
    Ok(())
}

// ── Public Command API ───────────────────────────────────────────────────────

pub fn knowledge_list_notebooks() -> Result<Vec<Notebook>, String> {
    let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
    ensure_user_seed()?;
    let reg = load_registry()?;
    Ok(reg
        .notebooks
        .into_iter()
        .map(|n| Notebook {
            doc_count: count_notebook_docs(&n.root_path),
            id: n.id,
            name: n.name,
            root_path: n.root_path,
            created_at: n.created_at,
        })
        .collect())
}

pub fn knowledge_add_notebook(app: AppHandle, name: String, root_path: String) -> Result<Notebook, String> {
    let clean_path = root_path.trim().to_string();
    if clean_path.is_empty() || !Path::new(&clean_path).is_dir() {
        return Err(format!("Directory does not exist: {clean_path}"));
    }
    let nb = {
        let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
        let mut reg = load_registry()?;
        let id = slugify(if name.trim().is_empty() {
            Path::new(&clean_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("notebook")
        } else {
            name.trim()
        });
        let display = if name.trim().is_empty() { id.clone() } else { name.trim().to_string() };
        let created_at = Utc::now().to_rfc3339();
        if let Some(existing) = reg.notebooks.iter_mut().find(|n| n.root_path == clean_path) {
            existing.name = display.clone();
            Notebook {
                doc_count: count_notebook_docs(&existing.root_path),
                id: existing.id.clone(),
                name: existing.name.clone(),
                root_path: existing.root_path.clone(),
                created_at: existing.created_at.clone(),
            }
        } else {
            // Initialize .hivedock and .hivedock-shared operator overview files.
            let proj_dir = Path::new(&clean_path).join(".hivedock");
            let shared_dir = Path::new(&clean_path).join(".hivedock-shared");
            let _ = fs::create_dir_all(&proj_dir);
            let _ = fs::create_dir_all(&shared_dir);
            let shared_ov = shared_dir.join("operator.md");
            if !shared_ov.exists() {
                let _ = fs::write(
                    shared_ov,
                    format!(
                        "---\ntitle: \"{} — Project Overview\"\nkind: overview\nstatus: active\ntags: [project, architecture]\n---\n\n# {}\n\nShared architecture, decisions, specs, and team conventions for this repository.\n",
                        display, display
                    ),
                );
            }
            reg.notebooks.push(StoredNotebook {
                id: id.clone(),
                name: display.clone(),
                root_path: clean_path.clone(),
                created_at: created_at.clone(),
            });
            save_registry(&reg)?;
            Notebook {
                id,
                name: display,
                root_path: clean_path.clone(),
                created_at,
                doc_count: count_notebook_docs(&clean_path),
            }
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(nb)
}

pub fn knowledge_remove_notebook(app: AppHandle, id: String) -> Result<(), String> {
    {
        let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
        let mut reg = load_registry()?;
        reg.notebooks.retain(|n| n.id != id);
        save_registry(&reg)?;
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

pub fn knowledge_list_docs(notebook_id: Option<String>, partition: Option<String>) -> Result<Vec<VaultDocSummary>, String> {
    let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
    ensure_user_seed()?;
    let mut out = Vec::new();
    let partitions: Vec<&str> = match partition.as_deref() {
        Some("user") => vec!["user"],
        Some("project") => vec!["project"],
        Some("shared") => vec!["shared"],
        _ if notebook_id.is_some() => vec!["user", "project", "shared"],
        _ => vec!["user"],
    };
    for part in partitions {
        if let Ok(root) = partition_root(notebook_id.as_deref(), part) {
            for (summary, _, _, _) in scan_partition(&root, part) {
                out.push(summary);
            }
        }
    }
    Ok(out)
}

pub fn knowledge_read_doc(notebook_id: Option<String>, partition: String, rel_path: String) -> Result<VaultDoc, String> {
    let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
    let safe_rel = ensure_safe_rel_path(&rel_path)?;
    let root = partition_root(notebook_id.as_deref(), &partition)?;
    let abs = root.join(&safe_rel);
    let raw = fs::read_to_string(&abs).map_err(|e| format!("read doc '{}': {e}", abs.display()))?;
    let (summary, body, _) = parse_doc(&partition, &safe_rel, &abs, &raw);
    Ok(VaultDoc {
        summary,
        body,
        raw,
        abs_path: abs.to_string_lossy().to_string(),
    })
}

pub fn knowledge_save_doc(app: AppHandle, input: SaveDocInput) -> Result<VaultDoc, String> {
    let doc = {
        let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
        let safe_rel = ensure_safe_rel_path(&input.rel_path)?;
        let root = partition_root(input.notebook_id.as_deref(), &input.partition)?;
        let abs = root.join(&safe_rel);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create dir: {e}"))?;
        }
        let raw = render_doc_markdown(&input);
        fs::write(&abs, &raw).map_err(|e| format!("write doc: {e}"))?;
        let (summary, body, _) = parse_doc(&input.partition, &safe_rel, &abs, &raw);
        VaultDoc {
            summary,
            body,
            raw,
            abs_path: abs.to_string_lossy().to_string(),
        }
    };
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(doc)
}

pub fn knowledge_delete_doc(app: AppHandle, notebook_id: Option<String>, partition: String, rel_path: String) -> Result<(), String> {
    {
        let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
        let safe_rel = ensure_safe_rel_path(&rel_path)?;
        let root = partition_root(notebook_id.as_deref(), &partition)?;
        let abs = root.join(&safe_rel);
        if abs.is_file() {
            fs::remove_file(&abs).map_err(|e| e.to_string())?;
        }
    }
    let _ = app.emit(UPDATED_EVENT, ());
    Ok(())
}

pub fn knowledge_open_daily(app: AppHandle, notebook_id: Option<String>, partition: String) -> Result<VaultDoc, String> {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let rel = format!("journal/{today}.md");
    if let Ok(doc) = knowledge_read_doc(notebook_id.clone(), partition.clone(), rel.clone()) {
        return Ok(doc);
    }
    knowledge_save_doc(
        app,
        SaveDocInput {
            notebook_id,
            partition,
            rel_path: rel,
            title: format!("Daily Log — {today}"),
            kind: "journal".into(),
            status: "active".into(),
            tags: vec!["journal".into()],
            read_if: None,
            confidence: None,
            body: format!("# Daily Log — {today}\n\n## Decisions\n\n- \n\n## Corrections & Lessons\n\n- \n\n## Open Questions\n\n- \n"),
        },
    )
}

pub fn knowledge_build_preamble(notebook_id: Option<String>) -> Result<PreambleResponse, String> {
    let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
    ensure_user_seed()?;
    let partitions: Vec<&str> = if notebook_id.is_some() {
        vec!["user", "shared", "project"]
    } else {
        vec!["user"]
    };

    let mut sections = vec![
        "# HiveDock Deterministic Knowledge Preamble".to_string(),
        "> Maintained Markdown documentation (no fuzzy transcript replay). Read conditional docs before touching matching areas.".to_string(),
    ];
    let mut included_docs = 0usize;
    let mut conditional_entries = 0usize;

    for part in partitions {
        let Ok(root) = partition_root(notebook_id.as_deref(), part) else {
            continue;
        };
        let docs = scan_partition(&root, part);
        if docs.is_empty() {
            continue;
        }
        sections.push(format!("\n## Partition: `{part}`"));
        // Inline operator.md / overview docs directly.
        for (summary, body, _, _) in &docs {
            if summary.rel_path.eq_ignore_ascii_case("operator.md") || summary.kind == "overview" {
                let snippet: String = body.chars().take(1200).collect();
                sections.push(format!("### {} (`{}`)\n{}", summary.title, summary.rel_path, snippet.trim()));
                included_docs += 1;
            }
        }
        // Always inline active rules briefly.
        let rules: Vec<_> = docs.iter().filter(|(s, _, _, _)| s.kind == "rule" && s.status == "active").collect();
        if !rules.is_empty() {
            sections.push("### Active Rules".to_string());
            for (s, body, _, _) in rules {
                let first = body
                    .lines()
                    .find(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
                    .unwrap_or(&s.title);
                sections.push(format!("- **{}** (`{}`): {}", s.title, s.rel_path, first.trim()));
                included_docs += 1;
            }
        }
        // Deterministic catalog with read_if pointers.
        let catalog: Vec<_> = docs
            .iter()
            .filter(|(s, _, _, _)| s.kind != "overview" && s.status != "deprecated")
            .collect();
        if !catalog.is_empty() {
            sections.push("### Document Catalog (`read_if`)".to_string());
            for (s, _, _, _) in catalog {
                let trigger = s
                    .read_if
                    .as_deref()
                    .unwrap_or("When working on related tasks");
                sections.push(format!("- `{}` ({}) — **{}** — _read_if: {}_", s.rel_path, s.kind, s.title, trigger));
                conditional_entries += 1;
            }
        }
    }

    let markdown = sections.join("\n");
    let estimated_tokens = ((markdown.chars().count() as f64) / 4.0).ceil() as usize;
    Ok(PreambleResponse {
        markdown,
        estimated_tokens,
        included_docs,
        conditional_entries,
    })
}

pub fn knowledge_vault_health(notebook_id: Option<String>) -> Result<VaultHealthReport, String> {
    let _g = vault_guard().lock().map_err(|_| "vault lock poisoned".to_string())?;
    ensure_user_seed()?;
    let partitions: Vec<&str> = if notebook_id.is_some() {
        vec!["user", "project", "shared"]
    } else {
        vec!["user"]
    };

    let mut all_docs = Vec::new();
    for part in partitions {
        if let Ok(root) = partition_root(notebook_id.as_deref(), part) {
            all_docs.extend(scan_partition(&root, part));
        }
    }

    let mut known_targets: HashSet<String> = HashSet::new();
    let mut title_counts: HashMap<String, usize> = HashMap::new();
    let mut inbound: HashMap<String, usize> = HashMap::new();
    let mut by_partition: HashMap<String, usize> = HashMap::new();
    let mut by_kind: HashMap<String, usize> = HashMap::new();
    let mut total_words = 0usize;
    let mut missing_frontmatter = 0usize;
    let mut issues = Vec::new();

    for (s, _, _, has_fm) in &all_docs {
        total_words += s.words;
        *by_partition.entry(s.partition.clone()).or_insert(0) += 1;
        *by_kind.entry(s.kind.clone()).or_insert(0) += 1;
        *title_counts.entry(s.title.to_lowercase()).or_insert(0) += 1;
        known_targets.insert(s.title.to_lowercase());
        let stem = Path::new(&s.rel_path)
            .file_stem()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !stem.is_empty() {
            known_targets.insert(stem);
        }
        known_targets.insert(s.rel_path.to_lowercase());
        known_targets.insert(s.rel_path.trim_end_matches(".md").to_lowercase());
        if !has_fm {
            missing_frontmatter += 1;
            issues.push(VaultHealthIssue {
                severity: "info".into(),
                code: "missing_frontmatter".into(),
                doc_id: s.id.clone(),
                message: format!("{} has no YAML frontmatter (kind/status/read_if)", s.rel_path),
            });
        }
    }

    let mut broken_links = 0usize;
    for (s, _, _, _) in &all_docs {
        for link in &s.links {
            let key = link.to_lowercase();
            if !known_targets.contains(&key) {
                broken_links += 1;
                issues.push(VaultHealthIssue {
                    severity: "error".into(),
                    code: "broken_wikilink".into(),
                    doc_id: s.id.clone(),
                    message: format!("Broken wikilink [[{link}]]"),
                });
            } else {
                *inbound.entry(key).or_insert(0) += 1;
            }
        }
    }

    let mut orphan_docs = 0usize;
    for (s, _, _, _) in &all_docs {
        if s.kind == "overview" || s.kind == "journal" || s.kind == "rule" {
            continue;
        }
        let stem = Path::new(&s.rel_path)
            .file_stem()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let linked = inbound.contains_key(&s.title.to_lowercase())
            || inbound.contains_key(&stem)
            || inbound.contains_key(&s.rel_path.to_lowercase());
        if !linked {
            orphan_docs += 1;
            issues.push(VaultHealthIssue {
                severity: "warn".into(),
                code: "orphan_doc".into(),
                doc_id: s.id.clone(),
                message: format!("No other note links to [[{}]]", s.title),
            });
        }
    }

    for (title, count) in title_counts {
        if count > 1 {
            issues.push(VaultHealthIssue {
                severity: "warn".into(),
                code: "duplicate_title".into(),
                doc_id: title.clone(),
                message: format!("{count} documents share title \"{title}\""),
            });
        }
    }

    Ok(VaultHealthReport {
        total_docs: all_docs.len(),
        total_words,
        estimated_tokens: (total_words as f64 * 1.35).ceil() as usize,
        by_partition,
        by_kind,
        broken_links,
        orphan_docs,
        missing_frontmatter,
        issues,
    })
}

/// Import existing agent instruction files (`CLAUDE.md`, `AGENTS.md`,
/// `.cursorrules`, `.github/copilot-instructions.md`) from a repository into
/// the Knowledge Vault's `shared` partition.
pub fn knowledge_import_agent_files(
    app: AppHandle,
    notebook_id: Option<String>,
    repo_path: String,
) -> Result<Vec<String>, String> {
    let root = Path::new(repo_path.trim());
    if !root.is_dir() {
        return Err(format!("Repository directory does not exist: {repo_path}"));
    }
    let candidates = [
        ("CLAUDE.md", "imported/claude.md", "Claude Code Rules"),
        ("AGENTS.md", "imported/agents.md", "Agent Instructions"),
        (".cursorrules", "imported/cursorrules.md", "Cursor Rules"),
        (".github/copilot-instructions.md", "imported/copilot.md", "Copilot Instructions"),
    ];
    let mut imported = Vec::new();
    for (src_rel, dest_rel, title) in candidates {
        let src = root.join(src_rel);
        if src.is_file() {
            if let Ok(content) = fs::read_to_string(&src) {
                if !content.trim().is_empty() {
                    let _ = knowledge_save_doc(
                        app.clone(),
                        SaveDocInput {
                            notebook_id: notebook_id.clone(),
                            partition: if notebook_id.is_some() { "shared".into() } else { "user".into() },
                            rel_path: dest_rel.into(),
                            title: title.into(),
                            kind: "rule".into(),
                            status: "active".into(),
                            tags: vec!["imported".into(), "agent-rules".into()],
                            read_if: Some(format!("working in {}", root.file_name().and_then(|n| n.to_str()).unwrap_or("repo"))),
                            confidence: Some(0.9),
                            body: content,
                        },
                    )?;
                    imported.push(src_rel.to_string());
                }
            }
        }
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_wikilinks_and_kind() {
        let raw = "---\ntitle: \"API Rules\"\nkind: rule\nread_if: \"editing HTTP handlers\"\ntags: [api, rust]\n---\n\nAlways validate [[Auth Flow]] and [[Missing Note]].\n";
        let (sum, body, has_fm) = parse_doc("shared", "rules/api.md", Path::new("api.md"), raw);
        assert!(has_fm);
        assert_eq!(sum.title, "API Rules");
        assert_eq!(sum.kind, "rule");
        assert_eq!(sum.read_if.as_deref(), Some("editing HTTP handlers"));
        assert_eq!(sum.links, vec!["Auth Flow", "Missing Note"]);
        assert!(body.contains("Always validate"));
    }
}
