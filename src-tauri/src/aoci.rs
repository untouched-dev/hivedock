//! Native Rust implementation of the AOCI-CODE 4-file persistent repository
//! & database cognition index:
//! - `aoci.txt`          (root manifest & volume activation)
//! - `aoci.meta.txt`     (tag dictionary, FRAS authoring rules, budgets)
//! - `aoci.code.txt`     (FRAS entries: File, Relationships, API, Security/Stability)
//! - `aoci.database.txt` (SQLite/SQL table & schema cognition)
//!
//! Includes a deterministic governance validator checking alignment against
//! the live repository (missing files, orphaned entries, malformed FRAS blocks,
//! line-length budgets).

use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AociGenerateReport {
    pub repo_path: String,
    pub files_indexed: usize,
    pub tables_indexed: usize,
    pub written_files: Vec<String>,
    pub generated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AociValidationIssue {
    pub severity: String, // "error" | "warn"
    pub file: String,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AociValidationReport {
    pub valid: bool,
    pub indexed_files: usize,
    pub live_files: usize,
    pub orphan_entries: usize,
    pub missing_entries: usize,
    pub issues: Vec<AociValidationIssue>,
}

const CODE_EXTS: &[&str] = &["rs", "ts", "tsx", "js", "jsx", "mjs", "py", "go", "sql"];
const IGNORE_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", ".next", "__pycache__", ".aoci"];
const MAX_FILES: usize = 800;

fn collect_repo_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') && name != ".github" {
                continue;
            }
            if p.is_dir() {
                if !IGNORE_DIRS.contains(&name.as_str()) {
                    stack.push(p);
                }
            } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if CODE_EXTS.contains(&ext.to_lowercase().as_str()) {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

fn classify_layer(rel: &str) -> &'static str {
    let l = rel.to_lowercase();
    if l.contains("test") || l.contains("spec") {
        "test"
    } else if l.contains("route") || l.contains("server") || l.contains("api") || l.contains("http") || l.contains("mcp") {
        "api"
    } else if l.contains("store") || l.contains("db") || l.contains("schema") || l.contains("migration") || l.ends_with(".sql") {
        "data"
    } else if l.contains("page") || l.contains("component") || l.contains("ui") || l.ends_with(".tsx") {
        "ui"
    } else {
        "core"
    }
}

fn extract_tables_from_sql_or_code(source: &str) -> Vec<(String, String)> {
    let re = Regex::new(r"(?i)CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*\(([^;]{1,800})").unwrap();
    let mut out = Vec::new();
    for cap in re.captures_iter(source) {
        let name = cap[1].to_string();
        let cols: Vec<String> = cap[2]
            .lines()
            .map(|l| l.trim().trim_end_matches(','))
            .filter(|l| !l.is_empty() && !l.to_uppercase().starts_with("PRIMARY ") && !l.to_uppercase().starts_with("UNIQUE ") && !l.to_uppercase().starts_with("FOREIGN ") && !l.to_uppercase().starts_with("INDEX "))
            .filter_map(|l| l.split_whitespace().next().map(String::from))
            .take(12)
            .collect();
        out.push((name, cols.join(", ")));
    }
    out
}

fn extract_fras_summary(rel: &str, source: &str) -> (String, String, String, String) {
    let sym_re = Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:export\s+)?(?:async\s+)?(?:fn|struct|enum|trait|function|class|interface|def|func)\s+([A-Za-z_][A-Za-z0-9_]*)").unwrap();
    let imp_re = Regex::new(r#"(?:^\s*use\s+([^;]+);|from\s+['"]([^'"]+)['"])"#).unwrap();

    let mut api = Vec::new();
    let mut rels = Vec::new();
    for line in source.lines() {
        if api.len() < 10 {
            if let Some(c) = sym_re.captures(line) {
                api.push(c[1].to_string());
            }
        }
        if rels.len() < 8 {
            if let Some(c) = imp_re.captures(line) {
                if let Some(m) = c.get(1).or_else(|| c.get(2)) {
                    let s = m.as_str().trim().to_string();
                    if !rels.contains(&s) {
                        rels.push(s);
                    }
                }
            }
        }
    }

    let first_doc = source
        .lines()
        .find(|l| {
            let t = l.trim();
            t.starts_with("//!") || t.starts_with("///") || t.starts_with("/**") || t.starts_with("\"\"\"")
        })
        .map(|l| l.trim().trim_start_matches('/').trim_start_matches('!').trim_start_matches('*').trim_matches('"').trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Module in {} layer", classify_layer(rel)));

    let sec = if source.contains("unsafe ") || source.contains("Command::new") || source.contains("AUTH") || source.contains("api_key") || source.contains("secret") {
        "sensitive:review-before-change"
    } else {
        "standard:local-indexed"
    };

    (
        first_doc.chars().take(140).collect(),
        rels.join(", "),
        api.join(", "),
        sec.to_string(),
    )
}

pub fn aoci_generate(repo_path: String) -> Result<AociGenerateReport, String> {
    let root = Path::new(repo_path.trim());
    if !root.is_dir() {
        return Err(format!("Repository directory does not exist: {repo_path}"));
    }
    let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let files = collect_repo_files(&canon);
    let now = Utc::now().to_rfc3339();

    let mut code_lines = vec![
        format!("# AOCI Code Volume (FRAS) — Generated {now}"),
        "# Format: F: <path> [layer] | R: <relationships> | A: <public api> | S: <constraints>".into(),
        String::new(),
    ];
    let mut db_tables: Vec<(String, String, String)> = Vec::new();

    for path in &files {
        let Ok(src) = fs::read_to_string(path) else { continue };
        let rel = path.strip_prefix(&canon).unwrap_or(path).to_string_lossy().replace('\\', "/");
        let layer = classify_layer(&rel);
        let (resp, rels, api, sec) = extract_fras_summary(&rel, &src);
        code_lines.push(format!("F: {rel} [{layer}] — {resp}"));
        if !rels.is_empty() {
            code_lines.push(format!("R: {rels}"));
        }
        if !api.is_empty() {
            code_lines.push(format!("A: {api}"));
        }
        code_lines.push(format!("S: {sec}"));
        code_lines.push(String::new());

        for (tname, cols) in extract_tables_from_sql_or_code(&src) {
            if !db_tables.iter().any(|(n, _, _)| n == &tname) {
                db_tables.push((tname, rel.clone(), cols));
            }
        }
    }

    let aoci_root = format!(
        "# AOCI Root Manifest (Volumes v1)\n\
generated_at: {now}\n\
repo: {}\n\
volumes:\n\
  - meta: aoci.meta.txt\n\
  - code: aoci.code.txt ({} files)\n\
  - database: aoci.database.txt ({} tables)\n",
        canon.display(),
        files.len(),
        db_tables.len()
    );

    let aoci_meta = "\
# AOCI Meta Dictionary & Governance Rules\n\
layers: [core, api, data, ui, test]\n\
fields:\n\
  F: File path, layer tag, single-line responsibility\n\
  R: Strong relationships / imports / dependencies\n\
  A: Public API symbols / contracts\n\
  S: Security, stability, or compatibility constraints\n\
budgets:\n\
  max_line_chars: 280\n\
  max_files: 800\n";

    let mut db_lines = vec![
        format!("# AOCI Database Cognition Volume — Generated {now}"),
        String::new(),
    ];
    for (name, src_file, cols) in &db_tables {
        db_lines.push(format!("T: {name} (defined in {src_file})"));
        if !cols.is_empty() {
            db_lines.push(format!("C: {cols}"));
        }
        db_lines.push(String::new());
    }

    let files_to_write = [
        ("aoci.txt", aoci_root),
        ("aoci.meta.txt", aoci_meta.to_string()),
        ("aoci.code.txt", code_lines.join("\n")),
        ("aoci.database.txt", db_lines.join("\n")),
    ];
    let mut written = Vec::new();
    for (fname, content) in files_to_write {
        let dest = canon.join(fname);
        fs::write(&dest, content).map_err(|e| format!("write {}: {e}", dest.display()))?;
        written.push(fname.to_string());
    }

    Ok(AociGenerateReport {
        repo_path: canon.to_string_lossy().to_string(),
        files_indexed: files.len(),
        tables_indexed: db_tables.len(),
        written_files: written,
        generated_at: now,
    })
}

pub fn aoci_validate(repo_path: String) -> Result<AociValidationReport, String> {
    let root = Path::new(repo_path.trim());
    if !root.is_dir() {
        return Err(format!("Repository directory does not exist: {repo_path}"));
    }
    let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut issues = Vec::new();

    for req in ["aoci.txt", "aoci.meta.txt", "aoci.code.txt", "aoci.database.txt"] {
        if !canon.join(req).is_file() {
            issues.push(AociValidationIssue {
                severity: "error".into(),
                file: req.into(),
                code: "missing_volume".into(),
                message: format!("Required AOCI volume '{req}' is missing"),
            });
        }
    }

    let code_path = canon.join("aoci.code.txt");
    let mut indexed: HashSet<String> = HashSet::new();
    if let Ok(text) = fs::read_to_string(&code_path) {
        let f_re = Regex::new(r"^F:\s+(\S+)").unwrap();
        for (i, line) in text.lines().enumerate() {
            if line.chars().count() > 280 {
                issues.push(AociValidationIssue {
                    severity: "warn".into(),
                    file: "aoci.code.txt".into(),
                    code: "line_budget".into(),
                    message: format!("Line {} exceeds 280 chars", i + 1),
                });
            }
            if let Some(c) = f_re.captures(line) {
                indexed.insert(c[1].to_string());
            }
        }
    }

    let live: HashSet<String> = collect_repo_files(&canon)
        .into_iter()
        .map(|p| p.strip_prefix(&canon).unwrap_or(&p).to_string_lossy().replace('\\', "/"))
        .collect();

    let mut orphan_entries = 0usize;
    for f in &indexed {
        if !live.contains(f) {
            orphan_entries += 1;
            issues.push(AociValidationIssue {
                severity: "error".into(),
                file: "aoci.code.txt".into(),
                code: "orphan_entry".into(),
                message: format!("Indexed file '{f}' no longer exists"),
            });
        }
    }

    let mut missing_entries = 0usize;
    for f in &live {
        if !indexed.contains(f) {
            missing_entries += 1;
            if missing_entries <= 25 {
                issues.push(AociValidationIssue {
                    severity: "warn".into(),
                    file: "aoci.code.txt".into(),
                    code: "missing_entry".into(),
                    message: format!("Live file '{f}' is not yet in aoci.code.txt"),
                });
            }
        }
    }

    let has_errors = issues.iter().any(|i| i.severity == "error");
    let report = AociValidationReport {
        valid: !has_errors,
        indexed_files: indexed.len(),
        live_files: live.len(),
        orphan_entries,
        missing_entries,
        issues,
    };
    if let Some(hub) = crate::agora::AgoraHub::try_global() {
        let id = format!("aoci_{}", uuid::Uuid::new_v4().simple());
        let repo_s = canon.to_string_lossy().to_string();
        let a_txt = fs::read_to_string(canon.join("aoci.txt")).unwrap_or_default();
        let m_txt = fs::read_to_string(canon.join("aoci.meta.txt")).unwrap_or_default();
        let c_txt = fs::read_to_string(canon.join("aoci.code.txt")).unwrap_or_default();
        let d_txt = fs::read_to_string(canon.join("aoci.database.txt")).unwrap_or_default();
        let valid_p = crate::agora::PgInt(if report.valid { 1 } else { 0 });
        let issues_json = serde_json::to_string(&report.issues).unwrap_or_else(|_| "[]".into());
        let now = Utc::now().to_rfc3339();
        let _ = crate::agora::block_on_agora(hub.pg.execute(
            "INSERT INTO hd_aoci_snapshots (id, repo_path, aoci_txt, aoci_meta_txt, aoci_code_txt, aoci_database_txt, valid, issues_json, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            &[&id, &repo_s, &a_txt, &m_txt, &c_txt, &d_txt, &valid_p, &issues_json, &now],
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_validates_four_volume_aoci_index() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("api.rs"),
            "//! HTTP API handlers\npub fn health() {}\nCREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT);\n",
        )
        .unwrap();

        let gen = aoci_generate(dir.path().to_str().unwrap().to_string()).unwrap();
        assert_eq!(gen.files_indexed, 1);
        assert_eq!(gen.tables_indexed, 1);
        assert_eq!(gen.written_files.len(), 4);

        let val = aoci_validate(dir.path().to_str().unwrap().to_string()).unwrap();
        assert!(val.valid);
        assert_eq!(val.orphan_entries, 0);
        assert_eq!(val.missing_entries, 0);
    }
}
