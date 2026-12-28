//! One-shot SQLite → Agora PostgreSQL migration & verification utility.
//!
//! Masterplan v2 §0.1 & §8.1:
//! - Existing SQLite databases are treated strictly as migration sources.
//! - Zero ongoing dual-write.
//! - Returns exact source/destination row counts and status per table.

use super::pg::{AgoraPg, PgInt};
use chrono::Utc;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TableMigrationResult {
    pub source_file: String,
    pub table: String,
    pub source_rows: i64,
    pub migrated_rows: i64,
    pub destination_rows: i64,
    pub ok: bool,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MigrationReport {
    pub started_at: String,
    pub finished_at: String,
    pub tables: Vec<TableMigrationResult>,
    pub overall_ok: bool,
}

fn open_ro(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open sqlite {}: {e}", path.display()))
}

fn count_sqlite(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |r| r.get(0))
        .unwrap_or(0)
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        == 1
}

async fn count_pg(pg: &AgoraPg, table: &str) -> i64 {
    pg.query_opt(&format!("SELECT COUNT(*) FROM {table}"), &[])
        .await
        .ok()
        .flatten()
        .map(|r| r.get::<_, PgInt>(0).0)
        .unwrap_or(0)
}

/// Migrate legacy HiveDock SQLite files from `config_dir` into Agora PG idempotently.
pub async fn migrate_sqlite_dir_to_agora(
    config_dir: &Path,
    pg: &AgoraPg,
) -> Result<MigrationReport, String> {
    let started_at = Utc::now().to_rfc3339();
    let mut tables = Vec::new();

    // 1. code-graph.db -> hd_code_memories
    let cg_path = config_dir.join("code-graph.db");
    if cg_path.is_file() {
        let conn = open_ro(&cg_path)?;
        if table_exists(&conn, "cg_memories") {
            let src_rows = count_sqlite(&conn, "cg_memories");
            let mut migrated = 0i64;
            let mut stmt = conn
                .prepare("SELECT id, repo_path, file_path, symbol, line, title, content, anchor_hash, status, stale_reason, created_at, updated_at FROM cg_memories")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for item in rows.flatten() {
                let line_p = PgInt(item.4);
                pg.execute(
                    "INSERT INTO hd_code_memories (id, repo_path, file_path, symbol, line, commit_sha, title, content, anchor_hash, status, stale_reason, created_at, updated_at)
                     VALUES ($1,$2,$3,$4,$5,NULL,$6,$7,$8,$9,$10,$11,$12) ON CONFLICT DO NOTHING",
                    &[&item.0, &item.1, &item.2, &item.3, &line_p, &item.5, &item.6, &item.7, &item.8, &item.9, &item.10, &item.11],
                )
                .await?;
                migrated += 1;
            }
            let dest_rows = count_pg(pg, "hd_code_memories").await;
            tables.push(TableMigrationResult {
                source_file: "code-graph.db".into(),
                table: "hd_code_memories".into(),
                source_rows: src_rows,
                migrated_rows: migrated,
                destination_rows: dest_rows,
                ok: dest_rows >= src_rows,
                note: None,
            });
        }
    }

    // 2. fleet-specs.db -> hd_specs
    let fs_path = config_dir.join("fleet-specs.db");
    if fs_path.is_file() {
        let conn = open_ro(&fs_path)?;
        if table_exists(&conn, "fleet_specs") {
            let src_rows = count_sqlite(&conn, "fleet_specs");
            let mut migrated = 0i64;
            let mut stmt = conn
                .prepare("SELECT id, title, scope, acceptance_criteria, workspace_path, verify_cmd, branch, depends_on, status, last_verified_at, created_at, updated_at FROM fleet_specs")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for item in rows.flatten() {
                pg.execute(
                    "INSERT INTO hd_specs (id, project_id, title, scope, acceptance_criteria_json, workspace_path, verify_cmd, branch, depends_on_json, status, last_verified_at, created_at, updated_at)
                     VALUES ($1,NULL,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) ON CONFLICT DO NOTHING",
                    &[&item.0, &item.1, &item.2, &item.3, &item.4, &item.5, &item.6, &item.7, &item.8, &item.9, &item.10, &item.11],
                )
                .await?;
                migrated += 1;
            }
            let dest_rows = count_pg(pg, "hd_specs").await;
            tables.push(TableMigrationResult {
                source_file: "fleet-specs.db".into(),
                table: "hd_specs".into(),
                source_rows: src_rows,
                migrated_rows: migrated,
                destination_rows: dest_rows,
                ok: dest_rows >= src_rows,
                note: None,
            });
        }
    }

    // 3. orchestrator.sqlite3 -> hd_orch_* (agent roster, custom runners,
    //    teams, pipeline tasks, proposals). The legacy schema stored every
    //    entity as an id/data_json pair; typed columns are re-derived from the
    //    JSON payload (serde defaults cover fields added after the legacy
    //    write). Idempotent (ON CONFLICT DO NOTHING) + row-count verified
    //    (Masterplan §8.1). This is the controlled cutover path — there is no
    //    ongoing dual-write.
    let orch_path = config_dir.join("orchestrator.sqlite3");
    if orch_path.is_file() {
        let conn = open_ro(&orch_path)?;
        for (src, dst) in [
            ("orch_agents", "hd_orch_agents"),
            ("orch_runners", "hd_orch_runners"),
            ("orch_teams", "hd_orch_teams"),
            ("orch_tasks", "hd_orch_tasks"),
            ("orch_proposals", "hd_orch_proposals"),
        ] {
            if !table_exists(&conn, src) {
                continue;
            }
            let src_rows = count_sqlite(&conn, src);
            let mut migrated = 0i64;
            let mut stmt = conn
                .prepare(&format!("SELECT id, data_json FROM {src}"))
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?;
            for item in rows.flatten() {
                let (id, data_json) = item;
                match src {
                    "orch_agents" => {
                        let a: crate::orchestrator::AgentConfig = serde_json::from_str(&data_json)
                            .map_err(|e| format!("agent {id}: {e}"))?;
                        pg.execute(
                            "INSERT INTO hd_orch_agents (id, name, role, model, runner, status, data_json, created_at, updated_at)
                             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
                            &[&a.id, &a.name, &a.role, &a.model, &a.runner, &a.status, &data_json, &a.created_at, &a.updated_at],
                        )
                        .await?;
                    }
                    "orch_runners" => {
                        let r: crate::orchestrator::CustomRunner =
                            serde_json::from_str(&data_json).map_err(|e| format!("runner {id}: {e}"))?;
                        pg.execute(
                            "INSERT INTO hd_orch_runners (id, label, kind, data_json, created_at, updated_at)
                             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
                            &[&r.id, &r.label, &r.kind, &data_json, &r.created_at, &r.updated_at],
                        )
                        .await?;
                    }
                    "orch_teams" => {
                        let t: crate::orchestrator::Team =
                            serde_json::from_str(&data_json).map_err(|e| format!("team {id}: {e}"))?;
                        pg.execute(
                            "INSERT INTO hd_orch_teams (id, name, source, status, data_json, created_at, updated_at)
                             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
                            &[&t.id, &t.name, &t.source, &t.status, &data_json, &t.created_at, &t.updated_at],
                        )
                        .await?;
                    }
                    "orch_tasks" => {
                        let tk: crate::orchestrator::PipelineTask =
                            serde_json::from_str(&data_json).map_err(|e| format!("task {id}: {e}"))?;
                        let depends =
                            serde_json::to_string(&tk.depends_on).unwrap_or_else(|_| "[]".into());
                        let lease = tk.lease_until.map(PgInt);
                        let attempt = PgInt(tk.attempt as i64);
                        let max_attempts = PgInt(tk.max_attempts as i64);
                        let assigned = tk.assigned_agent.as_deref();
                        let reviewer = tk.reviewer_agent.as_deref();
                        let heartbeat = tk.heartbeat_at.as_deref();
                        let idem = tk.idempotency_key.as_deref();
                        let plan = tk.plan_id.as_deref();
                        pg.execute(
                            "INSERT INTO hd_orch_tasks (id, team_id, status, priority, assigned_agent, reviewer_agent, lease_until, heartbeat_at, attempt, max_attempts, idempotency_key, depends_on_json, plan_id, data_json, created_at, updated_at)
                             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) ON CONFLICT DO NOTHING",
                            &[
                                &tk.id,
                                &tk.team_id,
                                &tk.status,
                                &tk.priority,
                                &assigned,
                                &reviewer,
                                &lease,
                                &heartbeat,
                                &attempt,
                                &max_attempts,
                                &idem,
                                &depends,
                                &plan,
                                &data_json,
                                &tk.created_at,
                                &tk.updated_at,
                            ],
                        )
                        .await?;
                    }
                    "orch_proposals" => {
                        let p: crate::orchestrator::RepoProposal =
                            serde_json::from_str(&data_json).map_err(|e| format!("proposal {id}: {e}"))?;
                        let repo_id = p.repo_id.as_deref();
                        pg.execute(
                            "INSERT INTO hd_orch_proposals (id, repo_id, repo_path, status, data_json, created_at, updated_at)
                             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
                            &[&p.id, &repo_id, &p.repo_path, &p.status, &data_json, &p.created_at, &p.updated_at],
                        )
                        .await?;
                    }
                    _ => {}
                }
                migrated += 1;
            }
            let dest_rows = count_pg(pg, dst).await;
            tables.push(TableMigrationResult {
                source_file: "orchestrator.sqlite3".into(),
                table: dst.into(),
                source_rows: src_rows,
                migrated_rows: migrated,
                destination_rows: dest_rows,
                ok: dest_rows >= src_rows,
                note: None,
            });
        }
    }

    // 4. Report presence of legacy telemetry.sqlite3 (inventory-only; no silent drop)
    let tel_path = config_dir.join("telemetry.sqlite3");
    if tel_path.is_file() {
        let conn = open_ro(&tel_path)?;
        let mem_rows = if table_exists(&conn, "local_memory_items") {
            count_sqlite(&conn, "local_memory_items")
        } else {
            0
        };
        tables.push(TableMigrationResult {
            source_file: "telemetry.sqlite3".into(),
            table: "local_memory_items".into(),
            source_rows: mem_rows,
            migrated_rows: 0,
            destination_rows: count_pg(pg, "hd_memories").await,
            ok: mem_rows == 0,
            note: Some(if mem_rows == 0 {
                "0 user memory rows in legacy telemetry.sqlite3".into()
            } else {
                "Manual review required for legacy local_memory_items rows".into()
            }),
        });
    }

    let overall_ok = tables.iter().all(|t| t.ok);
    Ok(MigrationReport {
        started_at,
        finished_at: Utc::now().to_rfc3339(),
        tables,
        overall_ok,
    })
}
