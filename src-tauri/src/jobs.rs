//! Persistent Agora PostgreSQL Job Queue (Masterplan v2 §0.1, §5.3 & Phase 5).
//!
//! Uses **atomic compare-and-swap** claiming instead of `FOR UPDATE SKIP LOCKED`
//! because `bkg-agora.zig/src/sqlite_compat.zig:1295` strips locking clauses.
//! Supports: idempotent enqueue, priority ordering, lease expiration & reclaim,
//! heartbeats, attempt tracking, checkpoints, and retry -> dead-letter transitions.

use crate::agora::{AgoraPg, PgInt};
use crate::events;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub idempotency_key: Option<String>,
    pub project_id: Option<String>,
    pub queue: String,
    pub priority: i64,
    pub job_type: String,
    pub payload: Value,
    pub status: String, // queued | running | succeeded | failed | dead_letter
    pub owner: Option<String>,
    pub lease_until: Option<i64>,
    pub heartbeat_at: Option<String>,
    pub attempt: i64,
    pub max_attempts: i64,
    pub timeout_secs: i64,
    pub result_ref: Option<String>,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct EnqueueJobInput {
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default = "default_queue")]
    pub queue: String,
    #[serde(default)]
    pub priority: i64,
    pub job_type: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: i64,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: i64,
}

fn default_queue() -> String {
    "default".into()
}
fn default_max_attempts() -> i64 {
    3
}
fn default_timeout_secs() -> i64 {
    300
}

fn row_to_job(r: &tokio_postgres::Row) -> JobRecord {
    JobRecord {
        id: r.get(0),
        idempotency_key: r.get(1),
        project_id: r.get(2),
        queue: r.get(3),
        priority: r.get::<_, PgInt>(4).0,
        job_type: r.get(5),
        payload: serde_json::from_str(&r.get::<_, String>(6)).unwrap_or(Value::Null),
        status: r.get(7),
        owner: r.get(8),
        lease_until: r.get::<_, Option<PgInt>>(9).map(|p| p.0),
        heartbeat_at: r.get(10),
        attempt: r.get::<_, PgInt>(11).0,
        max_attempts: r.get::<_, PgInt>(12).0,
        timeout_secs: r.get::<_, PgInt>(13).0,
        result_ref: r.get(14),
        last_error: r.get(15),
        created_at: r.get(16),
        updated_at: r.get(17),
    }
}

pub async fn enqueue_job(
    pg: &AgoraPg,
    actor_id: &str,
    input: EnqueueJobInput,
) -> Result<JobRecord, String> {
    if let Some(ref idem) = input.idempotency_key {
        if let Some(existing) = pg
            .query_opt(
                "SELECT id, idempotency_key, project_id, queue, priority, job_type, payload_json, status, owner, lease_until, heartbeat_at, attempt, max_attempts, timeout_secs, result_ref, last_error, created_at, updated_at
                 FROM hd_jobs WHERE idempotency_key = $1",
                &[idem],
            )
            .await?
        {
            return Ok(row_to_job(&existing));
        }
    }

    let id = format!("job_{}", uuid::Uuid::new_v4().simple());
    let now = Utc::now().to_rfc3339();
    let payload_json = serde_json::to_string(&input.payload).unwrap_or_else(|_| "{}".into());
    let max_attempts = input.max_attempts.clamp(1, 10);
    let timeout_secs = input.timeout_secs.clamp(5, 86400);

    let prio_p = PgInt(input.priority);
    let max_att_p = PgInt(max_attempts);
    let timeout_p = PgInt(timeout_secs);
    pg.execute(
        "INSERT INTO hd_jobs (id, idempotency_key, project_id, queue, priority, job_type, payload_json, status, owner, lease_until, heartbeat_at, attempt, max_attempts, timeout_secs, result_ref, last_error, created_at, updated_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,'queued',NULL,NULL,NULL,0,$8,$9,NULL,NULL,$10,$11)",
        &[
            &id,
            &input.idempotency_key,
            &input.project_id,
            &input.queue,
            &prio_p,
            &input.job_type,
            &payload_json,
            &max_att_p,
            &timeout_p,
            &now,
            &now,
        ],
    )
    .await?;

    let _ = events::append_event(
        pg,
        "jobs",
        "job.queued",
        actor_id,
        input.project_id.as_deref(),
        json!({ "job_id": id, "queue": input.queue, "job_type": input.job_type }),
    )
    .await;

    Ok(JobRecord {
        id,
        idempotency_key: input.idempotency_key,
        project_id: input.project_id,
        queue: input.queue,
        priority: input.priority,
        job_type: input.job_type,
        payload: input.payload,
        status: "queued".into(),
        owner: None,
        lease_until: None,
        heartbeat_at: None,
        attempt: 0,
        max_attempts,
        timeout_secs,
        result_ref: None,
        last_error: None,
        created_at: now.clone(),
        updated_at: now,
    })
}

/// Atomically claim the highest-priority queued job OR an expired-lease running job.
/// Safe under concurrent workers without `FOR UPDATE SKIP LOCKED`.
pub async fn claim_next_job(
    pg: &AgoraPg,
    queue: &str,
    worker_id: &str,
    lease_secs: i64,
) -> Result<Option<JobRecord>, String> {
    let now_ts = Utc::now().timestamp();
    let now_rfc = Utc::now().to_rfc3339();
    let lease_until = now_ts + lease_secs.clamp(5, 3600);
    let now_p = PgInt(now_ts);
    let lease_p = PgInt(lease_until);

    for _ in 0..8 {
        let candidates = pg
            .query(
                "SELECT id, status, attempt FROM hd_jobs
                 WHERE queue = $1 AND (status = 'queued' OR (status = 'running' AND lease_until < $2))
                 ORDER BY priority DESC, created_at ASC LIMIT 5",
                &[&queue, &now_p],
            )
            .await?;
        if candidates.is_empty() {
            return Ok(None);
        }
        for cand in candidates {
            let id: String = cand.get(0);
            let old_status: String = cand.get(1);
            let old_attempt: i64 = cand.get::<_, PgInt>(2).0;
            let new_attempt = old_attempt + 1;
            let old_att_p = PgInt(old_attempt);
            let new_att_p = PgInt(new_attempt);

            let updated = if old_status == "queued" {
                pg.execute(
                    "UPDATE hd_jobs SET status = 'running', owner = $1, lease_until = $2, heartbeat_at = $3, attempt = $4, updated_at = $5
                     WHERE id = $6 AND status = 'queued' AND attempt = $7",
                    &[&worker_id, &lease_p, &now_rfc, &new_att_p, &now_rfc, &id, &old_att_p],
                )
                .await?
            } else {
                pg.execute(
                    "UPDATE hd_jobs SET status = 'running', owner = $1, lease_until = $2, heartbeat_at = $3, attempt = $4, updated_at = $5
                     WHERE id = $6 AND status = 'running' AND lease_until < $7 AND attempt = $8",
                    &[&worker_id, &lease_p, &now_rfc, &new_att_p, &now_rfc, &id, &now_p, &old_att_p],
                )
                .await?
            };

            if updated == 1 {
                let att_id = format!("att_{}", uuid::Uuid::new_v4().simple());
                let _ = pg
                    .execute(
                        "INSERT INTO hd_job_attempts (id, job_id, attempt_num, worker_id, status, exit_code, log_tail, started_at, finished_at)
                         VALUES ($1,$2,$3,$4,'running',NULL,'',$5,NULL)",
                        &[&att_id, &id, &new_att_p, &worker_id, &now_rfc],
                    )
                    .await;
                if let Some(row) = pg
                    .query_opt(
                        "SELECT id, idempotency_key, project_id, queue, priority, job_type, payload_json, status, owner, lease_until, heartbeat_at, attempt, max_attempts, timeout_secs, result_ref, last_error, created_at, updated_at
                         FROM hd_jobs WHERE id = $1",
                        &[&id],
                    )
                    .await?
                {
                    let job = row_to_job(&row);
                    let _ = events::append_event(
                        pg,
                        "jobs",
                        "job.claimed",
                        worker_id,
                        job.project_id.as_deref(),
                        json!({ "job_id": job.id, "attempt": new_attempt, "lease_until": lease_until }),
                    )
                    .await;
                    return Ok(Some(job));
                }
            }
        }
    }
    Ok(None)
}

pub async fn heartbeat_job(
    pg: &AgoraPg,
    job_id: &str,
    worker_id: &str,
    lease_secs: i64,
) -> Result<bool, String> {
    let now_rfc = Utc::now().to_rfc3339();
    let lease_until = PgInt(Utc::now().timestamp() + lease_secs.clamp(5, 3600));
    let n = pg
        .execute(
            "UPDATE hd_jobs SET lease_until = $1, heartbeat_at = $2, updated_at = $3
             WHERE id = $4 AND status = 'running' AND owner = $5",
            &[&lease_until, &now_rfc, &now_rfc, &job_id, &worker_id],
        )
        .await?;
    Ok(n == 1)
}

pub async fn save_checkpoint(
    pg: &AgoraPg,
    job_id: &str,
    step_key: &str,
    state: Value,
) -> Result<(), String> {
    let id = format!("chk_{}", uuid::Uuid::new_v4().simple());
    let now = Utc::now().to_rfc3339();
    let json_s = serde_json::to_string(&state).unwrap_or_else(|_| "{}".into());
    pg.execute(
        "INSERT INTO hd_job_checkpoints (id, job_id, step_key, state_json, created_at)
         VALUES ($1,$2,$3,$4,$5)",
        &[&id, &job_id, &step_key, &json_s, &now],
    )
    .await?;
    Ok(())
}

pub async fn complete_job(
    pg: &AgoraPg,
    job_id: &str,
    worker_id: &str,
    result_ref: Option<&str>,
) -> Result<bool, String> {
    let now = Utc::now().to_rfc3339();
    let n = pg
        .execute(
            "UPDATE hd_jobs SET status = 'succeeded', lease_until = NULL, result_ref = $1, updated_at = $2
             WHERE id = $3 AND status = 'running' AND owner = $4",
            &[&result_ref, &now, &job_id, &worker_id],
        )
        .await?;
    if n == 1 {
        let _ = events::append_event(
            pg,
            "jobs",
            "job.succeeded",
            worker_id,
            None,
            json!({ "job_id": job_id, "result_ref": result_ref }),
        )
        .await;
    }
    Ok(n == 1)
}

pub async fn fail_job(
    pg: &AgoraPg,
    job_id: &str,
    worker_id: &str,
    error: &str,
) -> Result<String, String> {
    let row = pg
        .query_opt(
            "SELECT attempt, max_attempts, project_id FROM hd_jobs WHERE id = $1",
            &[&job_id],
        )
        .await?
        .ok_or_else(|| "Job not found".to_string())?;
    let attempt: i64 = row.get::<_, PgInt>(0).0;
    let max_attempts: i64 = row.get::<_, PgInt>(1).0;
    let project_id: Option<String> = row.get(2);
    let next_status = if attempt < max_attempts {
        "queued"
    } else {
        "dead_letter"
    };
    let now = Utc::now().to_rfc3339();
    let safe_err: String = error.chars().take(1000).collect();

    pg.execute(
        "UPDATE hd_jobs SET status = $1, owner = NULL, lease_until = NULL, last_error = $2, updated_at = $3
         WHERE id = $4 AND status = 'running' AND owner = $5",
        &[&next_status, &safe_err, &now, &job_id, &worker_id],
    )
    .await?;

    let _ = events::append_event(
        pg,
        "jobs",
        if next_status == "queued" { "job.retrying" } else { "job.dead_letter" },
        worker_id,
        project_id.as_deref(),
        json!({ "job_id": job_id, "attempt": attempt, "error": safe_err }),
    )
    .await;
    Ok(next_status.into())
}

pub async fn list_jobs(pg: &AgoraPg, queue: Option<&str>, limit: i64) -> Result<Vec<JobRecord>, String> {
    let lim = PgInt(limit.clamp(1, 200));
    let rows = match queue {
        Some(q) => {
            pg.query(
                "SELECT id, idempotency_key, project_id, queue, priority, job_type, payload_json, status, owner, lease_until, heartbeat_at, attempt, max_attempts, timeout_secs, result_ref, last_error, created_at, updated_at
                 FROM hd_jobs WHERE queue = $1 ORDER BY created_at DESC LIMIT $2",
                &[&q, &lim],
            )
            .await?
        }
        None => {
            pg.query(
                "SELECT id, idempotency_key, project_id, queue, priority, job_type, payload_json, status, owner, lease_until, heartbeat_at, attempt, max_attempts, timeout_secs, result_ref, last_error, created_at, updated_at
                 FROM hd_jobs ORDER BY created_at DESC LIMIT $1",
                &[&lim],
            )
            .await?
        }
    };
    Ok(rows.iter().map(row_to_job).collect())
}
