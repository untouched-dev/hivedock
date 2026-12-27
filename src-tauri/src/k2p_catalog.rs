//! Native Rust Know2Plan 279-Function Live MCP Catalog & BM25 Smart Discovery.
//!
//! Absorbs Know2Plan's complete 279-tool catalog, tier annotations (`read`,
//! `write`, `destructive`), resource taxonomy, alias expansion, and BM25 tool
//! search (`discover`, `execute_read`, `execute_write`, `execute_destructive`)
//! alongside direct MCP invocation of all 279 functions.

use crate::k2p_engine::K2pStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub const EXACT_279_COUNT: usize = 279;

pub const EXACT_279_NAMES: [&str; EXACT_279_COUNT] = [
    "accept_intake_request",
    "accept_invite",
    "add_attachment",
    "add_comment",
    "add_comment_reaction",
    "add_document_asset",
    "add_document_asset_from_chat",
    "add_document_comment",
    "add_issue_watcher",
    "add_member",
    "archive_document",
    "archive_issue",
    "bulk_add_issue_labels",
    "bulk_archive_issues",
    "bulk_complete_issues",
    "bulk_delete_issues",
    "bulk_update_issues",
    "cancel_agent_run",
    "cancel_agent_schedule_run",
    "cancel_agent_schedule_runs",
    "cancel_agent_workflow_run",
    "copy_agent_workflow",
    "copy_project",
    "count_intake_requests",
    "create_action",
    "create_agent_schedule",
    "create_agent_skill",
    "create_agent_workflow",
    "create_ai_agent",
    "create_chart",
    "create_checklist",
    "create_checklist_item",
    "create_checklist_items",
    "create_column",
    "create_custom_field",
    "create_cycle",
    "create_dashboard",
    "create_document",
    "create_initiative",
    "create_invite",
    "create_issue",
    "create_issue_template",
    "create_issue_type",
    "create_label",
    "create_label_group",
    "create_note_board",
    "create_project",
    "create_project_template",
    "create_role",
    "create_view",
    "create_webhook",
    "create_worklog",
    "decline_intake_request",
    "delete_action",
    "delete_agent_schedule",
    "delete_agent_skill",
    "delete_agent_skill_reference",
    "delete_agent_workflow",
    "delete_ai_agent",
    "delete_attachment",
    "delete_checklist",
    "delete_checklist_item",
    "delete_column",
    "delete_comment",
    "delete_custom_field",
    "delete_cycle",
    "delete_dashboard",
    "delete_document",
    "delete_document_asset",
    "delete_initiative",
    "delete_invite",
    "delete_issue",
    "delete_issue_template",
    "delete_issue_type",
    "delete_label",
    "delete_label_group",
    "delete_note_board",
    "delete_project",
    "delete_project_template",
    "delete_role",
    "delete_view",
    "delete_webhook",
    "delete_worklog",
    "discover_github_skills",
    "duplicate_document",
    "export_agent_workflow",
    "export_document",
    "export_project_template",
    "file_intake_request",
    "finish_cycle",
    "get_agent_run",
    "get_agent_run_stats",
    "get_agent_skill",
    "get_agent_skill_markdown",
    "get_agent_skill_reference",
    "get_agent_workflow",
    "get_agent_workflow_run",
    "get_agent_workload",
    "get_ai_agent",
    "get_ai_agent_invocation_secret",
    "get_current_user",
    "get_cycle",
    "get_cycle_report",
    "get_cycle_velocity",
    "get_document",
    "get_document_revision",
    "get_initiative",
    "get_initiative_report",
    "get_intake_request",
    "get_invite",
    "get_issue",
    "get_issue_by_number",
    "get_note_board",
    "get_project",
    "get_project_activity",
    "get_project_breakdown",
    "get_project_burnup",
    "get_project_pulse",
    "get_project_stats",
    "get_project_template",
    "get_project_throughput",
    "get_role_usage",
    "get_unread_notification_count",
    "get_webhook_stats",
    "import_agent_workflow",
    "import_project_template",
    "link_document_initiative",
    "link_document_issue",
    "link_issues",
    "list_actions",
    "list_agent_runs",
    "list_agent_schedule_runs",
    "list_agent_schedules",
    "list_agent_skill_options",
    "list_agent_skills",
    "list_agent_workflow_copy_targets",
    "list_agent_workflow_hooks",
    "list_agent_workflow_runs",
    "list_agent_workflows",
    "list_ai_agent_configured_tools",
    "list_ai_agent_skills",
    "list_ai_agent_tools",
    "list_ai_agents",
    "list_attachments",
    "list_configured_tool_options",
    "list_configured_tools",
    "list_custom_fields",
    "list_cycles",
    "list_cycles_all_projects",
    "list_dashboards",
    "list_document_assets",
    "list_document_comments",
    "list_document_initiatives",
    "list_document_issues",
    "list_document_revisions",
    "list_documents",
    "list_initiative_activity",
    "list_initiative_attachments",
    "list_initiative_documents",
    "list_initiatives",
    "list_intake_forms",
    "list_intake_requests",
    "list_integration_credentials",
    "list_integrations",
    "list_invites",
    "list_issue_activity",
    "list_issue_documents",
    "list_issue_templates",
    "list_issues",
    "list_issues_all_projects",
    "list_member_candidates",
    "list_members",
    "list_note_boards",
    "list_notifications",
    "list_permission_catalog",
    "list_project_repositories",
    "list_project_templates",
    "list_projects",
    "list_provider_models",
    "list_role_options",
    "list_roles",
    "list_teams",
    "list_views",
    "list_webhook_deliveries",
    "list_webhook_event_types",
    "list_webhooks",
    "list_worklogs",
    "list_workspace_project_templates",
    "lock_document",
    "mark_all_notifications_read",
    "mark_intake_request_duplicate",
    "mark_notification_read",
    "move_issue",
    "move_subtasks",
    "no_result_workflow_step",
    "publish_view",
    "read_chat_attachment",
    "read_workflow_step",
    "regenerate_ai_agent_key",
    "reject_invite",
    "remove_comment_reaction",
    "remove_issue_watcher",
    "remove_member",
    "rename_checklist",
    "renew_agent_workflow_hook_url",
    "renew_invite",
    "reorder_actions",
    "reorder_checklist_items",
    "reorder_checklists",
    "reorder_columns",
    "reorder_dashboards",
    "reorder_views",
    "reply_to_intake_request",
    "restore_document",
    "restore_document_revision",
    "restore_issue",
    "retry_agent_workflow_run",
    "rotate_agent_workflow_hook_secret",
    "rotate_ai_agent_invocation_secret",
    "rotate_webhook_secret",
    "run_agent_schedule",
    "run_agent_workflow",
    "run_ai_agent",
    "search_issues",
    "search_issues_all_projects",
    "search_workflow_run",
    "send_back_workflow_step",
    "send_invite_email",
    "set_ai_agent_configured_tools",
    "set_ai_agent_projects",
    "set_ai_agent_skills",
    "set_document_access",
    "set_document_pin",
    "set_document_preference",
    "set_issue_field_value",
    "set_member_description",
    "set_member_role",
    "snooze_intake_request",
    "start_next_cycle",
    "test_ai_agent_invocation",
    "transfer_cycle_issues",
    "transfer_document_ownership",
    "unlink_document_initiative",
    "unlink_document_issue",
    "unlink_issues",
    "unlock_document",
    "update_action",
    "update_agent_schedule",
    "update_agent_skill",
    "update_agent_skill_reference",
    "update_agent_workflow",
    "update_ai_agent",
    "update_checklist_item",
    "update_column",
    "update_comment",
    "update_custom_field",
    "update_cycle",
    "update_dashboard",
    "update_document",
    "update_document_comment",
    "update_initiative",
    "update_issue",
    "update_issue_template",
    "update_issue_type",
    "update_label",
    "update_label_group",
    "update_note_board",
    "update_project",
    "update_project_preferences",
    "update_project_template",
    "update_role",
    "update_view",
    "update_webhook",
    "update_worklog",
    "upload_chat_attachment",
    "view_attachment",
    "view_document_asset",
    "view_initiative_images",
    "view_issue_images",
];

pub const RESOURCES: &[&str] = &[
    "issue",
    "comment",
    "checklist",
    "worklog",
    "attachment",
    "watcher",
    "label",
    "custom field",
    "issue type",
    "template",
    "column",
    "cycle",
    "initiative",
    "intake",
    "document",
    "view",
    "dashboard",
    "chart",
    "action",
    "note board",
    "project",
    "member",
    "role",
    "invite",
    "team",
    "notification",
    "webhook",
    "agent",
    "workflow",
    "skill",
    "schedule",
    "integration",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolTier {
    Read,
    Write,
    Destructive,
}

impl ToolTier {
    pub fn execute_tool_name(self) -> &'static str {
        match self {
            ToolTier::Read => "execute_read",
            ToolTier::Write => "execute_write",
            ToolTier::Destructive => "execute_destructive",
        }
    }

    pub fn required_scope(self) -> &'static str {
        match self {
            ToolTier::Read => "mcp:read",
            ToolTier::Write => "workspace:write",
            ToolTier::Destructive => "mcp:write",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct K2pToolDef {
    pub name: &'static str,
    pub description: String,
    pub resource: &'static str,
    pub tier: ToolTier,
    pub execute_via: &'static str,
    pub input_schema: Value,
    pub annotations: Value,
}

pub fn is_k2p_tool(name: &str) -> bool {
    EXACT_279_NAMES.binary_search(&name).is_ok()
}

pub fn classify_tier(name: &str) -> ToolTier {
    if name.starts_with("delete_")
        || name.starts_with("bulk_delete_")
        || name.starts_with("remove_")
        || name.starts_with("regenerate_")
        || name.starts_with("rotate_")
    {
        ToolTier::Destructive
    } else if name.starts_with("get_")
        || name.starts_with("list_")
        || name.starts_with("search_")
        || name.starts_with("count_")
        || name.starts_with("view_")
        || name.starts_with("read_")
        || name.starts_with("export_")
        || name == "discover_github_skills"
    {
        ToolTier::Read
    } else {
        ToolTier::Write
    }
}

pub fn classify_resource(name: &str) -> &'static str {
    if name.contains("intake") {
        "intake"
    } else if name.contains("workflow") {
        "workflow"
    } else if name.contains("schedule") {
        "schedule"
    } else if name.contains("skill") {
        "skill"
    } else if name.contains("agent") || name.contains("configured_tool") || name == "list_provider_models" {
        "agent"
    } else if name.contains("document") {
        "document"
    } else if name.contains("note_board") {
        "note board"
    } else if name.contains("checklist") {
        "checklist"
    } else if name.contains("worklog") {
        "worklog"
    } else if name.contains("comment") {
        "comment"
    } else if name.contains("watcher") {
        "watcher"
    } else if name.contains("custom_field") || name == "set_issue_field_value" {
        "custom field"
    } else if name.contains("issue_type") {
        "issue type"
    } else if name.contains("label") {
        "label"
    } else if name.contains("column") {
        "column"
    } else if name.contains("cycle") {
        "cycle"
    } else if name.contains("initiative") {
        "initiative"
    } else if name.contains("attachment") {
        "attachment"
    } else if name.contains("template") {
        "template"
    } else if name.contains("dashboard") {
        "dashboard"
    } else if name.contains("chart") {
        "chart"
    } else if name.contains("view") {
        "view"
    } else if name.contains("action") {
        "action"
    } else if name.contains("webhook") {
        "webhook"
    } else if name.contains("notification") {
        "notification"
    } else if name.contains("invite") {
        "invite"
    } else if name.contains("role") || name == "list_permission_catalog" {
        "role"
    } else if name.contains("member") || name == "get_current_user" {
        "member"
    } else if name.contains("team") {
        "team"
    } else if name.contains("integration") {
        "integration"
    } else if name.contains("project") {
        "project"
    } else {
        "issue"
    }
}

fn schema_for_tool(name: &str, resource: &str) -> Value {
    let mut props = serde_json::Map::new();
    props.insert(
        "project_id".into(),
        json!({ "type": "string", "description": "Project ID or key (defaults to HIVE)." }),
    );
    if name.contains("issue") || matches!(resource, "comment" | "checklist" | "worklog" | "watcher" | "attachment") {
        props.insert("issue_id".into(), json!({ "type": "string", "description": "Issue ID or key (e.g. HIVE-1)." }));
    }
    if name.contains("by_number") {
        props.insert("number".into(), json!({ "type": "integer", "description": "Issue sequence number within project." }));
    }
    if name.starts_with("bulk_") {
        props.insert("issue_ids".into(), json!({ "type": "array", "items": { "type": "string" } }));
    }
    if name.starts_with("reorder_") {
        props.insert("ids".into(), json!({ "type": "array", "items": { "type": "string" } }));
    }
    if name.starts_with("search_") || name == "discover_github_skills" {
        props.insert("query".into(), json!({ "type": "string", "description": "Search query keywords." }));
    }
    if name.starts_with("create_") || name.starts_with("update_") || name == "file_intake_request" || name == "rename_checklist" {
        props.insert("title".into(), json!({ "type": "string" }));
        props.insert("name".into(), json!({ "type": "string" }));
        props.insert("description".into(), json!({ "type": "string" }));
    }
    if name.contains("document") {
        props.insert("document_id".into(), json!({ "type": "string" }));
        props.insert("content".into(), json!({ "type": "string" }));
    }
    if name.contains("comment") || name == "reply_to_intake_request" {
        props.insert("comment_id".into(), json!({ "type": "string" }));
        props.insert("body".into(), json!({ "type": "string" }));
    }
    if name.contains("cycle") {
        props.insert("cycle_id".into(), json!({ "type": "string" }));
        props.insert("start_date".into(), json!({ "type": "string" }));
        props.insert("end_date".into(), json!({ "type": "string" }));
    }
    if name.contains("initiative") {
        props.insert("initiative_id".into(), json!({ "type": "string" }));
    }
    if name.contains("intake") {
        props.insert("request_id".into(), json!({ "type": "string" }));
    }
    if name.contains("agent") {
        props.insert("agent_id".into(), json!({ "type": "string" }));
        props.insert("prompt".into(), json!({ "type": "string" }));
        props.insert("model".into(), json!({ "type": "string" }));
    }
    if name.contains("workflow") {
        props.insert("workflow_id".into(), json!({ "type": "string" }));
        props.insert("run_id".into(), json!({ "type": "string" }));
        props.insert("step_id".into(), json!({ "type": "string" }));
    }
    if name.contains("schedule") {
        props.insert("schedule_id".into(), json!({ "type": "string" }));
        props.insert("cron".into(), json!({ "type": "string" }));
    }
    if name.starts_with("get_") || name.starts_with("update_") || name.starts_with("delete_") {
        props.insert("id".into(), json!({ "type": "string", "description": "Target entity ID." }));
    }
    json!({
        "type": "object",
        "properties": props,
    })
}

fn humanize_description(name: &str, resource: &str, tier: ToolTier) -> String {
    let readable = name.replace('_', " ");
    let mode = match tier {
        ToolTier::Read => "Read-only query",
        ToolTier::Write => "State-mutating operation",
        ToolTier::Destructive => "Destructive or secret-rotating operation",
    };
    format!("Know2Plan [{resource}]: {readable} ({mode}).")
}

pub fn catalog_definitions() -> Vec<K2pToolDef> {
    EXACT_279_NAMES
        .iter()
        .map(|&name| {
            let tier = classify_tier(name);
            let resource = classify_resource(name);
            let description = humanize_description(name, resource, tier);
            let input_schema = schema_for_tool(name, resource);
            let annotations = json!({
                "readOnlyHint": tier == ToolTier::Read,
                "destructiveHint": tier == ToolTier::Destructive,
                "idempotentHint": tier == ToolTier::Read,
                "openWorldHint": false,
            });
            K2pToolDef {
                name,
                description,
                resource,
                tier,
                execute_via: tier.execute_tool_name(),
                input_schema,
                annotations,
            }
        })
        .collect()
}

pub fn mcp_discovery_meta_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "discover",
            "description": format!(
                "Search the 279-tool Know2Plan catalog by keywords, aliases, or exact tool name using BM25 ranking. Resources: {}.",
                RESOURCES.join(", ")
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords (e.g. 'sprint velocity', 'delete label') or exact tool name." },
                    "limit": { "type": "integer", "default": 10, "minimum": 1, "maximum": 50 }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "execute_read",
            "description": "Execute a read-only Know2Plan catalog tool discovered via `discover`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "execute_write",
            "description": "Execute a state-mutating Know2Plan catalog tool discovered via `discover`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "execute_destructive",
            "description": "Execute a destructive or secret-rotating Know2Plan catalog tool discovered via `discover`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["name"]
            }
        }),
    ]
}

// ── BM25 Smart Discovery Search (Native Rust Port of Know2Plan `catalog.ts`) ──

fn words_of(text: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(text.len() + 8);
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 && c.is_ascii_uppercase() && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit()) {
            spaced.push(' ');
        }
        spaced.push(c);
    }
    spaced
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|word| {
            if word.len() > 4 && word.ends_with("ies") {
                format!("{}y", &word[..word.len() - 3])
            } else if word.len() > 3 && word.ends_with('s') && !word.ends_with("ss") {
                word[..word.len() - 1].to_string()
            } else {
                word.to_string()
            }
        })
        .collect()
}

fn alias_map() -> HashMap<String, Vec<String>> {
    let pairs: &[(&str, &[&str])] = &[
        ("ticket", &["issue"]),
        ("task", &["issue"]),
        ("subtask", &["issue", "parent"]),
        ("bug", &["issue"]),
        ("story", &["issue"]),
        ("card", &["issue"]),
        ("wiki", &["document"]),
        ("page", &["document"]),
        ("doc", &["document"]),
        ("sprint", &["cycle"]),
        ("iteration", &["cycle"]),
        ("velocity", &["throughput", "velocity"]),
        ("burndown", &["burnup"]),
        ("status", &["column", "state"]),
        ("board", &["column", "note"]),
        ("epic", &["initiative"]),
        ("roadmap", &["initiative"]),
        ("okr", &["initiative"]),
        ("goal", &["initiative"]),
        ("tag", &["label"]),
        ("follower", &["watcher"]),
        ("inbox", &["notification"]),
        ("bot", &["agent"]),
        ("assistant", &["agent"]),
        ("whiteboard", &["note", "board"]),
        ("todo", &["checklist"]),
        ("timesheet", &["worklog"]),
        ("triage", &["intake"]),
        ("edit", &["update"]),
        ("modify", &["update"]),
        ("remove", &["delete"]),
        ("show", &["get", "list"]),
        ("find", &["search", "list"]),
        ("make", &["create"]),
        ("add", &["create"]),
        ("trigger", &["run"]),
        ("launch", &["run"]),
        ("stop", &["cancel"]),
        ("clone", &["copy", "duplicate"]),
        ("reset", &["regenerate", "rotate"]),
    ];
    let mut map = HashMap::new();
    for (k, vals) in pairs {
        if let Some(stem) = words_of(k).into_iter().next() {
            let targets: Vec<String> = vals.iter().flat_map(|v| words_of(v)).collect();
            map.insert(stem, targets);
        }
    }
    map
}

pub fn discover_tools(query: &str, limit: usize) -> Value {
    let table = catalog_definitions();
    let trimmed = query.trim();
    let limit = limit.clamp(1, 279);
    if trimmed.is_empty() {
        let items: Vec<Value> = table
            .iter()
            .take(limit)
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "resource": t.resource,
                    "tier": t.tier,
                    "execute": t.execute_via,
                    "inputSchema": t.input_schema,
                    "annotations": t.annotations,
                })
            })
            .collect();
        return json!({ "total": table.len(), "tools": items, "unmatched": [] });
    }

    let lowered = trimmed.to_lowercase();
    if let Some(exact) = table.iter().find(|t| t.name == lowered) {
        return json!({
            "total": 1,
            "tools": [{
                "name": exact.name,
                "description": exact.description,
                "resource": exact.resource,
                "tier": exact.tier,
                "execute": exact.execute_via,
                "inputSchema": exact.input_schema,
                "annotations": exact.annotations,
            }],
            "unmatched": [],
        });
    }

    struct Doc {
        def: K2pToolDef,
        name_words: Vec<String>,
        desc_words: Vec<String>,
        prop_words: Vec<String>,
    }

    let docs: Vec<Doc> = table
        .into_iter()
        .map(|def| {
            let name_words = words_of(def.name);
            let desc_words = words_of(&def.description);
            let prop_words = def
                .input_schema
                .get("properties")
                .and_then(Value::as_object)
                .map(|m| {
                    m.keys()
                        .filter(|k| k.as_str() != "project_id")
                        .flat_map(|k| words_of(k))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Doc {
                def,
                name_words,
                desc_words,
                prop_words,
            }
        })
        .collect();

    let avg = |getter: fn(&Doc) -> &[String]| -> f64 {
        let sum: usize = docs.iter().map(|d| getter(d).len()).sum();
        (sum as f64 / docs.len().max(1) as f64).max(1.0)
    };
    let avg_name = avg(|d| &d.name_words);
    let avg_desc = avg(|d| &d.desc_words);
    let avg_prop = avg(|d| &d.prop_words);

    let mut df: HashMap<String, usize> = HashMap::new();
    for d in &docs {
        let uniq: HashSet<&String> = d
            .name_words
            .iter()
            .chain(d.desc_words.iter())
            .chain(d.prop_words.iter())
            .collect();
        for w in uniq {
            *df.entry(w.clone()).or_insert(0) += 1;
        }
    }

    let aliases = alias_map();
    let terms: Vec<&str> = lowered
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let mut weights: HashMap<String, f64> = HashMap::new();
    let mut unmatched: Vec<String> = Vec::new();

    for term in terms {
        let mut matched_any = false;
        for w in words_of(term) {
            if df.contains_key(&w) {
                let entry = weights.entry(w.clone()).or_insert(0.0);
                if *entry < 1.0 {
                    *entry = 1.0;
                }
                matched_any = true;
            }
            if let Some(als) = aliases.get(&w) {
                for al in als {
                    if df.contains_key(al) {
                        let entry = weights.entry(al.clone()).or_insert(0.0);
                        if *entry < 0.75 {
                            *entry = 0.75;
                        }
                        matched_any = true;
                    }
                }
            }
        }
        if !matched_any {
            unmatched.push(term.to_string());
        }
    }

    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let field_score = |words: &[String], average: f64, target: &str| -> f64 {
        let count = words.iter().filter(|w| w.as_str() == target).count() as f64;
        if count == 0.0 {
            0.0
        } else {
            (count * (K1 + 1.0)) / (count + K1 * (1.0 - B + B * (words.len() as f64 / average)))
        }
    };

    let n_docs = docs.len() as f64;
    let mut scored: Vec<(f64, &K2pToolDef)> = docs
        .iter()
        .filter_map(|doc| {
            let mut score = 0.0;
            for (word, weight) in &weights {
                let found = *df.get(word).unwrap_or(&1) as f64;
                let idf = (1.0 + (n_docs - found + 0.5) / (found + 0.5)).ln();
                score += weight
                    * idf
                    * (2.0 * field_score(&doc.name_words, avg_name, word)
                        + field_score(&doc.desc_words, avg_desc, word)
                        + 0.5 * field_score(&doc.prop_words, avg_prop, word));
            }
            (score > 0.0).then_some((score, &doc.def))
        })
        .collect();

    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.name.cmp(b.1.name))
    });

    let total = scored.len();
    let tools: Vec<Value> = scored
        .into_iter()
        .take(limit)
        .map(|(_, t)| {
            json!({
                "name": t.name,
                "description": t.description,
                "resource": t.resource,
                "tier": t.tier,
                "execute": t.execute_via,
                "inputSchema": t.input_schema,
                "annotations": t.annotations,
            })
        })
        .collect();

    json!({
        "total": total,
        "tools": tools,
        "unmatched": unmatched,
    })
}

pub async fn execute_tiered(
    store: &K2pStore,
    expected_tier: ToolTier,
    args: &Value,
) -> Result<Value, String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Tool `name` is required.".to_string())?;
    if !is_k2p_tool(name) {
        return Err(format!("Unknown Know2Plan tool '{name}'. Use `discover` first."));
    }
    let actual_tier = classify_tier(name);
    if actual_tier != expected_tier {
        return Err(format!(
            "Tool '{name}' belongs to tier {:?}; invoke it via `{}`.",
            actual_tier,
            actual_tier.execute_tool_name()
        ));
    }
    let inner_args = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
    store.execute_async(name, &inner_args).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_279_functions_exist_are_sorted_and_execute_cleanly() {
        let defs = catalog_definitions();
        assert_eq!(defs.len(), 279);
        let uniq: HashSet<&str> = EXACT_279_NAMES.iter().copied().collect();
        assert_eq!(uniq.len(), 279);
        for w in EXACT_279_NAMES.windows(2) {
            assert!(
                w[0] < w[1],
                "EXACT_279_NAMES must be strictly sorted for binary_search: {} >= {}",
                w[0],
                w[1]
            );
        }

        // Verify BM25 discovery + alias expansion
        let sprint_hit = discover_tools("sprint velocity", 5);
        let hit_names: Vec<&str> = sprint_hit["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(
            hit_names.contains(&"get_cycle_velocity"),
            "BM25 alias 'sprint velocity' should rank get_cycle_velocity: {hit_names:?}"
        );

        let dir = tempfile::tempdir().unwrap();
        let store = K2pStore::open(&dir.path().join("k2p_test.sqlite3")).unwrap();

        // Seed baseline entities so every get_*/update_*/list_* tool operates on real rows
        let proj = store
            .execute_sync("create_project", &json!({ "name": "Alpha", "key": "ALP" }))
            .unwrap();
        let pid = proj["id"].as_str().unwrap().to_string();
        let iss = store
            .execute_sync(
                "create_issue",
                &json!({ "project_id": pid, "title": "Seed Issue", "estimate": 5 }),
            )
            .unwrap();
        let iid = iss["id"].as_str().unwrap().to_string();
        let doc = store
            .execute_sync(
                "create_document",
                &json!({ "project_id": pid, "title": "Spec Doc", "content": "Hello" }),
            )
            .unwrap();
        let did = doc["id"].as_str().unwrap().to_string();

        // Call ALL 279 functions in two passes (non-delete first so state is rich, then destructive)
        let mut called = HashSet::new();
        for &tool_name in EXACT_279_NAMES
            .iter()
            .filter(|n| classify_tier(n) != ToolTier::Destructive)
            .chain(
                EXACT_279_NAMES
                    .iter()
                    .filter(|n| classify_tier(n) == ToolTier::Destructive),
            )
        {
            let payload = json!({
                "project_id": pid,
                "issue_id": iid,
                "issue_ids": [iid],
                "document_id": did,
                "number": 1,
                "title": format!("Test {tool_name}"),
                "name": format!("Name {tool_name}"),
                "body": "Test body",
                "content": "Test content",
                "prompt": "Test prompt",
                "query": "Seed",
                "email": "tester@untouched.dev",
                "items": ["Step A", "Step B"],
                "ids": ["col_backlog", "col_todo"],
                "labels": ["verified"],
            });
            let res = store.execute_sync(tool_name, &payload);
            assert!(
                res.is_ok(),
                "Know2Plan tool `{tool_name}` failed: {:?}",
                res.err()
            );
            // Re-seed issue if a destructive delete removed it mid-loop
            if tool_name == "delete_issue" || tool_name == "bulk_delete_issues" {
                let _ = store.execute_sync(
                    "create_issue",
                    &json!({ "project_id": pid, "title": "Reseeded Issue" }),
                );
            }
            called.insert(tool_name);
        }
        assert_eq!(called.len(), 279, "Every single one of the 279 functions must be tested");
    }
}
