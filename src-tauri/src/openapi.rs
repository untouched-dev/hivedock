//! Generated OpenAPI 3.1 contract (`GET /api/openapi.json`) for HiveDock Hub.

use serde_json::{json, Value};

/// Single source of truth for REST endpoints validated against `web_server.rs`.
pub const DOCUMENTED_PATHS: &[&str] = &[
    "/api/health",
    "/api/ready",
    "/api/openapi.json",
    "/api/auth/status",
    "/api/auth/login",
    "/api/auth/logout",
    "/api/auth/email-challenge",
    "/api/auth/verify-challenge",
    "/api/auth/send-key",
    "/api/events",
    "/api/hub/health",
    "/api/hub/context",
    "/api/hub/code/fras",
    "/mcp",
    "/api/v1/admin/agent-keys",
    "/api/v1/admin/agent-keys/{id}",
    "/api/v1/admin/agent-keys/{id}/rotate",
    "/api/v1/admin/doctor",
    "/api/v1/admin/audit",
    "/api/v1/workspace/projects",
    "/api/v1/workspace/issues",
    "/api/v1/workspace/pods/{pod_id}/messages",
    "/api/v1/workspace/pods/claim",
    "/api/v1/approvals",
    "/api/v1/memory",
    "/api/v1/memory/recall",
    "/api/v1/knowledge/docs",
    "/api/v1/knowledge/preamble",
    "/api/v1/skills/search",
    "/api/v1/skills/match",
    "/api/v1/code/index",
    "/api/v1/code/fras",
    "/api/v1/runner/jobs",
    "/api/v1/runner/jobs/claim",
    "/api/v1/workflows",
    "/api/v1/webhooks",
    "/api/v1/notifications",
    "/api/v1/blobs",
];

pub fn build_openapi_spec() -> Value {
    let mut paths = serde_json::Map::new();
    for p in DOCUMENTED_PATHS {
        let mut ops = serde_json::Map::new();
        match *p {
            "/api/health" | "/api/ready" | "/api/openapi.json" | "/api/auth/status"
            | "/api/events" | "/api/hub/health" | "/api/v1/admin/doctor" | "/api/v1/admin/audit"
            | "/api/v1/knowledge/preamble" | "/api/v1/skills/search" => {
                ops.insert(
                    "get".into(),
                    json!({
                        "summary": format!("GET {p}"),
                        "responses": { "200": { "description": "OK" }, "401": { "description": "Unauthorized" } }
                    }),
                );
            }
            "/api/v1/admin/agent-keys/{id}" => {
                ops.insert(
                    "delete".into(),
                    json!({
                        "summary": "Revoke agent key",
                        "responses": { "200": { "description": "Revoked" }, "403": { "description": "Forbidden" } }
                    }),
                );
            }
            "/mcp" => {
                ops.insert("post".into(), json!({ "summary": "MCP Streamable HTTP JSON-RPC 2.0", "responses": { "200": { "description": "OK" } } }));
                ops.insert("get".into(), json!({ "summary": "MCP Streamable HTTP SSE stream", "responses": { "200": { "description": "SSE" } } }));
                ops.insert("delete".into(), json!({ "summary": "Terminate MCP session", "responses": { "200": { "description": "Closed" } } }));
            }
            "/api/v1/admin/agent-keys" | "/api/v1/workspace/issues" | "/api/v1/workspace/projects"
            | "/api/v1/workspace/pods/{pod_id}/messages" | "/api/v1/approvals"
            | "/api/v1/memory" | "/api/v1/knowledge/docs" | "/api/v1/runner/jobs"
            | "/api/v1/workflows" | "/api/v1/webhooks" | "/api/v1/notifications" | "/api/v1/blobs" => {
                ops.insert("get".into(), json!({ "summary": format!("List {p}"), "responses": { "200": { "description": "OK" } } }));
                ops.insert(
                    "post".into(),
                    json!({
                        "summary": format!("Create/mutate {p}"),
                        "parameters": [{ "name": "Idempotency-Key", "in": "header", "required": false, "schema": { "type": "string" } }],
                        "responses": { "200": { "description": "OK" }, "409": { "description": "Idempotency conflict" } }
                    }),
                );
            }
            _ => {
                ops.insert(
                    "post".into(),
                    json!({
                        "summary": format!("POST {p}"),
                        "responses": { "200": { "description": "OK" }, "401": { "description": "Unauthorized" }, "403": { "description": "Forbidden" } }
                    }),
                );
            }
        }
        paths.insert((*p).to_string(), Value::Object(ops));
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "HiveDock (mango) Unified Hub API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Agora-native HTTP/SSE/MCP Hub API sharing one RBAC/Scope policy layer."
        },
        "servers": [{ "url": "https://hive.untouched.dev" }],
        "components": {
            "securitySchemes": {
                "cookieAuth": { "type": "apiKey", "in": "cookie", "name": "hivedock_session" },
                "bearerAuth": { "type": "http", "scheme": "bearer" },
                "apiKeyAuth": { "type": "apiKey", "in": "header", "name": "X-API-Key" }
            }
        },
        "security": [{ "cookieAuth": [] }, { "bearerAuth": [] }, { "apiKeyAuth": [] }],
        "paths": paths
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_spec_contains_all_core_routes() {
        let spec = build_openapi_spec();
        assert_eq!(spec["openapi"], "3.1.0");
        let paths = spec["paths"].as_object().expect("paths object");
        for p in DOCUMENTED_PATHS {
            assert!(paths.contains_key(*p), "missing path in openapi: {p}");
        }
    }
}
