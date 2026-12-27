//! Unified HTTP & Streamable-HTTP MCP Hub (`/api/hub/*` & `/mcp`) for HiveDock.
//!
//! Gives external runners (Claude, Codex, OpenCode, Hermes, custom runners) a
//! single authenticated entry point (`Authorization: Bearer <api_key>` or
//! `X-API-Key` or WebUI session cookie) instead of talking to separate
//! `hippo` / `aoci` / `skillhub` services.

use crate::aoci;
use crate::code_graph;
use crate::doctor;
use crate::dolt_versioning;
use crate::fleet_specs;
use crate::hippo_engine;
use crate::hotplug;
use crate::knowledge_vault;
use crate::skillcorpus;
use crate::workspace_board;
use crate::web_runtime::AppHandle;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Deserialize)]
pub struct HubContextRequest {
    pub task: String,
    #[serde(default)]
    pub notebook_id: Option<String>,
    #[serde(default)]
    pub repo_path: Option<String>,
    #[serde(default = "default_top_k")]
    pub top_k: usize,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,
    #[serde(default = "default_true")]
    pub green_only: bool,
}

fn default_top_k() -> usize { 5 }
fn default_max_tokens() -> usize { 4000 }
fn default_true() -> bool { true }

#[derive(Serialize)]
pub struct HubContextResponse {
    pub task: String,
    pub knowledge_preamble: String,
    pub matched_skills_markdown: String,
    pub matched_skills_count: usize,
    pub aoci_fras: Option<String>,
    pub combined_markdown: String,
}

pub async fn build_hub_context(req: HubContextRequest) -> Result<HubContextResponse, String> {
    let nb = req.notebook_id.clone();
    let preamble = tokio::task::spawn_blocking(move || knowledge_vault::knowledge_build_preamble(nb))
        .await
        .map_err(|_| "preamble task interrupted".to_string())??;

    let match_req = skillcorpus::MatchRequest {
        task: req.task.clone(),
        top_k: req.top_k,
        min_quality: 0.25,
        category: None,
        green_only: req.green_only,
        max_context_tokens: req.max_tokens,
    };
    let skills = tokio::task::spawn_blocking(move || skillcorpus::skillcorpus_match(match_req))
        .await
        .map_err(|_| "skill match task interrupted".to_string())??;

    let aoci_fras = if let Some(repo) = req.repo_path.filter(|s| !s.trim().is_empty()) {
        tokio::task::spawn_blocking(move || {
            let _ = code_graph::code_graph_index(AppHandle::new(), repo.clone());
            code_graph::code_graph_export_fras(repo).ok()
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let mut combined = Vec::new();
    if !preamble.markdown.trim().is_empty() {
        combined.push(preamble.markdown.clone());
    }
    if !skills.context_markdown.trim().is_empty() {
        combined.push(skills.context_markdown.clone());
    }
    if let Some(fras) = &aoci_fras {
        if !fras.trim().is_empty() {
            let capped: String = fras.chars().take(8000).collect();
            combined.push(format!("# AOCI FRAS Code Map\n\n```text\n{capped}\n```"));
        }
    }

    Ok(HubContextResponse {
        task: req.task,
        knowledge_preamble: preamble.markdown,
        matched_skills_markdown: skills.context_markdown,
        matched_skills_count: skills.matches.len(),
        aoci_fras,
        combined_markdown: combined.join("\n\n---\n\n"),
    })
}

pub async fn http_hub_health() -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "hub": "hivedock-mango",
            "version": env!("CARGO_PKG_VERSION"),
            "mcp_endpoint": "/mcp",
            "capabilities": [
                "skillcorpus",
                "knowledge_vault",
                "hippo_memory",
                "dolt_versioning",
                "code_graph",
                "aoci_code",
                "workspace_board",
                "agent_pods",
                "fleet_specs",
                "runner_presets",
                "hotplug",
                "system_doctor"
            ]
        })),
    )
        .into_response()
}

pub async fn http_hub_context(Json(req): Json<HubContextRequest>) -> Response {
    match build_hub_context(req).await {
        Ok(res) => (StatusCode::OK, Json(json!({ "ok": true, "data": res }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct FrasRequest {
    pub repo_path: String,
    #[serde(default = "default_true")]
    pub reindex: bool,
}

pub async fn http_hub_fras(
    State(app): State<AppHandle>,
    Json(req): Json<FrasRequest>,
) -> Response {
    let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
        if req.reindex {
            code_graph::code_graph_index(app, req.repo_path.clone())?;
        }
        code_graph::code_graph_export_fras(req.repo_path)
    })
    .await;
    match res {
        Ok(Ok(fras)) => (StatusCode::OK, Json(json!({ "ok": true, "fras": fras }))).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": "task interrupted" }))).into_response(),
    }
}

// ── Streamable HTTP MCP Endpoint (`POST /mcp`) ───────────────────────────────

#[derive(Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        })),
    )
        .into_response()
}

fn mcp_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "hub_context",
                "description": "Get unified pre-answer agent context (Knowledge Vault preamble + SkillCorpus task match + optional AOCI FRAS code map).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task": { "type": "string", "description": "Current user or runner task description" },
                        "notebook_id": { "type": "string", "description": "Optional project notebook id" },
                        "repo_path": { "type": "string", "description": "Optional repository path for AOCI FRAS map" },
                        "top_k": { "type": "integer", "default": 5 }
                    },
                    "required": ["task"]
                }
            },
            {
                "name": "skillcorpus_match",
                "description": "Match curated, license-vetted, safety-gated SKILL.md entries for a task.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task": { "type": "string" },
                        "top_k": { "type": "integer", "default": 5 },
                        "green_only": { "type": "boolean", "default": true }
                    },
                    "required": ["task"]
                }
            },
            {
                "name": "knowledge_preamble",
                "description": "Return deterministic Markdown rules, overviews, and read_if catalog.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "notebook_id": { "type": "string" }
                    }
                }
            },
            {
                "name": "knowledge_save",
                "description": "Save or update a Markdown document in the Knowledge Vault (user/project/shared).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "notebook_id": { "type": "string" },
                        "partition": { "type": "string", "enum": ["user", "project", "shared"] },
                        "rel_path": { "type": "string" },
                        "title": { "type": "string" },
                        "kind": { "type": "string" },
                        "read_if": { "type": "string" },
                        "body": { "type": "string" }
                    },
                    "required": ["partition", "rel_path", "title", "kind", "body"]
                }
            },
            {
                "name": "code_graph_fras",
                "description": "Index a repository and return its AOCI FRAS (File, Relationships, API, Security) whole-system context map.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "repo_path": { "type": "string" }
                    },
                    "required": ["repo_path"]
                }
            },
            {
                "name": "code_graph_draft_memory",
                "description": "Draft a source-cited memory anchored to a file, symbol, and line for human review.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "repo_path": { "type": "string" },
                        "file_path": { "type": "string" },
                        "symbol": { "type": "string" },
                        "line": { "type": "integer", "default": 1 },
                        "title": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["repo_path", "file_path", "title", "content"]
                }
            },
            {
                "name": "fleet_spec_verify",
                "description": "Run the independent verification command for a Fleet Spec and record git branch/drift.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "spec_id": { "type": "string" }
                    },
                    "required": ["spec_id"]
                }
            },
            {
                "name": "hotplug_invoke",
                "description": "Invoke a hot-loaded HiveDock plugin by id.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "payload": { "type": "string" }
                    },
                    "required": ["id"]
                }
            },
            {
                "name": "knowledge_import_agent_files",
                "description": "Import CLAUDE.md, AGENTS.md, .cursorrules, and copilot-instructions.md from a repo into the Knowledge Vault.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "notebook_id": { "type": "string" },
                        "repo_path": { "type": "string" }
                    },
                    "required": ["repo_path"]
                }
            },
            {
                "name": "vault_commit",
                "description": "Create a Dolt-style immutable commit snapshot of the Knowledge Vault.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "message": { "type": "string" },
                        "author": { "type": "string" }
                    },
                    "required": ["message"]
                }
            },
            {
                "name": "vault_log",
                "description": "List Knowledge Vault commit history.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "branch": { "type": "string" },
                        "limit": { "type": "integer", "default": 20 }
                    }
                }
            },
            {
                "name": "fleet_task_upsert",
                "description": "Queue a sandboxed agent task (worktree or directory) in HiveDock's Fleet Task Queue.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "workspace_path": { "type": "string" },
                        "command": { "type": "string" },
                        "sandbox_mode": { "type": "string", "enum": ["directory", "worktree"] },
                        "agent_kind": { "type": "string" },
                        "priority": { "type": "string", "enum": ["low", "medium", "high", "urgent"] }
                    },
                    "required": ["title", "workspace_path", "command"]
                }
            },
            {
                "name": "fleet_task_run",
                "description": "Execute a queued sandboxed agent task by id.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string" }
                    },
                    "required": ["task_id"]
                }
            },
            {
                "name": "hippo_remember",
                "description": "Store a lesson, rule, fact, or standing practice in Hippo Memory (0-LLM default capture).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "content": { "type": "string" },
                        "project": { "type": "string" },
                        "agent_id": { "type": "string" },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "pinned": { "type": "boolean" }
                    },
                    "required": ["content"]
                }
            },
            {
                "name": "hippo_recall",
                "description": "Recall relevant memories with --why explainability, decay, and outcome weighting.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "agent_id": { "type": "string" },
                        "project": { "type": "string" },
                        "top_k": { "type": "integer", "default": 5 }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "hippo_outcome",
                "description": "Record positive or negative feedback on a recalled memory.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "good": { "type": "boolean" }
                    },
                    "required": ["id", "good"]
                }
            },
            {
                "name": "aoci_generate",
                "description": "Generate the full 4-file AOCI-CODE index (aoci.txt, aoci.meta.txt, aoci.code.txt, aoci.database.txt).",
                "inputSchema": {
                    "type": "object",
                    "properties": { "repo_path": { "type": "string" } },
                    "required": ["repo_path"]
                }
            },
            {
                "name": "aoci_validate",
                "description": "Validate alignment between the 4-file AOCI index and the live repository.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "repo_path": { "type": "string" } },
                    "required": ["repo_path"]
                }
            },
            {
                "name": "ws_issue_create",
                "description": "Create a tracked issue (e.g. HIVE-12) on the Workspace Board.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project_id": { "type": "string", "default": "proj-hive" },
                        "title": { "type": "string" },
                        "description": { "type": "string" },
                        "priority": { "type": "string", "enum": ["urgent", "high", "medium", "low"] },
                        "assignee": { "type": "string" },
                        "sandbox_mode": { "type": "string", "enum": ["directory", "worktree"] }
                    },
                    "required": ["project_id", "title"]
                }
            },
            {
                "name": "ws_pod_post",
                "description": "Post a message or decision card to a multiplayer Agent Pod (supports @mentions).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pod_id": { "type": "string", "default": "pod-general" },
                        "author": { "type": "string" },
                        "body": { "type": "string" },
                        "card_kind": { "type": "string" }
                    },
                    "required": ["pod_id", "author", "body"]
                }
            },
            {
                "name": "system_doctor",
                "description": "Run HiveDock system health diagnostics (DBs, Git, Auth, SMTP, Hotplug).",
                "inputSchema": { "type": "object", "properties": {} }
            }
        ]
    })
}

pub async fn http_mcp_handler(
    State(app): State<AppHandle>,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    match req.method.as_str() {
        "initialize" => rpc_ok(
            req.id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "hivedock-mango-hub",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        ),
        "notifications/initialized" | "ping" => rpc_ok(req.id, json!({})),
        "tools/list" => rpc_ok(req.id, mcp_tools_list()),
        "tools/call" => {
            let name = req.params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = req.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = match name {
                "hub_context" => {
                    match serde_json::from_value::<HubContextRequest>(args) {
                        Ok(r) => build_hub_context(r).await.map(|res| res.combined_markdown),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "skillcorpus_match" => {
                    match serde_json::from_value::<skillcorpus::MatchRequest>(args) {
                        Ok(r) => skillcorpus::skillcorpus_match(r).map(|res| res.context_markdown),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "knowledge_preamble" => {
                    let nb = args.get("notebook_id").and_then(|v| v.as_str()).map(String::from);
                    knowledge_vault::knowledge_build_preamble(nb).map(|r| r.markdown)
                }
                "knowledge_save" => {
                    match serde_json::from_value::<knowledge_vault::SaveDocInput>(args) {
                        Ok(inp) => knowledge_vault::knowledge_save_doc(app, inp)
                            .and_then(|d| serde_json::to_string_pretty(&d).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "code_graph_fras" => {
                    let repo = args.get("repo_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if repo.is_empty() {
                        Err("repo_path is required".into())
                    } else {
                        code_graph::code_graph_index(app, repo.clone())
                            .and_then(|_| code_graph::code_graph_export_fras(repo))
                    }
                }
                "code_graph_draft_memory" => {
                    match serde_json::from_value::<code_graph::DraftCodeMemoryInput>(args) {
                        Ok(inp) => code_graph::code_graph_draft_memory(app, inp)
                            .and_then(|m| serde_json::to_string_pretty(&m).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "fleet_spec_verify" => {
                    let id = args.get("spec_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    fleet_specs::fleet_spec_verify(app, id)
                        .await
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "hotplug_invoke" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let payload = args.get("payload").and_then(|v| v.as_str()).map(String::from);
                    hotplug::hotplug_invoke(app, id, payload)
                        .await
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "knowledge_import_agent_files" => {
                    let nb = args.get("notebook_id").and_then(|v| v.as_str()).map(String::from);
                    let repo = args.get("repo_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    knowledge_vault::knowledge_import_agent_files(app, nb, repo)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "vault_commit" => {
                    let msg = args.get("message").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let author = args.get("author").and_then(|v| v.as_str()).map(String::from);
                    dolt_versioning::vault_commit(app, msg, author)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "vault_log" => {
                    let branch = args.get("branch").and_then(|v| v.as_str()).map(String::from);
                    let limit = args.get("limit").and_then(|v| v.as_u64()).map(|n| n as usize);
                    dolt_versioning::vault_log(branch, limit)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "fleet_task_upsert" => {
                    match serde_json::from_value::<fleet_specs::UpsertTaskInput>(args) {
                        Ok(inp) => fleet_specs::fleet_task_upsert(app, inp)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "fleet_task_run" => {
                    let id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    fleet_specs::fleet_task_run(app, id)
                        .await
                        .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                }
                "hippo_remember" => {
                    match serde_json::from_value::<hippo_engine::RememberInput>(args) {
                        Ok(inp) => hippo_engine::hippo_remember(app, inp)
                            .and_then(|m| serde_json::to_string_pretty(&m).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "hippo_recall" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let aid = args.get("agent_id").and_then(|v| v.as_str()).map(String::from);
                    let proj = args.get("project").and_then(|v| v.as_str()).map(String::from);
                    let top_k = args.get("top_k").and_then(|v| v.as_u64()).map(|n| n as usize);
                    hippo_engine::hippo_recall(q, aid, proj, top_k, Some(false))
                        .and_then(|h| serde_json::to_string_pretty(&h).map_err(|e| e.to_string()))
                }
                "hippo_outcome" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let good = args.get("good").and_then(|v| v.as_bool()).unwrap_or(true);
                    hippo_engine::hippo_outcome(app, id, good)
                        .and_then(|m| serde_json::to_string_pretty(&m).map_err(|e| e.to_string()))
                }
                "aoci_generate" => {
                    let repo = args.get("repo_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    aoci::aoci_generate(repo).and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "aoci_validate" => {
                    let repo = args.get("repo_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    aoci::aoci_validate(repo).and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "ws_issue_create" => {
                    match serde_json::from_value::<workspace_board::CreateIssueInput>(args) {
                        Ok(inp) => workspace_board::ws_issue_create(app, inp)
                            .and_then(|i| serde_json::to_string_pretty(&i).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "ws_pod_post" => {
                    let pid = args.get("pod_id").and_then(|v| v.as_str()).unwrap_or("pod-general").to_string();
                    let auth = args.get("author").and_then(|v| v.as_str()).unwrap_or("agent").to_string();
                    let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let ck = args.get("card_kind").and_then(|v| v.as_str()).map(String::from);
                    workspace_board::ws_pod_post(app, pid, auth, body, ck)
                        .and_then(|m| serde_json::to_string_pretty(&m).map_err(|e| e.to_string()))
                }
                "system_doctor" => {
                    serde_json::to_string_pretty(&doctor::run_doctor()).map_err(|e| e.to_string())
                }
                other => Err(format!("Unknown tool '{other}'")),
            };

            match result {
                Ok(text) => rpc_ok(
                    req.id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }),
                ),
                Err(err) => rpc_ok(
                    req.id,
                    json!({
                        "content": [{ "type": "text", "text": err }],
                        "isError": true
                    }),
                ),
            }
        }
        other => rpc_err(req.id, -32601, &format!("Method not found: {other}")),
    }
}
