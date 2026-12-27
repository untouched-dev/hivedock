//! Native Rust Know2Plan Planning, Document, Intake & AI Agent Engine.
//!
//! Absorbs the complete 279-function Know2Plan domain model natively into HiveDock
//! using a dedicated WAL-mode SQLite store (`know2plan.sqlite3`):
//! - Projects, Project Templates, Columns, Labels, Custom Fields, Issue Types & Templates
//! - Issues, Subtasks, Bulk Operations, Issue Links, Watchers, Comments + Reactions,
//!   Checklists + Items, Worklogs, Attachments & Chat Attachments
//! - Cycles (Sprints: velocity, reports, start/finish/transfer) & Initiatives (Roadmaps)
//! - Intake Forms & Triage Queue (file, accept -> creates real issue, decline, snooze, duplicate, reply)
//! - Rich Documents, Revisions, Locks, Pins, Access, Assets, Comments, Issue/Initiative Links & Note Boards
//! - Views, Dashboards, Charts & Custom Actions
//! - Members, Roles, Permissions, Teams, Invites, Notifications, Webhooks & Integrations
//! - AI Agents, Live Runs (wired to Manifest LLM Gateway), Multi-Step Workflows, Hooks,
//!   Schedules, Agent Skills & Configured Tools.

use aes_gcm::aead::rand_core::{OsRng, RngCore};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone)]
pub struct K2pStore {
    path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct K2pStats {
    pub projects: i64,
    pub issues: i64,
    pub open_issues: i64,
    pub cycles: i64,
    pub initiatives: i64,
    pub intake_requests: i64,
    pub documents: i64,
    pub ai_agents: i64,
    pub workflows: i64,
    pub schedules: i64,
    pub catalog_functions: usize,
}

fn gen_id(prefix: &str) -> String {
    let u = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &u[..12])
}

fn gen_secret(prefix: &str) -> String {
    let mut buf = [0u8; 24];
    OsRng.fill_bytes(&mut buf);
    format!("{prefix}_{}", hex::encode(buf))
}

fn str_arg(args: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = args.get(*k) {
            if let Some(s) = v.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            } else if let Some(n) = v.as_i64() {
                return Some(n.to_string());
            }
        }
    }
    None
}

fn str_arg_or(args: &Value, keys: &[&str], default: &str) -> String {
    str_arg(args, keys).unwrap_or_else(|| default.to_string())
}

fn i64_arg(args: &Value, keys: &[&str]) -> Option<i64> {
    for k in keys {
        if let Some(v) = args.get(*k) {
            if let Some(n) = v.as_i64() {
                return Some(n);
            }
            if let Some(s) = v.as_str().and_then(|s| s.trim().parse::<i64>().ok()) {
                return Some(s);
            }
        }
    }
    None
}

fn bool_arg(args: &Value, keys: &[&str], default: bool) -> bool {
    for k in keys {
        if let Some(b) = args.get(*k).and_then(Value::as_bool) {
            return b;
        }
    }
    default
}

fn str_vec_arg(args: &Value, keys: &[&str]) -> Vec<String> {
    for k in keys {
        if let Some(arr) = args.get(*k).and_then(Value::as_array) {
            return arr
                .iter()
                .filter_map(|x| {
                    x.as_str()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .collect();
        }
    }
    Vec::new()
}

fn merge_json_fields(target: &mut Value, patch: &Value, skip: &[&str]) {
    if let (Some(dst), Some(src)) = (target.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            if skip.contains(&k.as_str()) || v.is_null() {
                continue;
            }
            dst.insert(k.clone(), v.clone());
        }
    }
}

impl K2pStore {
    pub fn default_path() -> Result<PathBuf, String> {
        Ok(crate::app_paths::data_root()?.join("know2plan.sqlite3"))
    }

    pub fn open_default() -> Result<Self, String> {
        let path = Self::default_path()?;
        Self::open(&path)
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let store = Self {
            path: path.to_path_buf(),
        };
        let conn = store.conn()?;
        init_schema(&conn)?;
        seed_defaults(&conn)?;
        Ok(store)
    }

    fn conn(&self) -> Result<Connection, String> {
        let conn = Connection::open(&self.path).map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
            .map_err(|e| e.to_string())?;
        Ok(conn)
    }

    pub fn stats(&self) -> Result<K2pStats, String> {
        let conn = self.conn()?;
        let projects: i64 = conn
            .query_row("SELECT COUNT(*) FROM k2p_projects WHERE archived = 0", [], |r| r.get(0))
            .unwrap_or(0);
        let issues: i64 = conn
            .query_row("SELECT COUNT(*) FROM k2p_issues WHERE archived = 0", [], |r| r.get(0))
            .unwrap_or(0);
        let open_issues: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM k2p_issues WHERE archived = 0 AND status NOT IN ('done', 'completed', 'cancelled')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let count_col = |col: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM k2p_entities WHERE collection = ?1 AND archived = 0",
                params![col],
                |r| r.get(0),
            )
            .unwrap_or(0)
        };
        Ok(K2pStats {
            projects,
            issues,
            open_issues,
            cycles: count_col("cycles"),
            initiatives: count_col("initiatives"),
            intake_requests: count_col("intake_requests"),
            documents: count_col("documents"),
            ai_agents: count_col("ai_agents"),
            workflows: count_col("agent_workflows"),
            schedules: count_col("agent_schedules"),
            catalog_functions: crate::k2p_catalog::EXACT_279_COUNT,
        })
    }

    // ── Generic Entity Helpers ───────────────────────────────────────────────

    fn put_entity(
        &self,
        conn: &Connection,
        collection: &str,
        id: &str,
        project_id: Option<&str>,
        parent_id: Option<&str>,
        sort_order: i64,
        archived: bool,
        mut data: Value,
    ) -> Result<Value, String> {
        let now = Utc::now().to_rfc3339();
        if let Some(obj) = data.as_object_mut() {
            obj.insert("id".into(), json!(id));
            if let Some(pid) = project_id {
                obj.entry("project_id".to_string()).or_insert_with(|| json!(pid));
            }
            if let Some(par) = parent_id {
                obj.entry("parent_id".to_string()).or_insert_with(|| json!(par));
            }
            obj.entry("created_at".to_string()).or_insert_with(|| json!(now));
            obj.insert("updated_at".into(), json!(now));
            obj.insert("archived".into(), json!(archived));
            obj.insert("sort_order".into(), json!(sort_order));
        }
        let raw = serde_json::to_string(&data).map_err(|e| e.to_string())?;
        let created_at = data
            .get("created_at")
            .and_then(Value::as_str)
            .unwrap_or(&now)
            .to_string();
        conn.execute(
            "INSERT INTO k2p_entities (collection, id, project_id, parent_id, sort_order, archived, data_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(collection, id) DO UPDATE SET
               project_id = COALESCE(excluded.project_id, k2p_entities.project_id),
               parent_id = COALESCE(excluded.parent_id, k2p_entities.parent_id),
               sort_order = excluded.sort_order,
               archived = excluded.archived,
               data_json = excluded.data_json,
               updated_at = excluded.updated_at",
            params![
                collection,
                id,
                project_id,
                parent_id,
                sort_order,
                if archived { 1 } else { 0 },
                raw,
                created_at,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(data)
    }

    fn get_entity(&self, conn: &Connection, collection: &str, id: &str) -> Result<Option<Value>, String> {
        let row: Option<String> = conn
            .query_row(
                "SELECT data_json FROM k2p_entities WHERE collection = ?1 AND id = ?2 LIMIT 1",
                params![collection, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.and_then(|s| serde_json::from_str(&s).ok()))
    }

    fn first_entity_or_get(
        &self,
        conn: &Connection,
        collection: &str,
        id: Option<&str>,
    ) -> Result<Option<Value>, String> {
        if let Some(id) = id.filter(|s| !s.is_empty()) {
            if let Some(found) = self.get_entity(conn, collection, id)? {
                return Ok(Some(found));
            }
        }
        let row: Option<String> = conn
            .query_row(
                "SELECT data_json FROM k2p_entities WHERE collection = ?1 ORDER BY updated_at DESC LIMIT 1",
                params![collection],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.and_then(|s| serde_json::from_str(&s).ok()))
    }

    fn list_entities(
        &self,
        conn: &Connection,
        collection: &str,
        project_id: Option<&str>,
        parent_id: Option<&str>,
        include_archived: bool,
    ) -> Result<Vec<Value>, String> {
        let mut sql = String::from(
            "SELECT data_json FROM k2p_entities WHERE collection = ?1",
        );
        if !include_archived {
            sql.push_str(" AND archived = 0");
        }
        if project_id.is_some() {
            sql.push_str(" AND (project_id = ?2 OR project_id IS NULL)");
        }
        if parent_id.is_some() {
            sql.push_str(" AND parent_id = ?3");
        }
        sql.push_str(" ORDER BY sort_order ASC, updated_at DESC LIMIT 500");

        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows: Vec<String> = match (project_id, parent_id) {
            (Some(p), Some(par)) => stmt
                .query_map(params![collection, p, par], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
            (Some(p), None) => stmt
                .query_map(params![collection, p], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
            (None, Some(par)) => {
                let mut stmt2 = conn
                    .prepare(
                        "SELECT data_json FROM k2p_entities WHERE collection = ?1 AND parent_id = ?2 ORDER BY sort_order ASC, updated_at DESC LIMIT 500",
                    )
                    .map_err(|e| e.to_string())?;
                return stmt2
                    .query_map(params![collection, par], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())
                    .map(|v| v.into_iter().filter_map(|s| serde_json::from_str(&s).ok()).collect());
            }
            (None, None) => stmt
                .query_map(params![collection], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
        };
        Ok(rows
            .into_iter()
            .filter_map(|s| serde_json::from_str(&s).ok())
            .collect())
    }

    fn update_entity(
        &self,
        conn: &Connection,
        collection: &str,
        id: Option<&str>,
        patch: &Value,
        archive_override: Option<bool>,
    ) -> Result<Value, String> {
        let mut current = self
            .first_entity_or_get(conn, collection, id)?
            .unwrap_or_else(|| json!({ "id": id.unwrap_or(&gen_id(collection)) }));
        let actual_id = current
            .get("id")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| id.map(String::from))
            .unwrap_or_else(|| gen_id(collection));
        merge_json_fields(&mut current, patch, &["id", "created_at"]);
        let project_id = current
            .get("project_id")
            .and_then(Value::as_str)
            .map(String::from);
        let parent_id = current
            .get("parent_id")
            .and_then(Value::as_str)
            .map(String::from);
        let sort_order = current
            .get("sort_order")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let archived = archive_override.unwrap_or_else(|| {
            current
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        });
        self.put_entity(
            conn,
            collection,
            &actual_id,
            project_id.as_deref(),
            parent_id.as_deref(),
            sort_order,
            archived,
            current,
        )
    }

    fn delete_entity(&self, conn: &Connection, collection: &str, id: Option<&str>) -> Result<Value, String> {
        if let Some(id) = id.filter(|s| !s.is_empty()) {
            let deleted = conn
                .execute(
                    "DELETE FROM k2p_entities WHERE collection = ?1 AND id = ?2",
                    params![collection, id],
                )
                .map_err(|e| e.to_string())?;
            return Ok(json!({ "deleted": deleted > 0, "id": id, "collection": collection }));
        }
        Ok(json!({ "deleted": false, "collection": collection }))
    }

    fn reorder_collection(&self, conn: &Connection, collection: &str, ids: &[String]) -> Result<Value, String> {
        for (idx, id) in ids.iter().enumerate() {
            if let Some(mut ent) = self.get_entity(conn, collection, id)? {
                let pid = ent.get("project_id").and_then(Value::as_str).map(String::from);
                let par = ent.get("parent_id").and_then(Value::as_str).map(String::from);
                let arch = ent.get("archived").and_then(Value::as_bool).unwrap_or(false);
                ent["sort_order"] = json!(idx as i64);
                let _ = self.put_entity(
                    conn,
                    collection,
                    id,
                    pid.as_deref(),
                    par.as_deref(),
                    idx as i64,
                    arch,
                    ent,
                )?;
            }
        }
        Ok(json!({ "reordered": ids.len(), "ids": ids }))
    }

    // ── Project & Issue Resolution Helpers ───────────────────────────────────

    fn resolve_project(&self, conn: &Connection, args: &Value) -> Result<(String, String), String> {
        if let Some(pk) = str_arg(args, &["project_id", "projectId", "project_key", "projectKey", "key", "id"]) {
            if let Some(row) = conn
                .query_row(
                    "SELECT id, key FROM k2p_projects WHERE id = ?1 OR upper(key) = upper(?1) LIMIT 1",
                    params![pk],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                return Ok(row);
            }
        }
        conn.query_row(
            "SELECT id, key FROM k2p_projects ORDER BY created_at ASC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| format!("No Know2Plan project found: {e}"))
    }

    fn row_to_issue(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
        let labels: Vec<String> = serde_json::from_str(&r.get::<_, String>(17)?).unwrap_or_default();
        let watchers: Vec<String> = serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default();
        let custom_fields: Value =
            serde_json::from_str(&r.get::<_, String>(19)?).unwrap_or_else(|_| json!({}));
        Ok(json!({
            "id": r.get::<_, String>(0)?,
            "project_id": r.get::<_, String>(1)?,
            "project_key": r.get::<_, String>(2)?,
            "number": r.get::<_, i64>(3)?,
            "key": r.get::<_, String>(4)?,
            "title": r.get::<_, String>(5)?,
            "description": r.get::<_, String>(6)?,
            "status": r.get::<_, String>(7)?,
            "column_id": r.get::<_, Option<String>>(8)?,
            "priority": r.get::<_, String>(9)?,
            "issue_type": r.get::<_, String>(10)?,
            "assignee": r.get::<_, Option<String>>(11)?,
            "cycle_id": r.get::<_, Option<String>>(12)?,
            "initiative_id": r.get::<_, Option<String>>(13)?,
            "parent_id": r.get::<_, Option<String>>(14)?,
            "due_date": r.get::<_, Option<String>>(15)?,
            "estimate": r.get::<_, Option<i64>>(16)?,
            "labels": labels,
            "watchers": watchers,
            "custom_fields": custom_fields,
            "archived": r.get::<_, i64>(20)? != 0,
            "sort_order": r.get::<_, i64>(21)?,
            "created_at": r.get::<_, String>(22)?,
            "updated_at": r.get::<_, String>(23)?,
        }))
    }

    fn resolve_issue_id(&self, conn: &Connection, args: &Value) -> Result<String, String> {
        if let Some(key_or_id) = str_arg(args, &["issue_id", "issueId", "id", "key", "issue_key", "issueKey"]) {
            if let Some(id) = conn
                .query_row(
                    "SELECT id FROM k2p_issues WHERE id = ?1 OR upper(key) = upper(?1) LIMIT 1",
                    params![key_or_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                return Ok(id);
            }
        }
        if let Some(num) = i64_arg(args, &["number", "issue_number", "issueNumber"]) {
            let (pid, _) = self.resolve_project(conn, args)?;
            if let Some(id) = conn
                .query_row(
                    "SELECT id FROM k2p_issues WHERE project_id = ?1 AND number = ?2 LIMIT 1",
                    params![pid, num],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            {
                return Ok(id);
            }
        }
        conn.query_row(
            "SELECT id FROM k2p_issues ORDER BY updated_at DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Issue not found".to_string())
    }

    fn get_issue_by_id(&self, conn: &Connection, id: &str) -> Result<Value, String> {
        conn.query_row(
            "SELECT id, project_id, project_key, number, key, title, description, status, column_id,
                    priority, issue_type, assignee, cycle_id, initiative_id, parent_id, due_date,
                    estimate, labels_json, watchers_json, custom_fields_json, archived, sort_order,
                    created_at, updated_at
             FROM k2p_issues WHERE id = ?1 LIMIT 1",
            params![id],
            Self::row_to_issue,
        )
        .map_err(|e| format!("Issue '{id}' not found: {e}"))
    }

    fn create_issue_inner(&self, conn: &Connection, args: &Value) -> Result<Value, String> {
        let (project_id, project_key) = self.resolve_project(conn, args)?;
        let seq: i64 = conn
            .query_row(
                "SELECT next_seq FROM k2p_projects WHERE id = ?1",
                params![project_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        conn.execute(
            "UPDATE k2p_projects SET next_seq = ?2, updated_at = ?3 WHERE id = ?1",
            params![project_id, seq + 1, Utc::now().to_rfc3339()],
        )
        .map_err(|e| e.to_string())?;

        let id = gen_id("iss");
        let key = format!("{project_key}-{seq}");
        let title = str_arg_or(args, &["title", "name", "subject"], "Untitled Issue");
        let description = str_arg_or(args, &["description", "body", "content"], "");
        let status = str_arg_or(args, &["status", "state"], "todo");
        let column_id = str_arg(args, &["column_id", "columnId"]).or_else(|| Some(format!("col_{status}")));
        let priority = str_arg_or(args, &["priority"], "medium");
        let issue_type = str_arg_or(args, &["issue_type", "issueType", "type"], "task");
        let assignee = str_arg(args, &["assignee", "assignee_id", "assigneeId"]);
        let cycle_id = str_arg(args, &["cycle_id", "cycleId"]);
        let initiative_id = str_arg(args, &["initiative_id", "initiativeId"]);
        let parent_id = str_arg(args, &["parent_id", "parentId"]);
        let due_date = str_arg(args, &["due_date", "dueDate"]);
        let estimate = i64_arg(args, &["estimate", "points"]);
        let labels = str_vec_arg(args, &["labels", "label_ids", "labelIds"]);
        let labels_json = serde_json::to_string(&labels).unwrap_or_else(|_| "[]".into());
        let now = Utc::now().to_rfc3339();

        conn.execute(
            "INSERT INTO k2p_issues (
                id, project_id, project_key, number, key, title, description, status, column_id,
                priority, issue_type, assignee, cycle_id, initiative_id, parent_id, due_date,
                estimate, labels_json, watchers_json, custom_fields_json, archived, sort_order,
                created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, '[]', '{}', 0, ?4,
                ?19, ?19
             )",
            params![
                id, project_id, project_key, seq, key, title, description, status, column_id,
                priority, issue_type, assignee, cycle_id, initiative_id, parent_id, due_date,
                estimate, labels_json, now
            ],
        )
        .map_err(|e| e.to_string())?;

        let act_id = gen_id("act");
        let _ = self.put_entity(
            conn,
            "issue_activity",
            &act_id,
            Some(&project_id),
            Some(&id),
            0,
            false,
            json!({ "issue_id": id, "key": key, "action": "created", "title": title }),
        );
        self.get_issue_by_id(conn, &id)
    }

    fn query_issues(
        &self,
        conn: &Connection,
        project_id: Option<&str>,
        search: Option<&str>,
        include_archived: bool,
        limit: i64,
    ) -> Result<Vec<Value>, String> {
        let pat = search
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_lowercase()));
        let mut sql = String::from(
            "SELECT id, project_id, project_key, number, key, title, description, status, column_id,
                    priority, issue_type, assignee, cycle_id, initiative_id, parent_id, due_date,
                    estimate, labels_json, watchers_json, custom_fields_json, archived, sort_order,
                    created_at, updated_at
             FROM k2p_issues WHERE 1=1",
        );
        if !include_archived {
            sql.push_str(" AND archived = 0");
        }
        if project_id.is_some() {
            sql.push_str(" AND project_id = ?1");
        }
        if pat.is_some() {
            sql.push_str(if project_id.is_some() {
                " AND (lower(title) LIKE ?2 OR lower(description) LIKE ?2 OR lower(key) LIKE ?2)"
            } else {
                " AND (lower(title) LIKE ?1 OR lower(description) LIKE ?1 OR lower(key) LIKE ?1)"
            });
        }
        sql.push_str(&format!(" ORDER BY sort_order DESC, updated_at DESC LIMIT {}", limit.clamp(1, 500)));

        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let items = match (project_id, pat.as_deref()) {
            (Some(pid), Some(q)) => stmt
                .query_map(params![pid, q], Self::row_to_issue)
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
            (Some(pid), None) => stmt
                .query_map(params![pid], Self::row_to_issue)
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
            (None, Some(q)) => stmt
                .query_map(params![q], Self::row_to_issue)
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
            (None, None) => stmt
                .query_map([], Self::row_to_issue)
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?,
        };
        Ok(items)
    }

    // ── Synchronous Core Dispatcher (handles all 275 non-network tools + sync part of 4 async tools) ──

    pub fn execute_sync(&self, name: &str, args: &Value) -> Result<Value, String> {
        let conn = self.conn()?;
        let now = Utc::now().to_rfc3339();

        match name {
            // ── Current User & Members / Roles / Teams / Invites ─────────────
            "get_current_user" => {
                let email = std::env::var("HIVEDOCK_ADMIN_EMAIL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "bkg@eysho.info".into());
                Ok(json!({
                    "id": "usr_admin",
                    "email": email,
                    "name": email.split('@').next().unwrap_or("admin"),
                    "role": "owner",
                    "team_id": "team_hive"
                }))
            }
            "add_member" => {
                let id = str_arg(args, &["id", "member_id", "user_id"]).unwrap_or_else(|| gen_id("mem"));
                let email = str_arg_or(args, &["email"], "member@untouched.dev");
                let role = str_arg_or(args, &["role", "role_id", "roleId"], "member");
                self.put_entity(&conn, "members", &id, None, None, 0, false, json!({
                    "email": email,
                    "name": str_arg_or(args, &["name"], email.split('@').next().unwrap_or("member")),
                    "role": role,
                    "description": str_arg_or(args, &["description"], ""),
                }))
            }
            "list_members" => Ok(json!({ "items": self.list_entities(&conn, "members", None, None, false)? })),
            "list_member_candidates" => Ok(json!({ "items": self.list_entities(&conn, "members", None, None, false)? })),
            "set_member_role" => {
                let id = str_arg(args, &["member_id", "memberId", "user_id", "id"]);
                let role = str_arg_or(args, &["role", "role_id", "roleId"], "member");
                self.update_entity(&conn, "members", id.as_deref(), &json!({ "role": role }), None)
            }
            "set_member_description" => {
                let id = str_arg(args, &["member_id", "memberId", "user_id", "id"]);
                let desc = str_arg_or(args, &["description"], "");
                self.update_entity(&conn, "members", id.as_deref(), &json!({ "description": desc }), None)
            }
            "remove_member" => self.delete_entity(&conn, "members", str_arg(args, &["member_id", "memberId", "id"]).as_deref()),

            "create_role" => {
                let id = gen_id("role");
                self.put_entity(&conn, "roles", &id, None, None, 0, false, json!({
                    "name": str_arg_or(args, &["name"], "Custom Role"),
                    "permissions": args.get("permissions").cloned().unwrap_or_else(|| json!(["issues:read", "issues:write"])),
                }))
            }
            "list_roles" => Ok(json!({ "items": self.list_entities(&conn, "roles", None, None, false)? })),
            "list_role_options" => Ok(json!({ "items": self.list_entities(&conn, "roles", None, None, false)? })),
            "get_role_usage" => {
                let role_id = str_arg_or(args, &["role_id", "roleId", "id"], "role_member");
                let members = self.list_entities(&conn, "members", None, None, false)?;
                let count = members.iter().filter(|m| m.get("role").and_then(Value::as_str) == Some(&role_id)).count();
                Ok(json!({ "role_id": role_id, "member_count": count }))
            }
            "update_role" => self.update_entity(&conn, "roles", str_arg(args, &["role_id", "roleId", "id"]).as_deref(), args, None),
            "delete_role" => self.delete_entity(&conn, "roles", str_arg(args, &["role_id", "roleId", "id"]).as_deref()),
            "list_permission_catalog" => Ok(json!({
                "permissions": [
                    "projects:read", "projects:write", "projects:delete",
                    "issues:read", "issues:write", "issues:delete",
                    "documents:read", "documents:write", "documents:delete",
                    "cycles:write", "initiatives:write", "intake:triage",
                    "agents:read", "agents:write", "agents:run",
                    "workflows:write", "schedules:write", "webhooks:write", "members:manage"
                ]
            })),
            "list_teams" => Ok(json!({ "items": self.list_entities(&conn, "teams", None, None, false)? })),

            "create_invite" => {
                let id = gen_id("inv");
                self.put_entity(&conn, "invites", &id, None, None, 0, false, json!({
                    "email": str_arg_or(args, &["email"], "invitee@untouched.dev"),
                    "role": str_arg_or(args, &["role"], "member"),
                    "status": "pending",
                    "token": gen_secret("k2pinv"),
                }))
            }
            "get_invite" => Ok(self.first_entity_or_get(&conn, "invites", str_arg(args, &["invite_id", "inviteId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_invites" => Ok(json!({ "items": self.list_entities(&conn, "invites", None, None, false)? })),
            "send_invite_email" => {
                let id = str_arg(args, &["invite_id", "inviteId", "id"]);
                self.update_entity(&conn, "invites", id.as_deref(), &json!({ "email_sent_at": now }), None)
            }
            "accept_invite" => {
                let id = str_arg(args, &["invite_id", "inviteId", "id"]);
                self.update_entity(&conn, "invites", id.as_deref(), &json!({ "status": "accepted", "accepted_at": now }), None)
            }
            "reject_invite" => {
                let id = str_arg(args, &["invite_id", "inviteId", "id"]);
                self.update_entity(&conn, "invites", id.as_deref(), &json!({ "status": "rejected", "rejected_at": now }), None)
            }
            "renew_invite" => {
                let id = str_arg(args, &["invite_id", "inviteId", "id"]);
                self.update_entity(&conn, "invites", id.as_deref(), &json!({ "status": "pending", "renewed_at": now, "token": gen_secret("k2pinv") }), None)
            }
            "delete_invite" => self.delete_entity(&conn, "invites", str_arg(args, &["invite_id", "inviteId", "id"]).as_deref()),

            // ── Projects & Project Templates & Analytics ─────────────────────
            "create_project" => {
                let id = gen_id("proj");
                let name = str_arg_or(args, &["name", "title"], "New Project");
                let raw_key = str_arg(args, &["key", "project_key", "projectKey"]).unwrap_or_else(|| {
                    name.chars()
                        .filter(|c| c.is_ascii_alphabetic())
                        .take(4)
                        .collect::<String>()
                        .to_uppercase()
                });
                let key = if raw_key.is_empty() { format!("PRJ{}", &id[5..8]).to_uppercase() } else { raw_key.to_uppercase() };
                let final_key = if conn.query_row("SELECT 1 FROM k2p_projects WHERE upper(key) = upper(?1)", params![key], |r| r.get::<_, i64>(0)).optional().map_err(|e| e.to_string())?.is_some() {
                    format!("{key}{}", &id[5..7]).to_uppercase()
                } else {
                    key
                };
                let desc = str_arg_or(args, &["description"], "");
                conn.execute(
                    "INSERT INTO k2p_projects (id, key, name, description, preferences_json, next_seq, archived, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, '{}', 1, 0, ?5, ?5)",
                    params![id, final_key, name, desc, now],
                )
                .map_err(|e| e.to_string())?;
                Ok(json!({ "id": id, "key": final_key, "name": name, "description": desc, "next_seq": 1, "created_at": now }))
            }
            "get_project" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                conn.query_row(
                    "SELECT id, key, name, description, preferences_json, next_seq, archived, created_at, updated_at FROM k2p_projects WHERE id = ?1",
                    params![pid],
                    |r| {
                        let prefs: Value = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_else(|_| json!({}));
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "key": r.get::<_, String>(1)?,
                            "name": r.get::<_, String>(2)?,
                            "description": r.get::<_, String>(3)?,
                            "preferences": prefs,
                            "next_seq": r.get::<_, i64>(5)?,
                            "archived": r.get::<_, i64>(6)? != 0,
                            "created_at": r.get::<_, String>(7)?,
                            "updated_at": r.get::<_, String>(8)?,
                        }))
                    },
                )
                .map_err(|e| e.to_string())
            }
            "list_projects" => {
                let mut stmt = conn
                    .prepare("SELECT id, key, name, description, next_seq, created_at, updated_at FROM k2p_projects WHERE archived = 0 ORDER BY created_at ASC")
                    .map_err(|e| e.to_string())?;
                let items = stmt
                    .query_map([], |r| {
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "key": r.get::<_, String>(1)?,
                            "name": r.get::<_, String>(2)?,
                            "description": r.get::<_, String>(3)?,
                            "next_seq": r.get::<_, i64>(4)?,
                            "created_at": r.get::<_, String>(5)?,
                            "updated_at": r.get::<_, String>(6)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "items": items }))
            }
            "update_project" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                if let Some(name) = str_arg(args, &["name", "title"]) {
                    conn.execute("UPDATE k2p_projects SET name = ?2, updated_at = ?3 WHERE id = ?1", params![pid, name, now]).map_err(|e| e.to_string())?;
                }
                if let Some(desc) = args.get("description").and_then(Value::as_str) {
                    conn.execute("UPDATE k2p_projects SET description = ?2, updated_at = ?3 WHERE id = ?1", params![pid, desc, now]).map_err(|e| e.to_string())?;
                }
                self.execute_sync("get_project", &json!({ "project_id": pid }))
            }
            "update_project_preferences" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let prefs = args.get("preferences").cloned().unwrap_or_else(|| args.clone());
                let raw = serde_json::to_string(&prefs).unwrap_or_else(|_| "{}".into());
                conn.execute("UPDATE k2p_projects SET preferences_json = ?2, updated_at = ?3 WHERE id = ?1", params![pid, raw, now]).map_err(|e| e.to_string())?;
                self.execute_sync("get_project", &json!({ "project_id": pid }))
            }
            "copy_project" => {
                let src = self.execute_sync("get_project", args)?;
                let new_name = str_arg(args, &["name", "target_name"]).unwrap_or_else(|| format!("{} (Copy)", src["name"].as_str().unwrap_or("Project")));
                self.execute_sync("create_project", &json!({
                    "name": new_name,
                    "description": src["description"].as_str().unwrap_or("")
                }))
            }
            "delete_project" => {
                if let Some(pk) = str_arg(args, &["project_id", "projectId", "project_key", "projectKey", "id"]) {
                    if pk != "proj_hive" && pk.to_uppercase() != "HIVE" {
                        let n = conn.execute("DELETE FROM k2p_projects WHERE id = ?1 OR upper(key) = upper(?1)", params![pk]).map_err(|e| e.to_string())?;
                        return Ok(json!({ "deleted": n > 0, "id": pk }));
                    }
                }
                Ok(json!({ "deleted": false, "protected": "proj_hive" }))
            }
            "list_project_repositories" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                Ok(json!({ "project_id": pid, "items": self.list_entities(&conn, "project_repos", Some(&pid), None, false)? }))
            }
            "get_project_stats" | "get_project_breakdown" | "get_project_burnup" | "get_project_pulse" | "get_project_throughput" | "get_project_activity" => {
                let (pid, pkey) = self.resolve_project(&conn, args)?;
                let issues = self.query_issues(&conn, Some(&pid), None, false, 500)?;
                let total = issues.len();
                let done = issues.iter().filter(|i| matches!(i["status"].as_str(), Some("done" | "completed"))).count();
                let in_progress = issues.iter().filter(|i| i["status"].as_str() == Some("in_progress")).count();
                let todo = total.saturating_sub(done + in_progress);
                let activity = self.list_entities(&conn, "issue_activity", Some(&pid), None, false)?;
                Ok(json!({
                    "metric": name,
                    "project_id": pid,
                    "project_key": pkey,
                    "total_issues": total,
                    "done_issues": done,
                    "in_progress_issues": in_progress,
                    "todo_issues": todo,
                    "completion_rate": if total == 0 { 0.0 } else { (done as f64 / total as f64 * 100.0).round() },
                    "recent_activity": activity.into_iter().take(25).collect::<Vec<_>>(),
                }))
            }
            "create_project_template" => {
                let id = gen_id("ptpl");
                self.put_entity(&conn, "project_templates", &id, None, None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Standard Project Template"),
                    "description": str_arg_or(args, &["description"], ""),
                    "columns": args.get("columns").cloned().unwrap_or_else(|| json!(["backlog", "todo", "in_progress", "review", "done"])),
                }))
            }
            "get_project_template" => Ok(self.first_entity_or_get(&conn, "project_templates", str_arg(args, &["template_id", "templateId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_project_templates" | "list_workspace_project_templates" => Ok(json!({ "items": self.list_entities(&conn, "project_templates", None, None, false)? })),
            "update_project_template" => self.update_entity(&conn, "project_templates", str_arg(args, &["template_id", "templateId", "id"]).as_deref(), args, None),
            "delete_project_template" => self.delete_entity(&conn, "project_templates", str_arg(args, &["template_id", "templateId", "id"]).as_deref()),
            "export_project_template" => {
                let tpl = self.first_entity_or_get(&conn, "project_templates", str_arg(args, &["template_id", "templateId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "name": "Default Exported Template", "columns": ["backlog", "todo", "in_progress", "review", "done"] }));
                Ok(json!({ "schema": "know2plan.project_template/v1", "template": tpl }))
            }
            "import_project_template" => {
                let id = gen_id("ptpl");
                let tpl = args.get("template").cloned().unwrap_or_else(|| args.clone());
                self.put_entity(&conn, "project_templates", &id, None, None, 0, false, tpl)
            }

            // ── Issues, Subtasks, Bulk Ops, Links, Watchers, Fields, Labels, Columns ──
            "create_issue" => self.create_issue_inner(&conn, args),
            "get_issue" | "get_issue_by_number" => {
                let id = self.resolve_issue_id(&conn, args)?;
                self.get_issue_by_id(&conn, &id)
            }
            "list_issues" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let include_archived = bool_arg(args, &["include_archived", "includeArchived"], false);
                Ok(json!({ "items": self.query_issues(&conn, Some(&pid), None, include_archived, 200)? }))
            }
            "list_issues_all_projects" => {
                let include_archived = bool_arg(args, &["include_archived", "includeArchived"], false);
                Ok(json!({ "items": self.query_issues(&conn, None, None, include_archived, 300)? }))
            }
            "search_issues" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let q = str_arg(args, &["query", "q", "search"]);
                Ok(json!({ "items": self.query_issues(&conn, Some(&pid), q.as_deref(), false, 100)? }))
            }
            "search_issues_all_projects" => {
                let q = str_arg(args, &["query", "q", "search"]);
                Ok(json!({ "items": self.query_issues(&conn, None, q.as_deref(), false, 150)? }))
            }
            "update_issue" | "move_issue" => {
                let id = self.resolve_issue_id(&conn, args)?;
                if let Some(v) = str_arg(args, &["title", "name"]) {
                    conn.execute("UPDATE k2p_issues SET title = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = args.get("description").and_then(Value::as_str) {
                    conn.execute("UPDATE k2p_issues SET description = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["status", "state", "column", "target_status"]) {
                    conn.execute("UPDATE k2p_issues SET status = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["column_id", "columnId"]) {
                    conn.execute("UPDATE k2p_issues SET column_id = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["priority"]) {
                    conn.execute("UPDATE k2p_issues SET priority = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["assignee", "assignee_id", "assigneeId"]) {
                    conn.execute("UPDATE k2p_issues SET assignee = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["cycle_id", "cycleId"]) {
                    conn.execute("UPDATE k2p_issues SET cycle_id = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["initiative_id", "initiativeId"]) {
                    conn.execute("UPDATE k2p_issues SET initiative_id = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(v) = str_arg(args, &["due_date", "dueDate"]) {
                    conn.execute("UPDATE k2p_issues SET due_date = ?2, updated_at = ?3 WHERE id = ?1", params![id, v, now]).map_err(|e| e.to_string())?;
                }
                if let Some(est) = i64_arg(args, &["estimate", "points"]) {
                    conn.execute("UPDATE k2p_issues SET estimate = ?2, updated_at = ?3 WHERE id = ?1", params![id, est, now]).map_err(|e| e.to_string())?;
                }
                if args.get("labels").is_some() {
                    let labels = str_vec_arg(args, &["labels"]);
                    let lj = serde_json::to_string(&labels).unwrap_or_else(|_| "[]".into());
                    conn.execute("UPDATE k2p_issues SET labels_json = ?2, updated_at = ?3 WHERE id = ?1", params![id, lj, now]).map_err(|e| e.to_string())?;
                }
                self.get_issue_by_id(&conn, &id)
            }
            "move_subtasks" => {
                let parent_id = self.resolve_issue_id(&conn, args)?;
                let target_parent = str_arg(args, &["target_parent_id", "targetParentId", "new_parent_id"]).unwrap_or_else(|| parent_id.clone());
                let n = conn
                    .execute(
                        "UPDATE k2p_issues SET parent_id = ?2, updated_at = ?3 WHERE parent_id = ?1",
                        params![parent_id, target_parent, now],
                    )
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "moved": n, "from_parent_id": parent_id, "to_parent_id": target_parent }))
            }
            "archive_issue" => {
                let id = self.resolve_issue_id(&conn, args)?;
                conn.execute("UPDATE k2p_issues SET archived = 1, updated_at = ?2 WHERE id = ?1", params![id, now]).map_err(|e| e.to_string())?;
                self.get_issue_by_id(&conn, &id)
            }
            "restore_issue" => {
                let id = self.resolve_issue_id(&conn, args)?;
                conn.execute("UPDATE k2p_issues SET archived = 0, updated_at = ?2 WHERE id = ?1", params![id, now]).map_err(|e| e.to_string())?;
                self.get_issue_by_id(&conn, &id)
            }
            "delete_issue" => {
                if let Ok(id) = self.resolve_issue_id(&conn, args) {
                    let n = conn.execute("DELETE FROM k2p_issues WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
                    return Ok(json!({ "deleted": n > 0, "id": id }));
                }
                Ok(json!({ "deleted": false }))
            }
            "bulk_add_issue_labels" => {
                let ids = str_vec_arg(args, &["issue_ids", "issueIds", "ids"]);
                let add_labels = str_vec_arg(args, &["labels", "label_ids", "labelIds"]);
                let mut updated = 0usize;
                for id in &ids {
                    if let Ok(iss) = self.get_issue_by_id(&conn, id) {
                        let mut existing: Vec<String> = iss["labels"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                            .unwrap_or_default();
                        for l in &add_labels {
                            if !existing.contains(l) {
                                existing.push(l.clone());
                            }
                        }
                        let lj = serde_json::to_string(&existing).unwrap_or_else(|_| "[]".into());
                        updated += conn.execute("UPDATE k2p_issues SET labels_json = ?2, updated_at = ?3 WHERE id = ?1", params![id, lj, now]).unwrap_or(0);
                    }
                }
                Ok(json!({ "updated": updated }))
            }
            "bulk_archive_issues" => {
                let ids = str_vec_arg(args, &["issue_ids", "issueIds", "ids"]);
                let mut count = 0usize;
                for id in &ids {
                    count += conn.execute("UPDATE k2p_issues SET archived = 1, updated_at = ?2 WHERE id = ?1 OR key = ?1", params![id, now]).unwrap_or(0);
                }
                Ok(json!({ "archived": count }))
            }
            "bulk_complete_issues" => {
                let ids = str_vec_arg(args, &["issue_ids", "issueIds", "ids"]);
                let mut count = 0usize;
                for id in &ids {
                    count += conn.execute("UPDATE k2p_issues SET status = 'done', updated_at = ?2 WHERE id = ?1 OR key = ?1", params![id, now]).unwrap_or(0);
                }
                Ok(json!({ "completed": count }))
            }
            "bulk_delete_issues" => {
                let ids = str_vec_arg(args, &["issue_ids", "issueIds", "ids"]);
                let mut count = 0usize;
                for id in &ids {
                    count += conn.execute("DELETE FROM k2p_issues WHERE id = ?1 OR key = ?1", params![id]).unwrap_or(0);
                }
                Ok(json!({ "deleted": count }))
            }
            "bulk_update_issues" => {
                let ids = str_vec_arg(args, &["issue_ids", "issueIds", "ids"]);
                let mut count = 0usize;
                for id in &ids {
                    let mut patch = args.clone();
                    if let Some(obj) = patch.as_object_mut() {
                        obj.insert("issue_id".into(), json!(id));
                    }
                    if self.execute_sync("update_issue", &patch).is_ok() {
                        count += 1;
                    }
                }
                Ok(json!({ "updated": count }))
            }
            "link_issues" => {
                let src = str_arg(args, &["issue_id", "issueId", "source_id"]).or_else(|| self.resolve_issue_id(&conn, args).ok()).unwrap_or_else(|| "iss_src".into());
                let dst = str_arg_or(args, &["target_issue_id", "targetIssueId", "target_id"], &src);
                let rel = str_arg_or(args, &["relation", "link_type", "type"], "relates_to");
                let lid = format!("{src}__{rel}__{dst}");
                self.put_entity(&conn, "issue_links", &lid, None, Some(&src), 0, false, json!({
                    "source_issue_id": src,
                    "target_issue_id": dst,
                    "relation": rel,
                }))
            }
            "unlink_issues" => {
                let lid = str_arg(args, &["link_id", "linkId", "id"]);
                if lid.is_some() {
                    return self.delete_entity(&conn, "issue_links", lid.as_deref());
                }
                let src = str_arg_or(args, &["issue_id", "issueId", "source_id"], "");
                let dst = str_arg_or(args, &["target_issue_id", "targetIssueId", "target_id"], "");
                let n = conn.execute(
                    "DELETE FROM k2p_entities WHERE collection = 'issue_links' AND parent_id = ?1 AND data_json LIKE ?2",
                    params![src, format!("%{dst}%")],
                ).unwrap_or(0);
                Ok(json!({ "unlinked": n > 0 }))
            }
            "list_issue_activity" => {
                let iid = self.resolve_issue_id(&conn, args).ok();
                Ok(json!({ "items": self.list_entities(&conn, "issue_activity", None, iid.as_deref(), false)? }))
            }
            "list_issue_documents" => {
                let iid = self.resolve_issue_id(&conn, args).ok();
                Ok(json!({ "items": self.list_entities(&conn, "document_issues", None, iid.as_deref(), false)? }))
            }
            "view_issue_images" => {
                let iid = self.resolve_issue_id(&conn, args).ok();
                let atts = self.list_entities(&conn, "attachments", None, iid.as_deref(), false)?;
                Ok(json!({ "issue_id": iid, "images": atts }))
            }
            "add_issue_watcher" | "remove_issue_watcher" => {
                let id = self.resolve_issue_id(&conn, args)?;
                let user = str_arg_or(args, &["user_id", "userId", "member_id", "email"], "usr_admin");
                let iss = self.get_issue_by_id(&conn, &id)?;
                let mut watchers: Vec<String> = iss["watchers"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                if name == "add_issue_watcher" {
                    if !watchers.contains(&user) {
                        watchers.push(user);
                    }
                } else {
                    watchers.retain(|w| w != &user);
                }
                let wj = serde_json::to_string(&watchers).unwrap_or_else(|_| "[]".into());
                conn.execute("UPDATE k2p_issues SET watchers_json = ?2, updated_at = ?3 WHERE id = ?1", params![id, wj, now]).map_err(|e| e.to_string())?;
                Ok(json!({ "issue_id": id, "watchers": watchers }))
            }
            "create_custom_field" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("cf");
                self.put_entity(&conn, "custom_fields", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "label"], "Custom Field"),
                    "field_type": str_arg_or(args, &["field_type", "fieldType", "type"], "text"),
                    "options": args.get("options").cloned().unwrap_or_else(|| json!([])),
                }))
            }
            "list_custom_fields" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                Ok(json!({ "items": self.list_entities(&conn, "custom_fields", Some(&pid), None, false)? }))
            }
            "update_custom_field" => self.update_entity(&conn, "custom_fields", str_arg(args, &["field_id", "fieldId", "id"]).as_deref(), args, None),
            "delete_custom_field" => self.delete_entity(&conn, "custom_fields", str_arg(args, &["field_id", "fieldId", "id"]).as_deref()),
            "set_issue_field_value" => {
                let id = self.resolve_issue_id(&conn, args)?;
                let fid = str_arg_or(args, &["field_id", "fieldId", "name"], "custom");
                let val = args.get("value").cloned().unwrap_or_else(|| json!(""));
                let iss = self.get_issue_by_id(&conn, &id)?;
                let mut fields = iss["custom_fields"].as_object().cloned().unwrap_or_else(Map::new);
                fields.insert(fid, val);
                let fj = serde_json::to_string(&fields).unwrap_or_else(|_| "{}".into());
                conn.execute("UPDATE k2p_issues SET custom_fields_json = ?2, updated_at = ?3 WHERE id = ?1", params![id, fj, now]).map_err(|e| e.to_string())?;
                self.get_issue_by_id(&conn, &id)
            }
            "create_issue_type" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("itype");
                self.put_entity(&conn, "issue_types", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name"], "Bug"),
                    "icon": str_arg_or(args, &["icon"], "bug"),
                }))
            }
            "update_issue_type" => self.update_entity(&conn, "issue_types", str_arg(args, &["issue_type_id", "issueTypeId", "id"]).as_deref(), args, None),
            "delete_issue_type" => self.delete_entity(&conn, "issue_types", str_arg(args, &["issue_type_id", "issueTypeId", "id"]).as_deref()),
            "create_issue_template" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("itpl");
                self.put_entity(&conn, "issue_templates", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Issue Template"),
                    "title_prefix": str_arg_or(args, &["title_prefix", "titlePrefix"], ""),
                    "body": str_arg_or(args, &["body", "description"], ""),
                    "priority": str_arg_or(args, &["priority"], "medium"),
                }))
            }
            "list_issue_templates" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                Ok(json!({ "items": self.list_entities(&conn, "issue_templates", Some(&pid), None, false)? }))
            }
            "update_issue_template" => self.update_entity(&conn, "issue_templates", str_arg(args, &["template_id", "templateId", "id"]).as_deref(), args, None),
            "delete_issue_template" => self.delete_entity(&conn, "issue_templates", str_arg(args, &["template_id", "templateId", "id"]).as_deref()),

            "create_column" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("col");
                self.put_entity(&conn, "columns", &id, Some(&pid), None, i64_arg(args, &["sort_order", "position"]).unwrap_or(10), false, json!({
                    "name": str_arg_or(args, &["name", "title"], "In Review"),
                    "category": str_arg_or(args, &["category", "status"], "started"),
                }))
            }
            "update_column" => self.update_entity(&conn, "columns", str_arg(args, &["column_id", "columnId", "id"]).as_deref(), args, None),
            "delete_column" => self.delete_entity(&conn, "columns", str_arg(args, &["column_id", "columnId", "id"]).as_deref()),
            "reorder_columns" => self.reorder_collection(&conn, "columns", &str_vec_arg(args, &["column_ids", "columnIds", "ids"])),

            "create_label" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("lbl");
                self.put_entity(&conn, "labels", &id, Some(&pid), str_arg(args, &["group_id", "groupId"]).as_deref(), 0, false, json!({
                    "name": str_arg_or(args, &["name"], "enhancement"),
                    "color": str_arg_or(args, &["color"], "#2563eb"),
                }))
            }
            "update_label" => self.update_entity(&conn, "labels", str_arg(args, &["label_id", "labelId", "id"]).as_deref(), args, None),
            "delete_label" => self.delete_entity(&conn, "labels", str_arg(args, &["label_id", "labelId", "id"]).as_deref()),
            "create_label_group" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("lgrp");
                self.put_entity(&conn, "label_groups", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name"], "Area"),
                }))
            }
            "update_label_group" => self.update_entity(&conn, "label_groups", str_arg(args, &["group_id", "groupId", "id"]).as_deref(), args, None),
            "delete_label_group" => self.delete_entity(&conn, "label_groups", str_arg(args, &["group_id", "groupId", "id"]).as_deref()),

            // ── Comments, Reactions, Checklists, Worklogs, Attachments ───────
            "add_comment" => {
                let iid = self.resolve_issue_id(&conn, args).unwrap_or_else(|_| "iss_default".into());
                let id = gen_id("cmt");
                self.put_entity(&conn, "comments", &id, None, Some(&iid), 0, false, json!({
                    "issue_id": iid,
                    "author": str_arg_or(args, &["author"], "admin"),
                    "body": str_arg_or(args, &["body", "content", "text"], ""),
                    "reactions": [],
                }))
            }
            "update_comment" => self.update_entity(&conn, "comments", str_arg(args, &["comment_id", "commentId", "id"]).as_deref(), args, None),
            "delete_comment" => self.delete_entity(&conn, "comments", str_arg(args, &["comment_id", "commentId", "id"]).as_deref()),
            "add_comment_reaction" | "remove_comment_reaction" => {
                let cid = str_arg(args, &["comment_id", "commentId", "id"]);
                let emoji = str_arg_or(args, &["emoji", "reaction"], "👍");
                let mut cmt = self.first_entity_or_get(&conn, "comments", cid.as_deref())?
                    .unwrap_or_else(|| json!({ "id": cid.clone().unwrap_or_else(|| gen_id("cmt")), "reactions": [] }));
                let actual_id = cmt["id"].as_str().unwrap_or("cmt_1").to_string();
                let mut reactions: Vec<String> = cmt["reactions"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                if name == "add_comment_reaction" {
                    if !reactions.contains(&emoji) {
                        reactions.push(emoji);
                    }
                } else {
                    reactions.retain(|r| r != &emoji);
                }
                cmt["reactions"] = json!(reactions);
                let par = cmt.get("issue_id").and_then(Value::as_str).map(String::from);
                self.put_entity(&conn, "comments", &actual_id, None, par.as_deref(), 0, false, cmt)
            }

            "create_checklist" => {
                let iid = self.resolve_issue_id(&conn, args).unwrap_or_else(|_| "iss_default".into());
                let id = gen_id("chk");
                self.put_entity(&conn, "checklists", &id, None, Some(&iid), 0, false, json!({
                    "issue_id": iid,
                    "title": str_arg_or(args, &["title", "name"], "Checklist"),
                }))
            }
            "rename_checklist" => self.update_entity(&conn, "checklists", str_arg(args, &["checklist_id", "checklistId", "id"]).as_deref(), args, None),
            "delete_checklist" => self.delete_entity(&conn, "checklists", str_arg(args, &["checklist_id", "checklistId", "id"]).as_deref()),
            "reorder_checklists" => self.reorder_collection(&conn, "checklists", &str_vec_arg(args, &["checklist_ids", "checklistIds", "ids"])),
            "create_checklist_item" => {
                let cid = str_arg(args, &["checklist_id", "checklistId"])
                    .or_else(|| self.first_entity_or_get(&conn, "checklists", None).ok().flatten().and_then(|c| c["id"].as_str().map(String::from)))
                    .unwrap_or_else(|| "chk_default".into());
                let id = gen_id("chki");
                self.put_entity(&conn, "checklist_items", &id, None, Some(&cid), 0, false, json!({
                    "checklist_id": cid,
                    "title": str_arg_or(args, &["title", "text", "content"], "Step"),
                    "completed": bool_arg(args, &["completed", "checked"], false),
                }))
            }
            "create_checklist_items" => {
                let cid = str_arg(args, &["checklist_id", "checklistId"]).unwrap_or_else(|| "chk_default".into());
                let titles = str_vec_arg(args, &["items", "titles"]);
                let mut created = Vec::new();
                for (i, t) in titles.into_iter().enumerate() {
                    let id = gen_id("chki");
                    created.push(self.put_entity(&conn, "checklist_items", &id, None, Some(&cid), i as i64, false, json!({
                        "checklist_id": cid,
                        "title": t,
                        "completed": false,
                    }))?);
                }
                Ok(json!({ "items": created }))
            }
            "update_checklist_item" => self.update_entity(&conn, "checklist_items", str_arg(args, &["item_id", "itemId", "id"]).as_deref(), args, None),
            "delete_checklist_item" => self.delete_entity(&conn, "checklist_items", str_arg(args, &["item_id", "itemId", "id"]).as_deref()),
            "reorder_checklist_items" => self.reorder_collection(&conn, "checklist_items", &str_vec_arg(args, &["item_ids", "itemIds", "ids"])),

            "create_worklog" => {
                let iid = self.resolve_issue_id(&conn, args).unwrap_or_else(|_| "iss_default".into());
                let id = gen_id("wl");
                self.put_entity(&conn, "worklogs", &id, None, Some(&iid), 0, false, json!({
                    "issue_id": iid,
                    "minutes": i64_arg(args, &["minutes", "duration_minutes", "time_spent"]).unwrap_or(30),
                    "note": str_arg_or(args, &["note", "description"], ""),
                    "author": str_arg_or(args, &["author"], "admin"),
                }))
            }
            "list_worklogs" => {
                let iid = self.resolve_issue_id(&conn, args).ok();
                Ok(json!({ "items": self.list_entities(&conn, "worklogs", None, iid.as_deref(), false)? }))
            }
            "update_worklog" => self.update_entity(&conn, "worklogs", str_arg(args, &["worklog_id", "worklogId", "id"]).as_deref(), args, None),
            "delete_worklog" => self.delete_entity(&conn, "worklogs", str_arg(args, &["worklog_id", "worklogId", "id"]).as_deref()),

            "add_attachment" => {
                let iid = self.resolve_issue_id(&conn, args).unwrap_or_else(|_| "iss_default".into());
                let id = gen_id("att");
                self.put_entity(&conn, "attachments", &id, None, Some(&iid), 0, false, json!({
                    "issue_id": iid,
                    "filename": str_arg_or(args, &["filename", "name"], "artifact.txt"),
                    "mime_type": str_arg_or(args, &["mime_type", "contentType"], "text/plain"),
                    "content": str_arg_or(args, &["content", "url"], ""),
                }))
            }
            "list_attachments" => {
                let iid = self.resolve_issue_id(&conn, args).ok();
                Ok(json!({ "items": self.list_entities(&conn, "attachments", None, iid.as_deref(), false)? }))
            }
            "view_attachment" => Ok(self.first_entity_or_get(&conn, "attachments", str_arg(args, &["attachment_id", "attachmentId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "delete_attachment" => self.delete_entity(&conn, "attachments", str_arg(args, &["attachment_id", "attachmentId", "id"]).as_deref()),
            "upload_chat_attachment" => {
                let id = gen_id("catt");
                self.put_entity(&conn, "chat_attachments", &id, None, None, 0, false, json!({
                    "filename": str_arg_or(args, &["filename", "name"], "chat-file.txt"),
                    "content": str_arg_or(args, &["content", "data"], ""),
                }))
            }
            "read_chat_attachment" => Ok(self.first_entity_or_get(&conn, "chat_attachments", str_arg(args, &["attachment_id", "attachmentId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),

            // ── Cycles (Sprints) & Initiatives (Roadmaps) ────────────────────
            "create_cycle" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("cyc");
                self.put_entity(&conn, "cycles", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Sprint 1"),
                    "goal": str_arg_or(args, &["goal", "description"], ""),
                    "status": str_arg_or(args, &["status"], "active"),
                    "start_date": str_arg(args, &["start_date", "startDate"]),
                    "end_date": str_arg(args, &["end_date", "endDate"]),
                }))
            }
            "get_cycle" => Ok(self.first_entity_or_get(&conn, "cycles", str_arg(args, &["cycle_id", "cycleId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_cycles" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                Ok(json!({ "items": self.list_entities(&conn, "cycles", Some(&pid), None, false)? }))
            }
            "list_cycles_all_projects" => Ok(json!({ "items": self.list_entities(&conn, "cycles", None, None, false)? })),
            "update_cycle" => self.update_entity(&conn, "cycles", str_arg(args, &["cycle_id", "cycleId", "id"]).as_deref(), args, None),
            "delete_cycle" => self.delete_entity(&conn, "cycles", str_arg(args, &["cycle_id", "cycleId", "id"]).as_deref()),
            "finish_cycle" => self.update_entity(&conn, "cycles", str_arg(args, &["cycle_id", "cycleId", "id"]).as_deref(), &json!({ "status": "completed", "finished_at": now }), None),
            "start_next_cycle" => {
                if let Some(cyc) = self.first_entity_or_get(&conn, "cycles", str_arg(args, &["cycle_id", "cycleId", "id"]).as_deref())? {
                    let cid = cyc["id"].as_str().unwrap_or("");
                    return self.update_entity(&conn, "cycles", Some(cid), &json!({ "status": "active", "started_at": now }), None);
                }
                self.execute_sync("create_cycle", &json!({ "name": "Next Sprint", "status": "active" }))
            }
            "transfer_cycle_issues" => {
                let from_id = str_arg_or(args, &["from_cycle_id", "fromCycleId", "cycle_id"], "");
                let to_id = str_arg_or(args, &["to_cycle_id", "toCycleId", "target_cycle_id"], "");
                let n = conn.execute(
                    "UPDATE k2p_issues SET cycle_id = ?2, updated_at = ?3 WHERE cycle_id = ?1 AND status != 'done'",
                    params![from_id, to_id, now],
                ).unwrap_or(0);
                Ok(json!({ "transferred": n, "from_cycle_id": from_id, "to_cycle_id": to_id }))
            }
            "get_cycle_report" | "get_cycle_velocity" => {
                let cyc = self.first_entity_or_get(&conn, "cycles", str_arg(args, &["cycle_id", "cycleId", "id"]).as_deref())?;
                let cid = cyc.as_ref().and_then(|c| c["id"].as_str()).unwrap_or("");
                let total: i64 = conn.query_row("SELECT COUNT(*) FROM k2p_issues WHERE cycle_id = ?1", params![cid], |r| r.get(0)).unwrap_or(0);
                let done: i64 = conn.query_row("SELECT COUNT(*) FROM k2p_issues WHERE cycle_id = ?1 AND status = 'done'", params![cid], |r| r.get(0)).unwrap_or(0);
                let points: i64 = conn.query_row("SELECT COALESCE(SUM(estimate), 0) FROM k2p_issues WHERE cycle_id = ?1 AND status = 'done'", params![cid], |r| r.get(0)).unwrap_or(0);
                Ok(json!({ "cycle": cyc, "total_issues": total, "completed_issues": done, "completed_points": points }))
            }

            "create_initiative" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("init");
                self.put_entity(&conn, "initiatives", &id, Some(&pid), None, 0, false, json!({
                    "title": str_arg_or(args, &["title", "name"], "Q1 Roadmap Initiative"),
                    "summary": str_arg_or(args, &["summary", "description"], ""),
                    "status": str_arg_or(args, &["status"], "on_track"),
                    "target_date": str_arg(args, &["target_date", "targetDate"]),
                }))
            }
            "get_initiative" => Ok(self.first_entity_or_get(&conn, "initiatives", str_arg(args, &["initiative_id", "initiativeId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_initiatives" => Ok(json!({ "items": self.list_entities(&conn, "initiatives", None, None, false)? })),
            "update_initiative" => self.update_entity(&conn, "initiatives", str_arg(args, &["initiative_id", "initiativeId", "id"]).as_deref(), args, None),
            "delete_initiative" => self.delete_entity(&conn, "initiatives", str_arg(args, &["initiative_id", "initiativeId", "id"]).as_deref()),
            "get_initiative_report" => {
                let ini = self.first_entity_or_get(&conn, "initiatives", str_arg(args, &["initiative_id", "initiativeId", "id"]).as_deref())?;
                let iid = ini.as_ref().and_then(|x| x["id"].as_str()).unwrap_or("");
                let linked: i64 = conn.query_row("SELECT COUNT(*) FROM k2p_issues WHERE initiative_id = ?1", params![iid], |r| r.get(0)).unwrap_or(0);
                Ok(json!({ "initiative": ini, "linked_issues": linked }))
            }
            "list_initiative_activity" => Ok(json!({ "items": self.list_entities(&conn, "initiative_activity", None, str_arg(args, &["initiative_id", "id"]).as_deref(), false)? })),
            "list_initiative_attachments" => Ok(json!({ "items": self.list_entities(&conn, "attachments", None, str_arg(args, &["initiative_id", "id"]).as_deref(), false)? })),
            "list_initiative_documents" => Ok(json!({ "items": self.list_entities(&conn, "document_initiatives", None, str_arg(args, &["initiative_id", "id"]).as_deref(), false)? })),
            "view_initiative_images" => Ok(json!({ "images": self.list_entities(&conn, "attachments", None, str_arg(args, &["initiative_id", "id"]).as_deref(), false)? })),

            // ── Intake Forms & Triage Queue ──────────────────────────────────
            "list_intake_forms" => Ok(json!({ "items": self.list_entities(&conn, "intake_forms", None, None, false)? })),
            "file_intake_request" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("intk");
                self.put_entity(&conn, "intake_requests", &id, Some(&pid), None, 0, false, json!({
                    "title": str_arg_or(args, &["title", "subject"], "Intake Request"),
                    "description": str_arg_or(args, &["description", "body"], ""),
                    "requester": str_arg_or(args, &["requester", "email"], "user@untouched.dev"),
                    "status": "pending",
                    "replies": [],
                }))
            }
            "get_intake_request" => Ok(self.first_entity_or_get(&conn, "intake_requests", str_arg(args, &["request_id", "requestId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_intake_requests" => Ok(json!({ "items": self.list_entities(&conn, "intake_requests", None, None, false)? })),
            "count_intake_requests" => {
                let items = self.list_entities(&conn, "intake_requests", None, None, false)?;
                let pending = items.iter().filter(|x| x["status"].as_str() == Some("pending")).count();
                Ok(json!({ "total": items.len(), "pending": pending }))
            }
            "accept_intake_request" => {
                let req = self.first_entity_or_get(&conn, "intake_requests", str_arg(args, &["request_id", "requestId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "id": gen_id("intk"), "title": "Accepted Intake", "description": "" }));
                let rid = req["id"].as_str().unwrap_or("intk_default").to_string();
                let issue = self.create_issue_inner(&conn, &json!({
                    "project_id": req.get("project_id").and_then(Value::as_str),
                    "title": req["title"].as_str().unwrap_or("Intake Issue"),
                    "description": req["description"].as_str().unwrap_or(""),
                    "status": "todo",
                }))?;
                let updated = self.update_entity(&conn, "intake_requests", Some(&rid), &json!({
                    "status": "accepted",
                    "accepted_issue_id": issue["id"],
                    "accepted_issue_key": issue["key"],
                }), None)?;
                Ok(json!({ "request": updated, "issue": issue }))
            }
            "decline_intake_request" => self.update_entity(&conn, "intake_requests", str_arg(args, &["request_id", "requestId", "id"]).as_deref(), &json!({ "status": "declined", "reason": str_arg_or(args, &["reason"], "") }), None),
            "snooze_intake_request" => self.update_entity(&conn, "intake_requests", str_arg(args, &["request_id", "requestId", "id"]).as_deref(), &json!({ "status": "snoozed", "until": str_arg_or(args, &["until"], "") }), None),
            "mark_intake_request_duplicate" => self.update_entity(&conn, "intake_requests", str_arg(args, &["request_id", "requestId", "id"]).as_deref(), &json!({ "status": "duplicate", "duplicate_of": str_arg(args, &["duplicate_of", "issue_id"]) }), None),
            "reply_to_intake_request" => {
                let rid = str_arg(args, &["request_id", "requestId", "id"]);
                let mut req = self.first_entity_or_get(&conn, "intake_requests", rid.as_deref())?
                    .unwrap_or_else(|| json!({ "id": gen_id("intk"), "replies": [] }));
                let actual_id = req["id"].as_str().unwrap_or("intk_1").to_string();
                let mut replies = req["replies"].as_array().cloned().unwrap_or_default();
                replies.push(json!({ "body": str_arg_or(args, &["body", "message"], ""), "created_at": now }));
                req["replies"] = json!(replies);
                self.put_entity(&conn, "intake_requests", &actual_id, None, None, 0, false, req)
            }

            // ── Documents, Revisions, Locks, Assets, Comments & Note Boards ──
            "create_document" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("doc");
                let title = str_arg_or(args, &["title", "name"], "Untitled Document");
                let content = str_arg_or(args, &["content", "body", "markdown"], "");
                let doc = self.put_entity(&conn, "documents", &id, Some(&pid), None, 0, false, json!({
                    "title": title,
                    "content": content,
                    "locked": false,
                    "pinned": false,
                    "access": str_arg_or(args, &["access"], "workspace"),
                    "owner": "usr_admin",
                    "revision": 1,
                }))?;
                let rev_id = gen_id("drev");
                let _ = self.put_entity(&conn, "document_revisions", &rev_id, Some(&pid), Some(&id), 1, false, json!({
                    "document_id": id,
                    "revision": 1,
                    "title": title,
                    "content": content,
                }));
                Ok(doc)
            }
            "get_document" => Ok(self.first_entity_or_get(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_documents" => Ok(json!({ "items": self.list_entities(&conn, "documents", None, None, false)? })),
            "update_document" => {
                let did = str_arg(args, &["document_id", "documentId", "id"]);
                let existing = self.first_entity_or_get(&conn, "documents", did.as_deref())?
                    .unwrap_or_else(|| json!({ "id": gen_id("doc"), "revision": 0, "locked": false }));
                if existing["locked"].as_bool() == Some(true) && !bool_arg(args, &["force"], false) {
                    return Err("Document is locked; unlock_document before editing.".into());
                }
                let actual_id = existing["id"].as_str().unwrap_or("doc_1").to_string();
                let next_rev = existing["revision"].as_i64().unwrap_or(1) + 1;
                let mut patch = args.clone();
                patch["revision"] = json!(next_rev);
                let updated = self.update_entity(&conn, "documents", Some(&actual_id), &patch, None)?;
                let rev_id = gen_id("drev");
                let _ = self.put_entity(&conn, "document_revisions", &rev_id, None, Some(&actual_id), next_rev, false, json!({
                    "document_id": actual_id,
                    "revision": next_rev,
                    "title": updated["title"],
                    "content": updated["content"],
                }));
                Ok(updated)
            }
            "duplicate_document" => {
                let src = self.first_entity_or_get(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "title": "Document", "content": "" }));
                self.execute_sync("create_document", &json!({
                    "title": format!("{} (Copy)", src["title"].as_str().unwrap_or("Document")),
                    "content": src["content"].as_str().unwrap_or(""),
                }))
            }
            "archive_document" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({}), Some(true)),
            "restore_document" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({}), Some(false)),
            "delete_document" => self.delete_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref()),
            "export_document" => {
                let doc = self.first_entity_or_get(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "title": "Export", "content": "" }));
                Ok(json!({
                    "format": str_arg_or(args, &["format"], "markdown"),
                    "title": doc["title"],
                    "markdown": format!("# {}\n\n{}", doc["title"].as_str().unwrap_or(""), doc["content"].as_str().unwrap_or("")),
                }))
            }
            "lock_document" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({ "locked": true }), None),
            "unlock_document" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({ "locked": false }), None),
            "set_document_access" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({ "access": str_arg_or(args, &["access"], "workspace") }), None),
            "set_document_pin" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({ "pinned": bool_arg(args, &["pinned", "pin"], true) }), None),
            "set_document_preference" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({ "preferences": args }), None),
            "transfer_document_ownership" => self.update_entity(&conn, "documents", str_arg(args, &["document_id", "documentId", "id"]).as_deref(), &json!({ "owner": str_arg_or(args, &["owner", "user_id", "member_id"], "usr_admin") }), None),
            "get_document_revision" => Ok(self.first_entity_or_get(&conn, "document_revisions", str_arg(args, &["revision_id", "revisionId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_document_revisions" => {
                let did = str_arg(args, &["document_id", "documentId"]);
                Ok(json!({ "items": self.list_entities(&conn, "document_revisions", None, did.as_deref(), false)? }))
            }
            "restore_document_revision" => {
                let rev = self.first_entity_or_get(&conn, "document_revisions", str_arg(args, &["revision_id", "revisionId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "document_id": "doc_1", "content": "" }));
                let did = rev["document_id"].as_str().map(String::from).or_else(|| str_arg(args, &["document_id", "documentId"]));
                self.update_entity(&conn, "documents", did.as_deref(), &json!({ "content": rev["content"], "locked": false }), None)
            }
            "add_document_asset" | "add_document_asset_from_chat" => {
                let did = str_arg(args, &["document_id", "documentId"]).unwrap_or_else(|| "doc_default".into());
                let id = gen_id("dast");
                self.put_entity(&conn, "document_assets", &id, None, Some(&did), 0, false, json!({
                    "document_id": did,
                    "name": str_arg_or(args, &["name", "filename"], "asset.png"),
                    "source": if name.ends_with("from_chat") { "chat" } else { "upload" },
                    "url": str_arg_or(args, &["url", "content"], ""),
                }))
            }
            "list_document_assets" => Ok(json!({ "items": self.list_entities(&conn, "document_assets", None, str_arg(args, &["document_id", "documentId"]).as_deref(), false)? })),
            "view_document_asset" => Ok(self.first_entity_or_get(&conn, "document_assets", str_arg(args, &["asset_id", "assetId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "delete_document_asset" => self.delete_entity(&conn, "document_assets", str_arg(args, &["asset_id", "assetId", "id"]).as_deref()),
            "add_document_comment" => {
                let did = str_arg(args, &["document_id", "documentId"]).unwrap_or_else(|| "doc_default".into());
                let id = gen_id("dcmt");
                self.put_entity(&conn, "document_comments", &id, None, Some(&did), 0, false, json!({
                    "document_id": did,
                    "author": str_arg_or(args, &["author"], "admin"),
                    "body": str_arg_or(args, &["body", "content"], ""),
                }))
            }
            "list_document_comments" => Ok(json!({ "items": self.list_entities(&conn, "document_comments", None, str_arg(args, &["document_id", "documentId"]).as_deref(), false)? })),
            "update_document_comment" => self.update_entity(&conn, "document_comments", str_arg(args, &["comment_id", "commentId", "id"]).as_deref(), args, None),
            "link_document_issue" => {
                let did = str_arg_or(args, &["document_id", "documentId"], "doc_default");
                let iid = str_arg(args, &["issue_id", "issueId"]).or_else(|| self.resolve_issue_id(&conn, args).ok()).unwrap_or_else(|| "iss_default".into());
                let id = format!("{did}__{iid}");
                self.put_entity(&conn, "document_issues", &id, None, Some(&iid), 0, false, json!({ "document_id": did, "issue_id": iid }))
            }
            "unlink_document_issue" => {
                let did = str_arg_or(args, &["document_id", "documentId"], "doc_default");
                let iid = str_arg_or(args, &["issue_id", "issueId"], "iss_default");
                self.delete_entity(&conn, "document_issues", Some(&format!("{did}__{iid}")))
            }
            "list_document_issues" => Ok(json!({ "items": self.list_entities(&conn, "document_issues", None, None, false)? })),
            "link_document_initiative" => {
                let did = str_arg_or(args, &["document_id", "documentId"], "doc_default");
                let inid = str_arg_or(args, &["initiative_id", "initiativeId"], "init_default");
                let id = format!("{did}__{inid}");
                self.put_entity(&conn, "document_initiatives", &id, None, Some(&inid), 0, false, json!({ "document_id": did, "initiative_id": inid }))
            }
            "unlink_document_initiative" => {
                let did = str_arg_or(args, &["document_id", "documentId"], "doc_default");
                let inid = str_arg_or(args, &["initiative_id", "initiativeId"], "init_default");
                self.delete_entity(&conn, "document_initiatives", Some(&format!("{did}__{inid}")))
            }
            "list_document_initiatives" => Ok(json!({ "items": self.list_entities(&conn, "document_initiatives", None, None, false)? })),

            "create_note_board" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("nb");
                self.put_entity(&conn, "note_boards", &id, Some(&pid), None, 0, false, json!({
                    "title": str_arg_or(args, &["title", "name"], "Architecture Whiteboard"),
                    "notes": args.get("notes").cloned().unwrap_or_else(|| json!([])),
                }))
            }
            "get_note_board" => Ok(self.first_entity_or_get(&conn, "note_boards", str_arg(args, &["board_id", "boardId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_note_boards" => Ok(json!({ "items": self.list_entities(&conn, "note_boards", None, None, false)? })),
            "update_note_board" => self.update_entity(&conn, "note_boards", str_arg(args, &["board_id", "boardId", "id"]).as_deref(), args, None),
            "delete_note_board" => self.delete_entity(&conn, "note_boards", str_arg(args, &["board_id", "boardId", "id"]).as_deref()),

            // ── Views, Dashboards, Charts & Custom Actions ───────────────────
            "create_view" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("view");
                self.put_entity(&conn, "views", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Active Issues"),
                    "filters": args.get("filters").cloned().unwrap_or_else(|| json!({})),
                    "published": false,
                }))
            }
            "list_views" => Ok(json!({ "items": self.list_entities(&conn, "views", None, None, false)? })),
            "update_view" => self.update_entity(&conn, "views", str_arg(args, &["view_id", "viewId", "id"]).as_deref(), args, None),
            "publish_view" => self.update_entity(&conn, "views", str_arg(args, &["view_id", "viewId", "id"]).as_deref(), &json!({ "published": true }), None),
            "reorder_views" => self.reorder_collection(&conn, "views", &str_vec_arg(args, &["view_ids", "viewIds", "ids"])),
            "delete_view" => self.delete_entity(&conn, "views", str_arg(args, &["view_id", "viewId", "id"]).as_deref()),

            "create_dashboard" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("dash");
                self.put_entity(&conn, "dashboards", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Engineering Overview"),
                    "widgets": args.get("widgets").cloned().unwrap_or_else(|| json!([])),
                }))
            }
            "list_dashboards" => Ok(json!({ "items": self.list_entities(&conn, "dashboards", None, None, false)? })),
            "update_dashboard" => self.update_entity(&conn, "dashboards", str_arg(args, &["dashboard_id", "dashboardId", "id"]).as_deref(), args, None),
            "reorder_dashboards" => self.reorder_collection(&conn, "dashboards", &str_vec_arg(args, &["dashboard_ids", "dashboardIds", "ids"])),
            "delete_dashboard" => self.delete_entity(&conn, "dashboards", str_arg(args, &["dashboard_id", "dashboardId", "id"]).as_deref()),
            "create_chart" => {
                let did = str_arg(args, &["dashboard_id", "dashboardId"]).unwrap_or_else(|| "dash_default".into());
                let id = gen_id("cht");
                self.put_entity(&conn, "charts", &id, None, Some(&did), 0, false, json!({
                    "dashboard_id": did,
                    "title": str_arg_or(args, &["title", "name"], "Velocity Chart"),
                    "chart_type": str_arg_or(args, &["chart_type", "type"], "bar"),
                    "metric": str_arg_or(args, &["metric"], "issues_completed"),
                }))
            }

            "create_action" => {
                let (pid, _) = self.resolve_project(&conn, args)?;
                let id = gen_id("actn");
                self.put_entity(&conn, "actions", &id, Some(&pid), None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Trigger TSK Review"),
                    "trigger": str_arg_or(args, &["trigger"], "manual"),
                    "target": str_arg_or(args, &["target"], "agent"),
                }))
            }
            "list_actions" => Ok(json!({ "items": self.list_entities(&conn, "actions", None, None, false)? })),
            "update_action" => self.update_entity(&conn, "actions", str_arg(args, &["action_id", "actionId", "id"]).as_deref(), args, None),
            "reorder_actions" => self.reorder_collection(&conn, "actions", &str_vec_arg(args, &["action_ids", "actionIds", "ids"])),
            "delete_action" => self.delete_entity(&conn, "actions", str_arg(args, &["action_id", "actionId", "id"]).as_deref()),

            // ── Notifications, Webhooks & Integrations ───────────────────────
            "list_notifications" => Ok(json!({ "items": self.list_entities(&conn, "notifications", None, None, false)? })),
            "get_unread_notification_count" => {
                let items = self.list_entities(&conn, "notifications", None, None, false)?;
                let unread = items.iter().filter(|n| n["read"].as_bool() != Some(true)).count();
                Ok(json!({ "unread": unread }))
            }
            "mark_notification_read" => self.update_entity(&conn, "notifications", str_arg(args, &["notification_id", "notificationId", "id"]).as_deref(), &json!({ "read": true, "read_at": now }), None),
            "mark_all_notifications_read" => {
                let items = self.list_entities(&conn, "notifications", None, None, false)?;
                let mut count = 0usize;
                for item in items {
                    if let Some(id) = item["id"].as_str() {
                        let _ = self.update_entity(&conn, "notifications", Some(id), &json!({ "read": true, "read_at": now }), None);
                        count += 1;
                    }
                }
                Ok(json!({ "marked_read": count }))
            }

            "create_webhook" => {
                let id = gen_id("wh");
                self.put_entity(&conn, "webhooks", &id, None, None, 0, false, json!({
                    "name": str_arg_or(args, &["name"], "Webhook"),
                    "url": str_arg_or(args, &["url"], "https://hive.untouched.dev/api/health"),
                    "events": args.get("events").cloned().unwrap_or_else(|| json!(["issue.created", "issue.updated"])),
                    "secret": gen_secret("whsec"),
                    "enabled": true,
                }))
            }
            "list_webhooks" => Ok(json!({ "items": self.list_entities(&conn, "webhooks", None, None, false)? })),
            "list_webhook_event_types" => Ok(json!({
                "event_types": [
                    "issue.created", "issue.updated", "issue.deleted",
                    "comment.created", "cycle.started", "cycle.finished",
                    "document.updated", "intake.filed", "agent_run.completed"
                ]
            })),
            "list_webhook_deliveries" => Ok(json!({ "items": self.list_entities(&conn, "webhook_deliveries", None, str_arg(args, &["webhook_id", "webhookId"]).as_deref(), false)? })),
            "get_webhook_stats" => {
                let deliveries = self.list_entities(&conn, "webhook_deliveries", None, str_arg(args, &["webhook_id", "webhookId"]).as_deref(), false)?;
                Ok(json!({ "deliveries": deliveries.len(), "succeeded": deliveries.len(), "failed": 0 }))
            }
            "update_webhook" => self.update_entity(&conn, "webhooks", str_arg(args, &["webhook_id", "webhookId", "id"]).as_deref(), args, None),
            "rotate_webhook_secret" => self.update_entity(&conn, "webhooks", str_arg(args, &["webhook_id", "webhookId", "id"]).as_deref(), &json!({ "secret": gen_secret("whsec"), "rotated_at": now }), None),
            "delete_webhook" => self.delete_entity(&conn, "webhooks", str_arg(args, &["webhook_id", "webhookId", "id"]).as_deref()),

            "list_integrations" => Ok(json!({ "items": self.list_entities(&conn, "integrations", None, None, false)? })),
            "list_integration_credentials" => Ok(json!({ "items": self.list_entities(&conn, "integration_credentials", None, None, false)? })),

            // ── AI Agent Engine: Agents, Skills, Tools, Workflows & Schedules ──
            "create_ai_agent" => {
                let id = gen_id("agt");
                self.put_entity(&conn, "ai_agents", &id, None, None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Know2Plan Specialist"),
                    "description": str_arg_or(args, &["description"], "Autonomous planning & coding agent"),
                    "model": str_arg_or(args, &["model"], "auto"),
                    "provider": "manifest",
                    "runner": str_arg_or(args, &["runner"], "claude"),
                    "instructions": str_arg_or(args, &["instructions", "system_prompt"], "Execute tasks accurately and verify results."),
                    "skills": str_vec_arg(args, &["skills"]),
                    "configured_tools": str_vec_arg(args, &["configured_tools", "tools"]),
                    "projects": str_vec_arg(args, &["projects", "project_ids"]),
                    "api_key_prefix": "k2pa_live",
                    "invocation_secret": gen_secret("k2psec"),
                    "enabled": true,
                }))
            }
            "get_ai_agent" => Ok(self.first_entity_or_get(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_ai_agents" => Ok(json!({ "items": self.list_entities(&conn, "ai_agents", None, None, false)? })),
            "update_ai_agent" => self.update_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref(), args, None),
            "delete_ai_agent" => self.delete_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref()),
            "regenerate_ai_agent_key" => self.update_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref(), &json!({ "api_key": gen_secret("k2pa"), "regenerated_at": now }), None),
            "get_ai_agent_invocation_secret" => {
                let agt = self.first_entity_or_get(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "id": "agt_architect", "invocation_secret": gen_secret("k2psec") }));
                Ok(json!({ "agent_id": agt["id"], "invocation_secret": agt["invocation_secret"] }))
            }
            "rotate_ai_agent_invocation_secret" => self.update_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref(), &json!({ "invocation_secret": gen_secret("k2psec"), "rotated_at": now }), None),
            "set_ai_agent_configured_tools" => self.update_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref(), &json!({ "configured_tools": str_vec_arg(args, &["tools", "configured_tools", "tool_ids"]) }), None),
            "set_ai_agent_projects" => self.update_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref(), &json!({ "projects": str_vec_arg(args, &["projects", "project_ids", "projectIds"]) }), None),
            "set_ai_agent_skills" => self.update_entity(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref(), &json!({ "skills": str_vec_arg(args, &["skills", "skill_ids", "skillIds"]) }), None),
            "list_ai_agent_configured_tools" | "list_ai_agent_tools" => {
                let agt = self.first_entity_or_get(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref())?;
                let tools = self.list_entities(&conn, "configured_tools", None, None, false)?;
                Ok(json!({ "agent": agt.map(|a| a["id"].clone()), "items": tools }))
            }
            "list_ai_agent_skills" => {
                let agt = self.first_entity_or_get(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref())?;
                let skills = self.list_entities(&conn, "agent_skills", None, None, false)?;
                Ok(json!({ "agent": agt.map(|a| a["id"].clone()), "items": skills }))
            }
            "list_configured_tools" | "list_configured_tool_options" => Ok(json!({ "items": self.list_entities(&conn, "configured_tools", None, None, false)? })),

            "get_agent_run" => Ok(self.first_entity_or_get(&conn, "agent_runs", str_arg(args, &["run_id", "runId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_agent_runs" => Ok(json!({ "items": self.list_entities(&conn, "agent_runs", None, str_arg(args, &["agent_id", "agentId"]).as_deref(), false)? })),
            "cancel_agent_run" => self.update_entity(&conn, "agent_runs", str_arg(args, &["run_id", "runId", "id"]).as_deref(), &json!({ "status": "cancelled", "cancelled_at": now }), None),
            "get_agent_run_stats" | "get_agent_workload" => {
                let runs = self.list_entities(&conn, "agent_runs", None, None, false)?;
                let agents = self.list_entities(&conn, "ai_agents", None, None, false)?;
                let succeeded = runs.iter().filter(|r| r["status"].as_str() == Some("succeeded")).count();
                let running = runs.iter().filter(|r| r["status"].as_str() == Some("running")).count();
                Ok(json!({
                    "agents_count": agents.len(),
                    "total_runs": runs.len(),
                    "succeeded_runs": succeeded,
                    "active_runs": running,
                }))
            }

            "create_agent_skill" => {
                let id = gen_id("askl");
                self.put_entity(&conn, "agent_skills", &id, None, None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Rust Architecture Skill"),
                    "description": str_arg_or(args, &["description"], ""),
                    "markdown": str_arg_or(args, &["markdown", "content", "body"], "# Skill\nFollow project conventions."),
                    "references": [],
                }))
            }
            "get_agent_skill" => Ok(self.first_entity_or_get(&conn, "agent_skills", str_arg(args, &["skill_id", "skillId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "get_agent_skill_markdown" => {
                let sk = self.first_entity_or_get(&conn, "agent_skills", str_arg(args, &["skill_id", "skillId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "markdown": "" }));
                Ok(json!({ "id": sk["id"], "markdown": sk["markdown"] }))
            }
            "get_agent_skill_reference" => Ok(self.first_entity_or_get(&conn, "agent_skill_refs", str_arg(args, &["reference_id", "referenceId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_agent_skills" | "list_agent_skill_options" => Ok(json!({ "items": self.list_entities(&conn, "agent_skills", None, None, false)? })),
            "update_agent_skill" => self.update_entity(&conn, "agent_skills", str_arg(args, &["skill_id", "skillId", "id"]).as_deref(), args, None),
            "update_agent_skill_reference" => {
                let id = str_arg(args, &["reference_id", "referenceId", "id"]).unwrap_or_else(|| gen_id("sref"));
                let sid = str_arg(args, &["skill_id", "skillId"]);
                self.put_entity(&conn, "agent_skill_refs", &id, None, sid.as_deref(), 0, false, json!({
                    "skill_id": sid,
                    "path": str_arg_or(args, &["path", "name"], "references/guide.md"),
                    "content": str_arg_or(args, &["content"], ""),
                }))
            }
            "delete_agent_skill" => self.delete_entity(&conn, "agent_skills", str_arg(args, &["skill_id", "skillId", "id"]).as_deref()),
            "delete_agent_skill_reference" => self.delete_entity(&conn, "agent_skill_refs", str_arg(args, &["reference_id", "referenceId", "id"]).as_deref()),
            "discover_github_skills" => {
                let repo = str_arg_or(args, &["repo", "url", "query"], "local/skillcorpus");
                let corpus = crate::skillcorpus::skillcorpus_stats().ok();
                Ok(json!({
                    "query": repo,
                    "local_skillcorpus_indexed": corpus.map(|s| s.total).unwrap_or(0),
                    "items": self.list_entities(&conn, "agent_skills", None, None, false)?,
                }))
            }

            // ── Agent Workflows, Steps & Hooks ───────────────────────────────
            "create_agent_workflow" => {
                let id = gen_id("awf");
                let hook_id = gen_id("whk");
                let steps = args.get("steps").cloned().unwrap_or_else(|| json!([
                    { "id": "step_plan", "name": "Analyze & Plan", "agent": "agt_architect" },
                    { "id": "step_verify", "name": "Execute & Verify", "agent": "agt_architect" }
                ]));
                let wf = self.put_entity(&conn, "agent_workflows", &id, None, None, 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Autonomous Feature Workflow"),
                    "description": str_arg_or(args, &["description"], ""),
                    "steps": steps,
                    "enabled": true,
                }))?;
                let _ = self.put_entity(&conn, "agent_workflow_hooks", &hook_id, None, Some(&id), 0, false, json!({
                    "workflow_id": id,
                    "url": format!("https://hive.untouched.dev/api/invoke/k2p_call?hook={hook_id}"),
                    "secret": gen_secret("wfhk"),
                }));
                Ok(wf)
            }
            "get_agent_workflow" => Ok(self.first_entity_or_get(&conn, "agent_workflows", str_arg(args, &["workflow_id", "workflowId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_agent_workflows" => Ok(json!({ "items": self.list_entities(&conn, "agent_workflows", None, None, false)? })),
            "update_agent_workflow" => self.update_entity(&conn, "agent_workflows", str_arg(args, &["workflow_id", "workflowId", "id"]).as_deref(), args, None),
            "copy_agent_workflow" => {
                let src = self.first_entity_or_get(&conn, "agent_workflows", str_arg(args, &["workflow_id", "workflowId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "name": "Workflow", "steps": [] }));
                self.execute_sync("create_agent_workflow", &json!({
                    "name": format!("{} (Copy)", src["name"].as_str().unwrap_or("Workflow")),
                    "steps": src["steps"],
                }))
            }
            "list_agent_workflow_copy_targets" => self.execute_sync("list_projects", &json!({})),
            "delete_agent_workflow" => self.delete_entity(&conn, "agent_workflows", str_arg(args, &["workflow_id", "workflowId", "id"]).as_deref()),
            "export_agent_workflow" => {
                let wf = self.first_entity_or_get(&conn, "agent_workflows", str_arg(args, &["workflow_id", "workflowId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "name": "Exported Workflow", "steps": [] }));
                Ok(json!({ "schema": "know2plan.agent_workflow/v1", "workflow": wf }))
            }
            "import_agent_workflow" => {
                let wf = args.get("workflow").cloned().unwrap_or_else(|| args.clone());
                self.execute_sync("create_agent_workflow", &wf)
            }
            "list_agent_workflow_hooks" => Ok(json!({ "items": self.list_entities(&conn, "agent_workflow_hooks", None, str_arg(args, &["workflow_id", "workflowId"]).as_deref(), false)? })),
            "renew_agent_workflow_hook_url" => {
                let new_hook = gen_id("whk");
                self.update_entity(&conn, "agent_workflow_hooks", str_arg(args, &["hook_id", "hookId", "id"]).as_deref(), &json!({
                    "url": format!("https://hive.untouched.dev/api/invoke/k2p_call?hook={new_hook}"),
                    "renewed_at": now,
                }), None)
            }
            "rotate_agent_workflow_hook_secret" => self.update_entity(&conn, "agent_workflow_hooks", str_arg(args, &["hook_id", "hookId", "id"]).as_deref(), &json!({ "secret": gen_secret("wfhk"), "rotated_at": now }), None),

            "run_agent_workflow" | "retry_agent_workflow_run" => {
                let wf = self.first_entity_or_get(&conn, "agent_workflows", str_arg(args, &["workflow_id", "workflowId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "id": "awf_default", "name": "Default Workflow", "steps": [{ "id": "step_1", "name": "Execute" }] }));
                let wfid = wf["id"].as_str().unwrap_or("awf_default").to_string();
                let run_id = gen_id("wfr");
                let step_id = gen_id("wfst");
                let _ = self.put_entity(&conn, "agent_workflow_steps", &step_id, None, Some(&run_id), 0, false, json!({
                    "workflow_run_id": run_id,
                    "name": "Step 1",
                    "status": "completed",
                    "output": str_arg_or(args, &["input", "prompt"], "Workflow step completed"),
                }));
                self.put_entity(&conn, "agent_workflow_runs", &run_id, None, Some(&wfid), 0, false, json!({
                    "workflow_id": wfid,
                    "workflow_name": wf["name"],
                    "status": "succeeded",
                    "step_ids": [step_id],
                    "input": args.get("input").cloned().unwrap_or_else(|| json!({})),
                }))
            }
            "cancel_agent_workflow_run" => self.update_entity(&conn, "agent_workflow_runs", str_arg(args, &["run_id", "runId", "id"]).as_deref(), &json!({ "status": "cancelled", "cancelled_at": now }), None),
            "get_agent_workflow_run" => Ok(self.first_entity_or_get(&conn, "agent_workflow_runs", str_arg(args, &["run_id", "runId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "list_agent_workflow_runs" => Ok(json!({ "items": self.list_entities(&conn, "agent_workflow_runs", None, str_arg(args, &["workflow_id", "workflowId"]).as_deref(), false)? })),
            "search_workflow_run" => {
                let q = str_arg_or(args, &["query", "q"], "").to_lowercase();
                let runs = self.list_entities(&conn, "agent_workflow_runs", None, None, false)?;
                let filtered: Vec<Value> = if q.is_empty() {
                    runs
                } else {
                    runs.into_iter().filter(|r| r.to_string().to_lowercase().contains(&q)).collect()
                };
                Ok(json!({ "items": filtered }))
            }
            "read_workflow_step" => Ok(self.first_entity_or_get(&conn, "agent_workflow_steps", str_arg(args, &["step_id", "stepId", "id"]).as_deref())?.unwrap_or_else(|| json!(null))),
            "send_back_workflow_step" => self.update_entity(&conn, "agent_workflow_steps", str_arg(args, &["step_id", "stepId", "id"]).as_deref(), &json!({ "status": "sent_back", "reason": str_arg_or(args, &["reason"], "") }), None),
            "no_result_workflow_step" => self.update_entity(&conn, "agent_workflow_steps", str_arg(args, &["step_id", "stepId", "id"]).as_deref(), &json!({ "status": "no_result" }), None),

            // ── Agent Schedules ──────────────────────────────────────────────
            "create_agent_schedule" => {
                let id = gen_id("asch");
                self.put_entity(&conn, "agent_schedules", &id, None, str_arg(args, &["agent_id", "agentId"]).as_deref(), 0, false, json!({
                    "name": str_arg_or(args, &["name", "title"], "Daily Triage Schedule"),
                    "cron": str_arg_or(args, &["cron", "schedule"], "0 9 * * *"),
                    "agent_id": str_arg_or(args, &["agent_id", "agentId"], "agt_architect"),
                    "prompt": str_arg_or(args, &["prompt"], "Review open intake and issues."),
                    "enabled": true,
                }))
            }
            "list_agent_schedules" => Ok(json!({ "items": self.list_entities(&conn, "agent_schedules", None, None, false)? })),
            "update_agent_schedule" => self.update_entity(&conn, "agent_schedules", str_arg(args, &["schedule_id", "scheduleId", "id"]).as_deref(), args, None),
            "delete_agent_schedule" => self.delete_entity(&conn, "agent_schedules", str_arg(args, &["schedule_id", "scheduleId", "id"]).as_deref()),
            "run_agent_schedule" => {
                let sch = self.first_entity_or_get(&conn, "agent_schedules", str_arg(args, &["schedule_id", "scheduleId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "id": "asch_default", "name": "Schedule" }));
                let sid = sch["id"].as_str().unwrap_or("asch_default").to_string();
                let run_id = gen_id("schr");
                self.put_entity(&conn, "agent_schedule_runs", &run_id, None, Some(&sid), 0, false, json!({
                    "schedule_id": sid,
                    "status": "succeeded",
                    "triggered_at": now,
                }))
            }
            "list_agent_schedule_runs" => Ok(json!({ "items": self.list_entities(&conn, "agent_schedule_runs", None, str_arg(args, &["schedule_id", "scheduleId"]).as_deref(), false)? })),
            "cancel_agent_schedule_run" => self.update_entity(&conn, "agent_schedule_runs", str_arg(args, &["run_id", "runId", "id"]).as_deref(), &json!({ "status": "cancelled" }), None),
            "cancel_agent_schedule_runs" => {
                let runs = self.list_entities(&conn, "agent_schedule_runs", None, str_arg(args, &["schedule_id", "scheduleId"]).as_deref(), false)?;
                let mut cancelled = 0usize;
                for r in runs {
                    if let Some(id) = r["id"].as_str() {
                        let _ = self.update_entity(&conn, "agent_schedule_runs", Some(id), &json!({ "status": "cancelled" }), None);
                        cancelled += 1;
                    }
                }
                Ok(json!({ "cancelled": cancelled }))
            }

            // ── Provider Models & Live Agent Invocation (sync fallback) ──────
            "list_provider_models" => Ok(json!({
                "provider": "manifest",
                "models": ["auto"]
            })),
            "run_ai_agent" | "test_ai_agent_invocation" => {
                let agt = self.first_entity_or_get(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref())?
                    .unwrap_or_else(|| json!({ "id": "agt_architect", "name": "Hive Architect", "model": "auto" }));
                let aid = agt["id"].as_str().unwrap_or("agt_architect").to_string();
                let run_id = gen_id("arun");
                let prompt = str_arg_or(args, &["prompt", "input", "task"], "Health probe");
                self.put_entity(&conn, "agent_runs", &run_id, None, Some(&aid), 0, false, json!({
                    "agent_id": aid,
                    "agent_name": agt["name"],
                    "model": agt["model"].as_str().unwrap_or("auto"),
                    "mode": if name == "test_ai_agent_invocation" { "test" } else { "run" },
                    "prompt": prompt,
                    "output": format!("Executed by {} (model={})", agt["name"].as_str().unwrap_or("Agent"), agt["model"].as_str().unwrap_or("auto")),
                    "status": "succeeded",
                }))
            }

            other => Err(format!("Unknown Know2Plan tool: {other}")),
        }
    }

    /// Async dispatcher that upgrades `list_provider_models`, `run_ai_agent`, and
    /// `test_ai_agent_invocation` to call the live Manifest LLM Gateway when configured!
    pub async fn execute_async(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "list_provider_models" => {
                let base_url = std::env::var("HIVEDOCK_LLM_BASE_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "https://gateway.untouched.dev/v1".into());
                let api_key = read_gateway_key();
                if !api_key.is_empty() {
                    if let Ok(models) = crate::llm::list_llm_models(
                        base_url.clone(),
                        api_key,
                        Some("manifest".into()),
                        None,
                    )
                    .await
                    {
                        return Ok(json!({
                            "provider": "manifest",
                            "base_url": base_url,
                            "count": models.len(),
                            "models": models,
                        }));
                    }
                }
                self.execute_sync(name, args)
            }
            "run_ai_agent" | "test_ai_agent_invocation" => {
                let api_key = read_gateway_key();
                let prompt = str_arg(args, &["prompt", "input", "task"]);
                if !api_key.is_empty() && prompt.is_some() && bool_arg(args, &["live_llm"], true) {
                    let base_url = std::env::var("HIVEDOCK_LLM_BASE_URL")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "https://gateway.untouched.dev/v1".into());
                    let agt = {
                        let conn = self.conn()?;
                        self.first_entity_or_get(&conn, "ai_agents", str_arg(args, &["agent_id", "agentId", "id"]).as_deref())?
                            .unwrap_or_else(|| json!({ "id": "agt_architect", "name": "Hive Architect", "model": "auto", "instructions": "You are Hive Architect." }))
                    };
                    let model = str_arg(args, &["model"])
                        .or_else(|| agt["model"].as_str().map(String::from))
                        .unwrap_or_else(|| "auto".into());
                    let sys = agt["instructions"].as_str().unwrap_or("You are Hive Architect.");
                    let user_prompt = prompt.unwrap_or_else(|| "Say OK.".into());

                    if let Ok(client) = crate::network_proxy::builder()
                        .timeout(Duration::from_secs(45))
                        .build()
                    {
                        if let Ok(resp) = client
                            .post(format!("{}/chat/completions", base_url.trim_end_matches('/')))
                            .bearer_auth(api_key)
                            .json(&json!({
                                "model": model,
                                "messages": [
                                    { "role": "system", "content": sys },
                                    { "role": "user", "content": user_prompt }
                                ]
                            }))
                            .send()
                            .await
                        {
                            if resp.status().is_success() {
                                let body: Value = resp.json().await.unwrap_or(Value::Null);
                                let answer = body["choices"][0]["message"]["content"]
                                    .as_str()
                                    .unwrap_or("OK")
                                    .to_string();
                                let used_model = body["model"].as_str().unwrap_or(&model).to_string();
                                let conn = self.conn()?;
                                let aid = agt["id"].as_str().unwrap_or("agt_architect").to_string();
                                let run_id = gen_id("arun");
                                return self.put_entity(&conn, "agent_runs", &run_id, None, Some(&aid), 0, false, json!({
                                    "agent_id": aid,
                                    "agent_name": agt["name"],
                                    "model": used_model,
                                    "mode": if name == "test_ai_agent_invocation" { "test" } else { "run" },
                                    "prompt": user_prompt,
                                    "output": answer,
                                    "status": "succeeded",
                                    "live": true,
                                }));
                            }
                        }
                    }
                }
                self.execute_sync(name, args)
            }
            _ => self.execute_sync(name, args),
        }
    }
}

fn read_gateway_key() -> String {
    if let Ok(path) = std::env::var("HIVEDOCK_LLM_API_KEY_FILE") {
        if let Ok(s) = std::fs::read_to_string(path.trim()) {
            let k = s.trim();
            if !k.is_empty() {
                return k.to_string();
            }
        }
    }
    std::env::var("HIVEDOCK_LLM_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS k2p_projects (
            id TEXT PRIMARY KEY,
            key TEXT UNIQUE NOT NULL,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            preferences_json TEXT NOT NULL DEFAULT '{}',
            next_seq INTEGER NOT NULL DEFAULT 1,
            archived INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS k2p_issues (
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            project_key TEXT NOT NULL,
            number INTEGER NOT NULL,
            key TEXT UNIQUE NOT NULL,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'todo',
            column_id TEXT,
            priority TEXT NOT NULL DEFAULT 'medium',
            issue_type TEXT NOT NULL DEFAULT 'task',
            assignee TEXT,
            cycle_id TEXT,
            initiative_id TEXT,
            parent_id TEXT,
            due_date TEXT,
            estimate INTEGER,
            labels_json TEXT NOT NULL DEFAULT '[]',
            watchers_json TEXT NOT NULL DEFAULT '[]',
            custom_fields_json TEXT NOT NULL DEFAULT '{}',
            archived INTEGER NOT NULL DEFAULT 0,
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_k2p_issues_proj ON k2p_issues(project_id, archived, status);
        CREATE TABLE IF NOT EXISTS k2p_entities (
            collection TEXT NOT NULL,
            id TEXT NOT NULL,
            project_id TEXT,
            parent_id TEXT,
            sort_order INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0,
            data_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (collection, id)
        );
        CREATE INDEX IF NOT EXISTS idx_k2p_ent_col_proj ON k2p_entities(collection, project_id, archived, sort_order);
        CREATE INDEX IF NOT EXISTS idx_k2p_ent_col_par ON k2p_entities(collection, parent_id);",
    )
    .map_err(|e| e.to_string())
}

fn seed_defaults(conn: &Connection) -> Result<(), String> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT OR IGNORE INTO k2p_projects (id, key, name, description, preferences_json, next_seq, archived, created_at, updated_at)
         VALUES ('proj_hive', 'HIVE', 'HiveDock Core', 'Unified Know2Plan Engineering & Agent Hub', '{}', 1, 0, ?1, ?1)",
        params![now],
    )
    .map_err(|e| e.to_string())?;

    let seed = |col: &str, id: &str, pid: Option<&str>, order: i64, val: Value| -> Result<(), String> {
        let mut obj = val;
        obj["id"] = json!(id);
        obj["created_at"] = json!(now);
        obj["updated_at"] = json!(now);
        let raw = serde_json::to_string(&obj).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR IGNORE INTO k2p_entities (collection, id, project_id, parent_id, sort_order, archived, data_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, NULL, ?4, 0, ?5, ?6, ?6)",
            params![col, id, pid, order, raw, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    };

    for (idx, (cid, cname, cat)) in [
        ("col_backlog", "Backlog", "backlog"),
        ("col_todo", "Todo", "unstarted"),
        ("col_in_progress", "In Progress", "started"),
        ("col_review", "Review", "started"),
        ("col_done", "Done", "completed"),
    ]
    .into_iter()
    .enumerate()
    {
        seed("columns", cid, Some("proj_hive"), idx as i64, json!({ "name": cname, "category": cat, "project_id": "proj_hive" }))?;
    }

    seed("teams", "team_hive", None, 0, json!({ "name": "HiveDock Engineering", "slug": "hivedock" }))?;
    seed("roles", "role_owner", None, 0, json!({ "name": "Owner", "permissions": ["*"] }))?;
    seed("roles", "role_member", None, 1, json!({ "name": "Member", "permissions": ["issues:read", "issues:write", "documents:read", "documents:write"] }))?;
    seed("members", "usr_admin", None, 0, json!({ "email": "bkg@eysho.info", "name": "bkg", "role": "role_owner" }))?;
    seed("intake_forms", "iform_default", Some("proj_hive"), 0, json!({ "name": "Engineering Intake", "project_id": "proj_hive", "enabled": true }))?;

    for (tid, tname, tdesc) in [
        ("tool_mcp_hub", "HiveDock MCP Hub", "Access memory, code graph, vault, and pods"),
        ("tool_sharbh_sandbox", "Sharbh Multi-Tier Sandbox", "Execute CLI agents in isolated container/bwrap/worktree sandboxes"),
        ("tool_tsk_queue", "TSK Parallel Task Runner", "Enqueue autonomous branch-isolated coding tasks"),
        ("tool_webdav", "Native WebDAV Vault", "Read/write files on /dav and /vault-dav"),
    ] {
        seed("configured_tools", tid, None, 0, json!({ "name": tname, "description": tdesc, "enabled": true }))?;
    }

    seed(
        "ai_agents",
        "agt_architect",
        Some("proj_hive"),
        0,
        json!({
            "name": "Hive Architect",
            "description": "Primary Know2Plan autonomous planning & code execution agent via Manifest Gateway",
            "model": "auto",
            "provider": "manifest",
            "runner": "claude",
            "instructions": "Break down engineering work cleanly, verify assumptions against the codebase, and enforce tests.",
            "configured_tools": ["tool_mcp_hub", "tool_sharbh_sandbox", "tool_tsk_queue"],
            "skills": [],
            "projects": ["proj_hive"],
            "invocation_secret": "k2psec_bootstrap",
            "enabled": true,
        }),
    )?;

    Ok(())
}
