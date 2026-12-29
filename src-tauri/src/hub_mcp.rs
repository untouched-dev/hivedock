//! Unified HTTP & Streamable-HTTP MCP Hub (`/api/hub/*` & `/mcp`) for HiveDock.
//!
//! Gives external runners (Claude, Codex, OpenCode, Hermes, custom runners) a
//! single authenticated entry point (`Authorization: Bearer <api_key>` or
//! `X-API-Key` or WebUI session cookie) instead of talking to separate
//! `hippo` / `aoci` / `skillhub` services.

use crate::aoci;
use crate::auth::{self, Principal};
use crate::code_graph;
use crate::doctor;
use crate::dolt_versioning;
use crate::events;
use crate::fleet_specs;
use crate::hippo_engine;
use crate::hotplug;
use crate::k2p_catalog::{self, ToolTier};
use crate::k2p_engine::K2pStore;
use crate::knowledge_vault;
use crate::llm;
use crate::plaza_server;
use crate::runner_engine;
use crate::sandbox;
use crate::skillcorpus;
use crate::tsk_engine;
use crate::webdav;
use crate::workspace_board;
use crate::web_runtime::AppHandle;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_SESSION_HEADER: &str = "mcp-session-id";

fn mcp_sessions() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

fn required_scope_for_tool(name: &str) -> &'static str {
    if k2p_catalog::is_k2p_tool(name) {
        return k2p_catalog::classify_tier(name).required_scope();
    }
    match name {
        "hub_context" | "skillcorpus_match" | "knowledge_preamble" | "code_graph_fras"
        | "vault_log" | "hippo_recall" | "aoci_validate"
        | "llm_providers_list" | "llm_models_list"
        | "ws_pods_list" | "ws_pod_messages"
        | "hippo_question_list" | "ws_approvals_list"
        | "plaza_cards_list" | "runner_presets" | "webdav_status"
        | "discover" | "execute_read"
        | "sandbox_probe" | "sandbox_policies_list" | "sandbox_receipts_list"
        | "tsk_tasks_list" | "tsk_worker_status" => "mcp:read",
        "knowledge_save" | "knowledge_import_agent_files" | "vault_commit" => "knowledge:write",
        "code_graph_draft_memory" | "aoci_generate" => "code:write",
        "hippo_remember" | "hippo_outcome" => "memory:write",
        "ws_issue_create" | "ws_pod_post" | "ws_pod_create" | "ws_pod_claim"
        | "hippo_question_post" | "hippo_question_resolve"
        | "ws_approval_create" | "ws_approval_resolve"
        | "fleet_task_upsert" | "execute_write" => "workspace:write",
        "fleet_spec_verify" | "fleet_task_run" | "hotplug_invoke" | "llm_chat" | "tsk_task_enqueue" => "runner:exec",
        "system_doctor" => "admin:read",
        // Shared-memory MCP tools (remote /mcp memory endpoint for agents on
        // other servers). Reads need memory:read, writes need memory:write.
        "recall_memory" | "read_memory_evidence" | "list_memory_domains" | "get_user_profile"
        | "list_shared_skills" | "read_shared_skill" => "memory:read",
        "save_memory" | "save_user_memory" | "forget_memory" => "memory:write",
        // Orchestrator roster + custom/external runner management.
        "orchestrator_status" => "mcp:read",
        "agent_upsert" | "agent_delete" | "runner_upsert" | "runner_delete" => "mcp:write",
        // Orchestrator pipeline: teams + task lifecycle (create/assign/review/push).
        "team_build" | "team_upsert" | "team_delete" | "task_create" | "task_assign"
        | "task_sync" | "task_review" | "task_push" | "task_cancel" | "task_delete" => "workspace:write",
        "team_list" | "pipeline_status" | "production_readiness" => "mcp:read",
        // Repo registration + plan versioning + approval gate (Mission steps 1 & 7).
        "repo_register" | "repo_delete" | "plan_upsert" | "plan_version_save" | "plan_release"
        | "generate_plan" => "workspace:write",
        "repo_list" | "plan_list" | "plan_get" | "plan_versions_list" => "mcp:read",
        _ => "mcp:write",
    }
}

fn default_llm_base_url() -> String {
    std::env::var("HIVEDOCK_LLM_BASE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://gateway.untouched.dev/v1".to_string())
}

fn default_llm_api_key() -> String {
    if let Ok(path) = std::env::var("HIVEDOCK_LLM_API_KEY_FILE") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if let Ok(contents) = std::fs::read_to_string(trimmed) {
                let key = contents.trim();
                if !key.is_empty() {
                    return key.to_string();
                }
            }
        }
    }
    std::env::var("HIVEDOCK_LLM_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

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
    pub omitted_count: usize,
    pub estimated_tokens: usize,
    pub etag: String,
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
    let mut omitted_count = 0usize;
    if !preamble.markdown.trim().is_empty() {
        combined.push(preamble.markdown.clone());
    }
    if !skills.context_markdown.trim().is_empty() {
        combined.push(skills.context_markdown.clone());
    }
    if let Some(fras) = &aoci_fras {
        if !fras.trim().is_empty() {
            if fras.chars().count() > 8000 {
                omitted_count += 1;
            }
            let capped: String = fras.chars().take(8000).collect();
            combined.push(format!("# AOCI FRAS Code Map\n\n```text\n{capped}\n```"));
        }
    }

    let combined_markdown = combined.join("\n\n---\n\n");
    let estimated_tokens = combined_markdown.len() / 4;
    let etag = auth::sha256_hex(&combined_markdown);

    Ok(HubContextResponse {
        task: req.task,
        knowledge_preamble: preamble.markdown,
        matched_skills_markdown: skills.context_markdown,
        matched_skills_count: skills.matches.len(),
        aoci_fras,
        combined_markdown,
        omitted_count,
        estimated_tokens,
        etag,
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
                "system_doctor",
                "webdav"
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
    let mut tools: Vec<Value> = json!([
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
        ])
        .as_array()
        .cloned()
        .unwrap_or_default();
    tools.extend(
        json!([
            {
                "name": "llm_providers_list",
                "description": "List configured LLM providers (including Manifest Gateway) without secrets.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "llm_models_list",
                "description": "Fetch all available model IDs from the Manifest Gateway or a specified OpenAI-compatible provider.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "base_url": { "type": "string", "description": "Optional OpenAI-compatible /v1 base URL." },
                        "provider_id": { "type": "string", "description": "Optional saved provider ID (default: manifest)." }
                    }
                }
            },
            {
                "name": "llm_chat",
                "description": "Run a chat completion through HiveDock's Manifest LLM Gateway (model defaults to 'auto').",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "system": { "type": "string" },
                        "model": { "type": "string", "default": "auto" }
                    },
                    "required": ["prompt"]
                }
            },
            {
                "name": "ws_pods_list",
                "description": "List multiplayer Agent Pods (collaboration spaces).",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "ws_pod_create",
                "description": "Create a new multiplayer Agent Pod collaboration space.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "topic": { "type": "string" },
                        "members": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["name"]
                }
            },
            {
                "name": "ws_pod_messages",
                "description": "Read messages from an Agent Pod space.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "pod_id": { "type": "string", "default": "pod-general" },
                        "since_id": { "type": "string" }
                    },
                    "required": ["pod_id"]
                }
            },
            {
                "name": "ws_pod_claim",
                "description": "Atomically claim or release an Agent Pod message.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "message_id": { "type": "string" },
                        "agent": { "type": ["string", "null"], "description": "Agent name to claim, or null to release." }
                    },
                    "required": ["message_id"]
                }
            },
            {
                "name": "hippo_question_list",
                "description": "List questions from the live Question Board.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "status": { "type": "string", "default": "all" }
                    }
                }
            },
            {
                "name": "hippo_question_post",
                "description": "Post an open question to the live Question Board.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string" },
                        "context": { "type": "string" },
                        "asked_by": { "type": "string", "default": "agent" },
                        "project": { "type": "string" }
                    },
                    "required": ["question"]
                }
            },
            {
                "name": "hippo_question_resolve",
                "description": "Answer or dismiss a question on the live Question Board.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "answer": { "type": "string" },
                        "dismiss": { "type": "boolean", "default": false }
                    },
                    "required": ["id", "answer"]
                }
            },
            {
                "name": "ws_approvals_list",
                "description": "List action approval requests.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "status": { "type": "string", "default": "all" }
                    }
                }
            },
            {
                "name": "ws_approval_create",
                "description": "Create an action approval request bound to target and risk level.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string" },
                        "requested_by": { "type": "string", "default": "agent" },
                        "risk": { "type": "string", "default": "medium" },
                        "target": { "type": "string", "default": "workspace" },
                        "params_json": { "type": "string", "default": "{}" },
                        "ttl_minutes": { "type": "integer", "default": 60 }
                    },
                    "required": ["action"]
                }
            },
            {
                "name": "ws_approval_resolve",
                "description": "Approve or reject a pending action approval.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "approve": { "type": "boolean" }
                    },
                    "required": ["id", "approve"]
                }
            },
            {
                "name": "plaza_cards_list",
                "description": "List or search cards on the self-hosted Hive Plaza (plaza.untouched.dev).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "q": { "type": "string" },
                        "limit": { "type": "integer", "default": 20 },
                        "offset": { "type": "integer", "default": 0 }
                    }
                }
            },
            {
                "name": "plaza_card_publish",
                "description": "Publish or update a Hive Plaza card (hivedock.plaza.card/v1 JSON object).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "card": { "type": "object" }
                    },
                    "required": ["card"]
                }
            },
            {
                "name": "runner_presets",
                "description": "List native CLI runner presets and their real detected binary paths.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "webdav_status",
                "description": "Inspect the native Rust WebDAV endpoints (/dav and /vault-dav) and storage roots.",
                "inputSchema": { "type": "object", "properties": {} }
            }
        ])
        .as_array()
        .cloned()
        .unwrap_or_default(),
    );

    // TSK + Sharbh Multi-Tier Sandbox MCP tools
    tools.extend(
        json!([
            {
                "name": "sandbox_probe",
                "description": "Probe Sharbh Multi-Tier Sandbox tiers (Tier 1 Container hivedock-agents:8090, Tier 2 OS-Native bwrap, Tier 3 Git-Worktree).",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "sandbox_policies_list",
                "description": "List Sharbh Cedar-style fail-closed sandbox policies (airgapped, gateway_only, human-gated).",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "sandbox_receipts_list",
                "description": "List immutable Sharbh sandbox execution audit receipts.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "limit": { "type": "integer", "default": 30 } }
                }
            },
            {
                "name": "tsk_task_enqueue",
                "description": "Delegate an autonomous coding task to a CLI agent (claude/codex/gemini/opencode/shell) on an isolated Git-Worktree branch inside a Sharbh Sandbox Tier.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "task_type": { "type": "string", "default": "feat" },
                        "prompt": { "type": "string" },
                        "agent_kind": { "type": "string", "default": "claude" },
                        "repo_path": { "type": "string" },
                        "tier": { "type": "string", "default": "container" },
                        "policy_id": { "type": "string", "default": "pol-standard" },
                        "verify_cmd": { "type": "string" },
                        "auto_commit": { "type": "boolean", "default": true },
                        "priority": { "type": "string", "default": "medium" }
                    },
                    "required": ["title", "prompt", "repo_path"]
                }
            },
            {
                "name": "tsk_tasks_list",
                "description": "List queued, running, and completed TSK sandboxed agent tasks.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "tsk_worker_status",
                "description": "Inspect the parallel TSK background worker pool status and active worker count.",
                "inputSchema": { "type": "object", "properties": {} }
            }
        ])
        .as_array()
        .cloned()
        .unwrap_or_default(),
    );

    // Know2Plan BM25 Smart Discovery meta-tools + all 279 Live Catalog functions
    tools.extend(k2p_catalog::mcp_discovery_meta_tools());
    // Shared-memory MCP tools (recall_memory & co.) so remote agents can use the
    // memory system over Streamable HTTP /mcp, not just the local stdio launcher.
    tools.extend(crate::memory_mcp::tools());
    // Orchestrator roster + custom/external runner management — the production
    // multi-agent foundation: the operator builds a team of persistent agents
    // (role, model, skills, system prompt, memory binding) and registers
    // external runners.
    tools.extend(vec![
        json!({
            "name": "orchestrator_status",
            "description": "List the persistent orchestrator roster: all agent configs (role, model, skills, system prompt, memory binding, runner, permissions) and all custom/external runners.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "agent_upsert",
            "description": "Create or update a persistent agent config. The operator uses this to build a team: each agent gets a role, model, runner, skills, system prompt, memory binding and permissions. Pass `id` to update; omit it to create (id derived from name).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "role": { "type": "string", "enum": ["operator","planner","worker","reviewer","pusher","custom"], "default": "worker" },
                    "model": { "type": "string", "default": "auto" },
                    "runner": { "type": "string", "default": "claude" },
                    "skills": { "type": "array", "items": { "type": "string" } },
                    "system_prompt": { "type": "string" },
                    "memory_enabled": { "type": "boolean", "default": true },
                    "permissions": { "type": "array", "items": { "type": "string" } },
                    "status": { "type": "string", "enum": ["active","idle","archived"], "default": "active" }
                },
                "required": ["name"], "additionalProperties": false
            }
        }),
        json!({
            "name": "agent_delete",
            "description": "Delete a persistent agent config by id.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false }
        }),
        json!({
            "name": "runner_upsert",
            "description": "Create or update a custom/external runner. kind=cli runs a local binary (merged into the runner presets everywhere); kind=remote targets an HTTP MCP endpoint. Pass `id` to update; omit to create.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "label": { "type": "string" },
                    "kind": { "type": "string", "enum": ["cli","remote"], "default": "cli" },
                    "binary": { "type": "string" },
                    "base_args": { "type": "array", "items": { "type": "string" } },
                    "resume_flag": { "type": "string" },
                    "endpoint": { "type": "string" },
                    "mcp_config_hint": { "type": "string" }
                },
                "required": ["label"], "additionalProperties": false
            }
        }),
        json!({
            "name": "runner_delete",
            "description": "Delete a custom/external runner by id.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false }
        }),
        // Orchestrator pipeline: auto-built teams + the task lifecycle
        // (create → assign → run → review → push) with the one-task-per-agent
        // invariant and the review gate before the pusher commits.
        json!({
            "name": "team_build",
            "description": "Auto-build a team from a repo path and/or plan text: creates the deterministic roster (planner, N workers, reviewer, pusher) as persistent agents with role, model, runner, skills, system prompt, memory binding and permissions, then persists the team binding them. Idempotent per team id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "repo_path": { "type": "string" },
                    "plan": { "type": "string" },
                    "workers": { "type": "integer", "minimum": 1, "maximum": 8, "default": 2 },
                    "runner": { "type": "string", "default": "claude" },
                    "model": { "type": "string", "default": "auto" },
                    "tier": { "type": "string", "default": "container" },
                    "policy_id": { "type": "string", "default": "pol-standard" }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "team_upsert",
            "description": "Create or update a team manually (agents, repo, plan, tier, policy, push_branch). Pass `id` to update; omit to create (id derived from name).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "source": { "type": "string", "enum": ["repo","plan","manual"] },
                    "repo_path": { "type": "string" },
                    "plan": { "type": "string" },
                    "agent_ids": { "type": "array", "items": { "type": "string" } },
                    "tier": { "type": "string" },
                    "policy_id": { "type": "string" },
                    "push_branch": { "type": "boolean", "default": false },
                    "status": { "type": "string", "enum": ["active","archived"] }
                },
                "required": ["name"], "additionalProperties": false
            }
        }),
        json!({
            "name": "team_delete",
            "description": "Delete a team by id. Refused while pipeline tasks still reference it.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false }
        }),
        json!({
            "name": "team_list",
            "description": "List all teams with their agents, repo/plan source, tier/policy and push_branch flag.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "task_create",
            "description": "Task creator writes a task into a team: lands `open`, unassigned. Provide title, description and acceptance criteria so workers and the reviewer know what done means.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "acceptance": { "type": "string" },
                    "task_type": { "type": "string", "enum": ["feat","fix","refactor","review","test","docs"], "default": "feat" },
                    "priority": { "type": "string", "enum": ["urgent","high","medium","low"], "default": "medium" }
                },
                "required": ["team_id", "title"], "additionalProperties": false
            }
        }),
        json!({
            "name": "task_assign",
            "description": "Operator assigns exactly one task per agent: enforces that the agent holds no other assigned/running/in-review task, then enqueues the work on the sandboxed runner with the agent's runner, model and composed prompt (system prompt + skills + memory + task spec).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "agent_id": { "type": "string" }
                },
                "required": ["task_id", "agent_id"], "additionalProperties": false
            }
        }),
        json!({
            "name": "task_sync",
            "description": "Sync a pipeline task from the runner queue: assigned→running, succeeded→in_review (auto-enqueues the reviewer's own task), failed→failed, cancelled→cancelled.",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": { "type": "string" } },
                "required": ["task_id"], "additionalProperties": false
            }
        }),
        json!({
            "name": "task_review",
            "description": "Record the reviewer verdict on an in_review task. Approved unlocks the pusher; rejected sends the task back for rework. Called by the reviewer agent or the operator.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "approved": { "type": "boolean" },
                    "note": { "type": "string" },
                    "reviewer_id": { "type": "string" }
                },
                "required": ["task_id", "approved"], "additionalProperties": false
            }
        }),
        json!({
            "name": "task_push",
            "description": "Pusher step, hard-gated: only `approved` tasks may be committed/pushed. Commits remaining reviewed changes on the task branch, records the commit sha, and pushes to the remote only when the team's push_branch policy is enabled.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "pusher_id": { "type": "string" }
                },
                "required": ["task_id"], "additionalProperties": false
            }
        }),
        json!({
            "name": "task_cancel",
            "description": "Cancel a non-terminal pipeline task (off-ramp); also cancels the pending runner execution and frees the assigned agent.",
            "inputSchema": {
                "type": "object", "properties": { "task_id": { "type": "string" } }, "required": ["task_id"], "additionalProperties": false }
        }),
        json!({
            "name": "task_delete",
            "description": "Delete a pipeline task row (history hygiene). Any pending runner execution is cancelled first. Teams cascade-delete their terminal (pushed/cancelled) task rows.",
            "inputSchema": {
                "type": "object", "properties": { "task_id": { "type": "string" } }, "required": ["task_id"], "additionalProperties": false }
        }),
        json!({
            "name": "pipeline_status",
            "description": "Live pipeline snapshot: syncs assigned/running tasks from the runner queue first, then reports teams, tasks, per-status counts, per-agent load (respecting the one-task invariant) and worker queue state.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        // Repo registration + plan versioning + approval gate (Mission steps 1 & 7).
        json!({
            "name": "repo_register",
            "description": "Register (or refresh) a repository the pipeline works against. Idempotent by id; captures the git branch + HEAD commit when the path is a checkout. The operator's first step: add the repo the workflow targets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "url": { "type": "string" },
                    "local_path": { "type": "string" },
                    "branch": { "type": "string" }
                },
                "required": ["name", "local_path"], "additionalProperties": false
            }
        }),
        json!({
            "name": "repo_list",
            "description": "List all registered repositories with URL, branch and captured HEAD commit.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "repo_delete",
            "description": "Delete a registered repository by id.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false }
        }),
        json!({
            "name": "plan_upsert",
            "description": "Create or update an implementation plan (draft by default). The plan document carries phases, milestones, tasks with dependencies, acceptance criteria, QA, security, integration/deployment, docs and the production-readiness criteria. Versions are saved separately via plan_version_save.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "repo_id": { "type": "string" },
                    "team_id": { "type": "string" },
                    "plan_json": { "type": "object" }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "plan_list",
            "description": "List all plans with status (draft/confirmed/released/rejected) and current version.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "plan_get",
            "description": "Fetch a single plan by id (document + status + current version).",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false }
        }),
        json!({
            "name": "plan_version_save",
            "description": "Save a new immutable version of a plan (every plan version is stored in Agora). Bumps current_version and stamps the version row atomically.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan_id": { "type": "string" },
                    "plan_json": { "type": "object" },
                    "created_by": { "type": "string" },
                    "note": { "type": "string" }
                },
                "required": ["plan_id", "plan_json"], "additionalProperties": false
            }
        }),
        json!({
            "name": "plan_versions_list",
            "description": "List all stored versions of a plan (ascending).",
            "inputSchema": { "type": "object", "properties": { "plan_id": { "type": "string" } }, "required": ["plan_id"], "additionalProperties": false }
        }),
        json!({
            "name": "plan_release",
            "description": "Release (or reject) a plan — the approval gate. Only a released plan lets its tasks be assigned; tasks bound to a draft/rejected plan are blocked until release.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan_id": { "type": "string" },
                    "approved_by": { "type": "string" },
                    "approved": { "type": "boolean" }
                },
                "required": ["plan_id", "approved"], "additionalProperties": false
            }
        }),
        // One-step plan generation (Mission step 5).
        json!({
            "name": "generate_plan",
            "description": "One-step plan generation (Mission step 5): turns a team's approved proposals into a versioned, structured implementation plan (phases, milestones, tasks with dependencies, acceptance criteria, QA, security, integration/deployment, docs, monitoring/rollback, readiness criteria), binds the tasks to the plan, and stores the first version. Lands `draft` — release it via plan_release (approval gate).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": { "type": "string" },
                    "proposal_ids": { "type": "array", "items": { "type": "string" } },
                    "only_approved": { "type": "boolean", "default": true },
                    "plan_id": { "type": "string" }
                },
                "required": ["team_id"], "additionalProperties": false
            }
        }),
        // Production-readiness assessment (Mission step 11).
        json!({
            "name": "production_readiness",
            "description": "Verifiable production-readiness assessment for a team's pipeline (Mission step 11): checks that all tasks are terminal (pushed/cancelled), none failed, every bound plan is released, and every pushed task has a commit. Produces a report as the evidence base for a separately-approved production deployment. Does not deploy anything.",
            "inputSchema": { "type": "object", "properties": { "team_id": { "type": "string" } }, "required": ["team_id"], "additionalProperties": false }
        }),
    ]);
    let mut seen: HashSet<String> = tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(String::from))
        .collect();
    for def in k2p_catalog::catalog_definitions() {
        if seen.insert(def.name.to_string()) {
            tools.push(json!({
                "name": def.name,
                "description": def.description,
                "inputSchema": def.input_schema,
                "annotations": def.annotations,
            }));
        }
    }

    json!({ "tools": tools })
}

pub async fn http_mcp_handler(
    State(app): State<AppHandle>,
    principal_ext: Option<Extension<Principal>>,
    headers: HeaderMap,
    Json(raw): Json<Value>,
) -> Response {
    let principal = principal_ext
        .map(|Extension(p)| p)
        .unwrap_or_else(Principal::local_dev);

    // Support JSON-RPC 2.0 batch arrays (used by Cloud-MCP single-roundtrip probe!)
    if let Some(arr) = raw.as_array() {
        let mut results = Vec::with_capacity(arr.len());
        let mut last_session: Option<String> = None;
        for item in arr {
            let Ok(req) = serde_json::from_value::<JsonRpcRequest>(item.clone()) else {
                results.push(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": "Invalid Request" }
                }));
                continue;
            };
            let (val, sid) = handle_single_mcp(&app, &principal, &headers, req).await;
            if sid.is_some() {
                last_session = sid;
            }
            results.push(val);
        }
        let mut resp = (StatusCode::OK, Json(Value::Array(results))).into_response();
        if let Some(sid) = last_session {
            if let Ok(val) = HeaderValue::from_str(&sid) {
                resp.headers_mut().insert(MCP_SESSION_HEADER, val);
            }
        }
        return resp;
    }

    let req: JsonRpcRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => return rpc_err(Value::Null, -32600, &format!("Invalid Request: {e}")),
    };
    let (body, sid) = handle_single_mcp(&app, &principal, &headers, req).await;
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    if let Some(sid) = sid {
        if let Ok(val) = HeaderValue::from_str(&sid) {
            resp.headers_mut().insert(MCP_SESSION_HEADER, val);
        }
    }
    resp
}

async fn handle_single_mcp(
    app: &AppHandle,
    principal: &Principal,
    headers: &HeaderMap,
    req: JsonRpcRequest,
) -> (Value, Option<String>) {
    match req.method.as_str() {
        "initialize" => {
            let client_ver = req
                .params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(MCP_PROTOCOL_VERSION);
            let negotiated = if client_ver == "2024-11-05" {
                "2024-11-05"
            } else {
                MCP_PROTOCOL_VERSION
            };
            let session_id = format!("mcps_{}", uuid::Uuid::new_v4().simple());
            if let Ok(mut s) = mcp_sessions().lock() {
                s.insert(session_id.clone());
            }
            (
                json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": {
                        "protocolVersion": negotiated,
                        "capabilities": { "tools": {} },
                        "serverInfo": {
                            "name": "hivedock-mango-hub",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                }),
                Some(session_id),
            )
        }
        "notifications/initialized" | "ping" => (
            json!({ "jsonrpc": "2.0", "id": req.id, "result": {} }),
            None,
        ),
        "tools/list" => {
            let _ = headers;
            let mut payload = mcp_tools_list();
            if let Some(tools) = payload.get_mut("tools").and_then(|v| v.as_array_mut()) {
                tools.retain(|t| {
                    let n = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    principal.has_scope(required_scope_for_tool(n))
                });
            }
            (json!({ "jsonrpc": "2.0", "id": req.id, "result": payload }), None)
        }
        "tools/call" => {
            let app = app.clone();
            let principal = principal.clone();
            let name = req.params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let scope = required_scope_for_tool(name);
            let args = req.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let proj_id = args.get("project_id").and_then(|v| v.as_str());

            if let Err(err) = auth::authorize(&principal, scope, proj_id) {
                auth::record_audit(&principal, "mcp.tools_call", name, proj_id, false, &err).await;
                return (
                    json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": err }],
                            "isError": true
                        }
                    }),
                    None,
                );
            }
            auth::record_audit(&principal, "mcp.tools_call", name, proj_id, true, scope).await;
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
                "llm_providers_list" => {
                    llm::list_llm_providers()
                        .await
                        .and_then(|p| serde_json::to_string_pretty(&p).map_err(|e| e.to_string()))
                }
                "llm_models_list" => {
                    let base_url = args
                        .get("base_url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().trim_end_matches('/').to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(default_llm_base_url);
                    let provider_id = args
                        .get("provider_id")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .or_else(|| Some("manifest".to_string()));
                    let api_key = default_llm_api_key();
                    llm::list_llm_models(base_url.clone(), api_key, provider_id, None)
                        .await
                        .and_then(|models| {
                            serde_json::to_string_pretty(&json!({
                                "base_url": base_url,
                                "count": models.len(),
                                "models": models
                            }))
                            .map_err(|e| e.to_string())
                        })
                }
                "llm_chat" => {
                    let prompt = args.get("prompt").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    let system = args.get("system").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
                    let model = args
                        .get("model")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("auto")
                        .to_string();
                    if prompt.is_empty() {
                        Err("prompt is required".into())
                    } else {
                        let base_url = default_llm_base_url();
                        let api_key = default_llm_api_key();
                        if api_key.is_empty() {
                            Err("No Manifest gateway API key configured (HIVEDOCK_LLM_API_KEY_FILE).".into())
                        } else {
                            let mut messages = Vec::new();
                            if let Some(sys) = system.filter(|s| !s.is_empty()) {
                                messages.push(json!({ "role": "system", "content": sys }));
                            }
                            messages.push(json!({ "role": "user", "content": prompt }));
                            match crate::network_proxy::builder()
                                .timeout(Duration::from_secs(60))
                                .build()
                            {
                                Err(e) => Err(e.to_string()),
                                Ok(client) => match client
                                    .post(format!("{base_url}/chat/completions"))
                                    .bearer_auth(api_key)
                                    .json(&json!({ "model": model, "messages": messages }))
                                    .send()
                                    .await
                                {
                                    Ok(resp) => {
                                        let status = resp.status();
                                        let body: Value = resp.json().await.unwrap_or(Value::Null);
                                        if !status.is_success() {
                                            Err(format!("LLM gateway returned HTTP {status}: {body}"))
                                        } else {
                                            let content = body["choices"][0]["message"]["content"]
                                                .as_str()
                                                .unwrap_or("")
                                                .to_string();
                                            let used_model = body["model"].as_str().unwrap_or(&model);
                                            serde_json::to_string_pretty(&json!({
                                                "model": used_model,
                                                "content": content
                                            }))
                                            .map_err(|e| e.to_string())
                                        }
                                    }
                                    Err(e) => Err(format!("LLM gateway request failed: {}", e.without_url())),
                                },
                            }
                        }
                    }
                }
                "ws_pods_list" => {
                    workspace_board::ws_pods_list()
                        .and_then(|p| serde_json::to_string_pretty(&p).map_err(|e| e.to_string()))
                }
                "ws_pod_create" => {
                    let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let topic = args.get("topic").and_then(|v| v.as_str()).map(String::from);
                    let members = args.get("members").and_then(|v| v.as_array()).map(|arr| {
                        arr.iter().filter_map(|x| x.as_str().map(String::from)).collect()
                    });
                    workspace_board::ws_pod_create(app, name, topic, members)
                        .and_then(|p| serde_json::to_string_pretty(&p).map_err(|e| e.to_string()))
                }
                "ws_pod_messages" => {
                    let pid = args.get("pod_id").and_then(|v| v.as_str()).unwrap_or("pod-general").to_string();
                    let since = args.get("since_id").and_then(|v| v.as_str()).map(String::from);
                    workspace_board::ws_pod_messages(pid, since)
                        .and_then(|m| serde_json::to_string_pretty(&m).map_err(|e| e.to_string()))
                }
                "ws_pod_claim" => {
                    let mid = args.get("message_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let agent = args.get("agent").and_then(|v| v.as_str()).map(String::from);
                    workspace_board::ws_pod_claim(app, mid, agent)
                        .and_then(|ok| serde_json::to_string_pretty(&json!({ "ok": ok })).map_err(|e| e.to_string()))
                }
                "hippo_question_list" => {
                    let st = args.get("status").and_then(|v| v.as_str()).map(String::from);
                    hippo_engine::hippo_question_list(st)
                        .and_then(|q| serde_json::to_string_pretty(&q).map_err(|e| e.to_string()))
                }
                "hippo_question_post" => {
                    let q = args.get("question").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let ctx = args.get("context").and_then(|v| v.as_str()).map(String::from);
                    let by = args.get("asked_by").and_then(|v| v.as_str()).unwrap_or("agent").to_string();
                    let proj = args.get("project").and_then(|v| v.as_str()).map(String::from);
                    hippo_engine::hippo_question_post(app, q, ctx, Some(by), proj)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "hippo_question_resolve" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let ans = args.get("answer").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let dis = args.get("dismiss").and_then(|v| v.as_bool());
                    hippo_engine::hippo_question_resolve(app, id, ans, dis)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "ws_approvals_list" => {
                    let st = args.get("status").and_then(|v| v.as_str()).map(String::from);
                    workspace_board::ws_approvals_list(st)
                        .and_then(|a| serde_json::to_string_pretty(&a).map_err(|e| e.to_string()))
                }
                "ws_approval_create" => {
                    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let req_by = args.get("requested_by").and_then(|v| v.as_str()).unwrap_or("agent").to_string();
                    let risk = args.get("risk").and_then(|v| v.as_str()).unwrap_or("medium").to_string();
                    let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("workspace").to_string();
                    let params = args.get("params_json").and_then(|v| v.as_str()).unwrap_or("{}").to_string();
                    let ttl = args.get("ttl_minutes").and_then(|v| v.as_i64()).unwrap_or(60);
                    workspace_board::ws_approval_create(app, action, req_by, risk, target, params, ttl)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "ws_approval_resolve" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let approve = args.get("approve").and_then(|v| v.as_bool()).unwrap_or(false);
                    workspace_board::ws_approval_resolve(app, id, approve)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "plaza_cards_list" => {
                    let actor = plaza_server::actor_from_principal(&principal);
                    let q = args.get("q").and_then(|v| v.as_str());
                    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as u32;
                    let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    plaza_server::PlazaStore::open_default()
                        .and_then(|s| s.list_cards(&actor, q, limit, offset))
                        .map_err(|e| format!("{e:?}"))
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "plaza_card_publish" => {
                    let actor = plaza_server::actor_from_principal(&principal);
                    let card = args.get("card").cloned().unwrap_or(Value::Null);
                    plaza_server::PlazaStore::open_default()
                        .and_then(|s| s.publish_card(&actor, &card))
                        .map_err(|e| format!("{e:?}"))
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "runner_presets" => {
                    serde_json::to_string_pretty(&runner_engine::runner_presets()).map_err(|e| e.to_string())
                }
                "webdav_status" => {
                    webdav::webdav_status()
                        .and_then(|s| serde_json::to_string_pretty(&s).map_err(|e| e.to_string()))
                }
                "sandbox_probe" => {
                    sandbox::sandbox_probe()
                        .await
                        .and_then(|s| serde_json::to_string_pretty(&s).map_err(|e| e.to_string()))
                }
                "sandbox_policies_list" => {
                    sandbox::list_policies()
                        .and_then(|p| serde_json::to_string_pretty(&p).map_err(|e| e.to_string()))
                }
                "sandbox_receipts_list" => {
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(30) as usize;
                    sandbox::list_receipts(lim)
                        .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                }
                "tsk_task_enqueue" => {
                    match serde_json::from_value::<tsk_engine::EnqueueTskInput>(args) {
                        Ok(inp) => tsk_engine::enqueue_task(app, inp)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "tsk_tasks_list" => {
                    tsk_engine::list_tasks()
                        .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                }
                "tsk_worker_status" => {
                    tsk_engine::worker_status(app)
                        .and_then(|s| serde_json::to_string_pretty(&s).map_err(|e| e.to_string()))
                }
                "discover" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
                    serde_json::to_string_pretty(&k2p_catalog::discover_tools(q, lim)).map_err(|e| e.to_string())
                }
                "execute_read" => {
                    match K2pStore::open_default() {
                        Ok(store) => k2p_catalog::execute_tiered(&store, ToolTier::Read, &args)
                            .await
                            .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string())),
                        Err(e) => Err(e),
                    }
                }
                "execute_write" => {
                    match K2pStore::open_default() {
                        Ok(store) => k2p_catalog::execute_tiered(&store, ToolTier::Write, &args)
                            .await
                            .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string())),
                        Err(e) => Err(e),
                    }
                }
                "execute_destructive" => {
                    match K2pStore::open_default() {
                        Ok(store) => k2p_catalog::execute_tiered(&store, ToolTier::Destructive, &args)
                            .await
                            .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string())),
                        Err(e) => Err(e),
                    }
                }
                other if crate::memory_mcp::is_memory_tool(other) => {
                    crate::memory_mcp::call_tool(other, &args)
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "orchestrator_status" => {
                    crate::orchestrator::orchestrator_status()
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "agent_upsert" => {
                    match serde_json::from_value::<crate::orchestrator::UpsertAgentInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::upsert_agent(inp)
                            .and_then(|a| serde_json::to_string_pretty(&a).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "agent_delete" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        Err("id is required".into())
                    } else {
                        crate::orchestrator::delete_agent(id).map(|b| format!("agent {id} deleted: {b}"))
                    }
                }
                "runner_upsert" => {
                    match serde_json::from_value::<crate::orchestrator::UpsertRunnerInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::upsert_custom_runner(inp)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "runner_delete" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        Err("id is required".into())
                    } else {
                        crate::orchestrator::delete_custom_runner(id).map(|b| format!("runner {id} deleted: {b}"))
                    }
                }
                "team_build" => {
                    match serde_json::from_value::<crate::orchestrator::BuildTeamInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::build_team(inp)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "team_upsert" => {
                    match serde_json::from_value::<crate::orchestrator::UpsertTeamInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::upsert_team(inp)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "team_delete" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        Err("id is required".into())
                    } else {
                        crate::orchestrator::delete_team(id).map(|b| format!("team {id} deleted: {b}"))
                    }
                }
                "team_list" => {
                    crate::orchestrator::list_teams()
                        .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                }
                "task_create" => {
                    match serde_json::from_value::<crate::orchestrator::CreateTaskInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::create_task(inp)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "task_assign" => {
                    let task_id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
                    let agent_id = args.get("agent_id").and_then(|v| v.as_str()).unwrap_or("");
                    if task_id.is_empty() || agent_id.is_empty() {
                        Err("task_id and agent_id are required".into())
                    } else {
                        crate::orchestrator::assign_task(task_id, agent_id)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                    }
                }
                "task_sync" => {
                    let task_id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
                    if task_id.is_empty() {
                        Err("task_id is required".into())
                    } else {
                        crate::orchestrator::sync_task(task_id)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                    }
                }
                "task_review" => {
                    let task_id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
                    if task_id.is_empty() {
                        Err("task_id is required".into())
                    } else {
                        match serde_json::from_value::<crate::orchestrator::ReviewTaskInput>(args.clone())
                        {
                            Ok(input) => crate::orchestrator::review_task(task_id, input)
                                .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string())),
                            Err(e) => Err(format!("Invalid arguments: {e}")),
                        }
                    }
                }
                "task_push" => {
                    let task_id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
                    if task_id.is_empty() {
                        Err("task_id is required".into())
                    } else {
                        let pusher_id = args.get("pusher_id").and_then(|v| v.as_str());
                        crate::orchestrator::push_task(task_id, pusher_id)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                    }
                }
                "task_cancel" => {
                    let task_id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
                    if task_id.is_empty() {
                        Err("task_id is required".into())
                    } else {
                        crate::orchestrator::cancel_task(task_id)
                            .and_then(|t| serde_json::to_string_pretty(&t).map_err(|e| e.to_string()))
                    }
                }
                "task_delete" => {
                    let task_id = args.get("task_id").and_then(|v| v.as_str()).unwrap_or("");
                    if task_id.is_empty() {
                        Err("task_id is required".into())
                    } else {
                        crate::orchestrator::delete_task(task_id).map(|b| format!("task {task_id} deleted: {b}"))
                    }
                }
                "pipeline_status" => {
                    crate::orchestrator::pipeline_status()
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "repo_register" => {
                    match serde_json::from_value::<crate::orchestrator::RegisterRepoInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::register_repo(inp)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "repo_list" => {
                    crate::orchestrator::list_repos()
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "repo_delete" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        Err("id is required".into())
                    } else {
                        crate::orchestrator::delete_repo(id).map(|b| format!("repo {id} deleted: {b}"))
                    }
                }
                "plan_upsert" => {
                    match serde_json::from_value::<crate::orchestrator::UpsertPlanInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::upsert_plan(inp)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "plan_list" => {
                    crate::orchestrator::list_plans()
                        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                }
                "plan_get" => {
                    let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        Err("id is required".into())
                    } else {
                        crate::orchestrator::get_plan(id)
                            .and_then(|opt| serde_json::to_string_pretty(&opt).map_err(|e| e.to_string()))
                    }
                }
                "plan_version_save" => {
                    let plan_id = args.get("plan_id").and_then(|v| v.as_str()).unwrap_or("");
                    if plan_id.is_empty() {
                        Err("plan_id is required".into())
                    } else {
                        let plan_json = args
                            .get("plan_json")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        let created_by =
                            args.get("created_by").and_then(|v| v.as_str()).unwrap_or("operator");
                        let note = args.get("note").and_then(|v| v.as_str()).unwrap_or("");
                        crate::orchestrator::save_plan_version(plan_id, plan_json, created_by, note)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                    }
                }
                "plan_versions_list" => {
                    let plan_id = args.get("plan_id").and_then(|v| v.as_str()).unwrap_or("");
                    if plan_id.is_empty() {
                        Err("plan_id is required".into())
                    } else {
                        crate::orchestrator::list_plan_versions(plan_id)
                            .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
                    }
                }
                "plan_release" => {
                    let plan_id = args.get("plan_id").and_then(|v| v.as_str()).unwrap_or("");
                    if plan_id.is_empty() {
                        Err("plan_id is required".into())
                    } else {
                        let approved = args.get("approved").and_then(|v| v.as_bool()).unwrap_or(false);
                        let approved_by =
                            args.get("approved_by").and_then(|v| v.as_str()).unwrap_or("operator");
                        crate::orchestrator::release_plan(plan_id, approved_by, approved)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                    }
                }
                "generate_plan" => {
                    match serde_json::from_value::<crate::orchestrator::GeneratePlanInput>(args.clone())
                    {
                        Ok(inp) => crate::orchestrator::generate_plan(inp)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string())),
                        Err(e) => Err(format!("Invalid arguments: {e}")),
                    }
                }
                "production_readiness" => {
                    let team_id = args.get("team_id").and_then(|v| v.as_str()).unwrap_or("");
                    if team_id.is_empty() {
                        Err("team_id is required".into())
                    } else {
                        crate::orchestrator::production_readiness(team_id)
                            .and_then(|r| serde_json::to_string_pretty(&r).map_err(|e| e.to_string()))
                    }
                }
                other if k2p_catalog::is_k2p_tool(other) => {
                    match K2pStore::open_default() {
                        Ok(store) => store
                            .execute_async(other, &args)
                            .await
                            .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string())),
                        Err(e) => Err(e),
                    }
                }
                other => Err(format!("Unknown tool '{other}'")),
            };

            match result {
                Ok(text) => (
                    json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": false
                        }
                    }),
                    None,
                ),
                Err(err) => (
                    json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": err }],
                            "isError": true
                        }
                    }),
                    None,
                ),
            }
        }
        other => (
            json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": { "code": -32601, "message": format!("Method not found: {other}") }
            }),
            None,
        ),
    }
}

/// Streamable HTTP `GET /mcp` — SSE stream scoped to the authenticated principal.
pub async fn http_mcp_sse(
    principal_ext: Option<Extension<Principal>>,
    headers: HeaderMap,
) -> Response {
    let principal = principal_ext
        .map(|Extension(p)| p)
        .unwrap_or_else(Principal::local_dev);
    if let Some(sid) = headers.get(MCP_SESSION_HEADER).and_then(|v| v.to_str().ok()) {
        let valid = mcp_sessions().lock().map(|s| s.contains(sid)).unwrap_or(false);
        if !valid {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "Unknown MCP session" }))).into_response();
        }
    }
    let rx = events::subscribe();
    let stream = Box::pin(futures_util::stream::unfold(rx, move |mut rx| {
        let principal = principal.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if !principal.can_access_project(ev.project_id.as_deref()) {
                            continue;
                        }
                        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                        return Some((
                            Ok::<SseEvent, Infallible>(
                                SseEvent::default()
                                    .id(ev.seq.to_string())
                                    .event(ev.event_type)
                                    .data(data),
                            ),
                            rx,
                        ));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    }));
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive"))
        .into_response()
}

/// Streamable HTTP `DELETE /mcp` — terminate MCP session.
pub async fn http_mcp_delete(headers: HeaderMap) -> Response {
    if let Some(sid) = headers.get(MCP_SESSION_HEADER).and_then(|v| v.to_str().ok()) {
        if let Ok(mut s) = mcp_sessions().lock() {
            s.remove(sid);
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_tools_list_exposes_all_hub_tsk_sharbh_and_279_k2p_tools() {
        let payload = mcp_tools_list();
        let tools = payload["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 363);
        let names: HashSet<&str> = tools
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for required in [
            "hub_context",
            "llm_providers_list",
            "llm_models_list",
            "llm_chat",
            "ws_pods_list",
            "ws_pod_create",
            "ws_pod_messages",
            "ws_pod_claim",
            "hippo_question_list",
            "hippo_question_post",
            "hippo_question_resolve",
            "ws_approvals_list",
            "ws_approval_create",
            "ws_approval_resolve",
            "plaza_cards_list",
            "plaza_card_publish",
            "runner_presets",
            "webdav_status",
            "sandbox_probe",
            "sandbox_policies_list",
            "sandbox_receipts_list",
            "tsk_task_enqueue",
            "tsk_tasks_list",
            "tsk_worker_status",
            "discover",
            "execute_read",
            "execute_write",
            "execute_destructive",
            "accept_intake_request",
            "create_ai_agent",
            "run_ai_agent",
            "create_agent_workflow",
            "view_issue_images",
            "recall_memory",
            "save_memory",
            "forget_memory",
            "get_user_profile",
            "list_memory_domains",
            "list_shared_skills",
            "read_shared_skill",
            "read_memory_evidence",
            "orchestrator_status",
            "agent_upsert",
            "agent_delete",
            "runner_upsert",
            "runner_delete",
            "team_build",
            "team_upsert",
            "team_delete",
            "team_list",
            "task_create",
            "task_assign",
            "task_sync",
            "task_review",
            "task_push",
            "task_cancel",
            "task_delete",
            "pipeline_status",
        ] {
            assert!(names.contains(required), "missing MCP tool: {required}");
        }
        for &k2p_name in crate::k2p_catalog::EXACT_279_NAMES.iter() {
            assert!(names.contains(k2p_name), "missing Know2Plan tool: {k2p_name}");
        }
    }
}
