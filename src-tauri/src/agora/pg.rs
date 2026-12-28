//! Agora PostgreSQL Wire v3 adapter & versioned schema migrations (`v001`..`v009`).
//!
//! Compatibility notes verified against `bkg-agora.zig` (Phase 0 Audit):
//! - Agora strips `FOR UPDATE SKIP LOCKED` (`sqlite_compat.zig:1295`).
//!   All job leasing & claim paths MUST use atomic compare-and-swap UPDATEs
//!   checking `rows_affected == 1`.
//! - Agora maps `JSONB` to `TEXT` (`relational.zig:60`). JSON columns are
//!   explicitly modeled as `TEXT` and validated in Rust.
//! - Uses portable SQL types: `TEXT`, `INTEGER`, `REAL`, `BOOLEAN`.

use chrono::Utc;
use std::sync::{Arc, OnceLock};
use tokio::sync::{Mutex, Semaphore};
use tokio_postgres::types::{accepts, to_sql_checked, FromSql, IsNull, ToSql, Type};
use tokio_postgres::{Client, NoTls, Row};

pub type AgoraPgError = String;

/// Portable integer bind/decode wrapper for Agora PostgreSQL Wire v3.
///
/// `bkg-agora.zig/src/pgwire.zig:2200` advertises `INTEGER` columns as `OID_INT4`
/// (23), whereas `COUNT(*)` and standard PostgreSQL servers may use `OID_INT8` (20)
/// or `OID_INT2` (21). `PgInt` adapts seamlessly on both `ToSql` and `FromSql`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PgInt(pub i64);

impl ToSql for PgInt {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut tokio_postgres::types::private::BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match *ty {
            Type::INT4 => (self.0 as i32).to_sql(ty, out),
            Type::INT2 => (self.0 as i16).to_sql(ty, out),
            Type::INT8 => self.0.to_sql(ty, out),
            _ => {
                // `bkg-agora.zig/src/pgwire.zig:9352` returns OID_TEXT (25) for
                // untyped `$N` parameters in ParameterDescription.
                self.0.to_string().to_sql(ty, out)
            }
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::INT4 | Type::INT8 | Type::INT2 | Type::TEXT | Type::VARCHAR | Type::UNKNOWN
        )
    }

    to_sql_checked!();
}

impl<'a> FromSql<'a> for PgInt {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        let v = match *ty {
            Type::INT4 => i32::from_sql(ty, raw)? as i64,
            Type::INT2 => i16::from_sql(ty, raw)? as i64,
            Type::INT8 => i64::from_sql(ty, raw)?,
            _ => {
                let s = std::str::from_utf8(raw)?;
                s.trim().parse::<i64>()?
            }
        };
        Ok(PgInt(v))
    }

    accepts!(INT4, INT8, INT2, TEXT, VARCHAR, UNKNOWN);
}

/// Process-global IO-driver runtime for pooled PG connections. Connection
/// driver tasks must outlive any individual caller runtime — the synchronous
/// bridge in `block_on_agora` uses short-lived runtimes, and spawning the
/// drivers there killed pooled connections with the first caller runtime
/// ("connection closed" on later queries).
///
/// The runtime lives in a `static` (never dropped, so it is never dropped
/// from an async context — which tokio forbids) and is shared by every
/// `AgoraPg` clone via `Arc`. Two workers multiplex all connection I/O.
fn driver_runtime() -> Arc<tokio::runtime::Runtime> {
    static RT: OnceLock<Arc<tokio::runtime::Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("agora pg driver runtime"),
        )
    })
    .clone()
}

#[derive(Clone)]
pub struct AgoraPg {
    url: String,
    idle: Arc<Mutex<Vec<Client>>>,
    permits: Arc<Semaphore>,
    /// Shared process-global IO-driver runtime (see `driver_runtime`).
    driver_rt: Arc<tokio::runtime::Runtime>,
}

pub struct PooledClient<'a> {
    pool: &'a AgoraPg,
    client: Option<Client>,
    _permit: tokio::sync::SemaphorePermit<'a>,
}

impl<'a> std::ops::Deref for PooledClient<'a> {
    type Target = Client;
    fn deref(&self) -> &Self::Target {
        self.client.as_ref().expect("pooled client present")
    }
}

impl<'a> std::ops::DerefMut for PooledClient<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.client.as_mut().expect("pooled client present")
    }
}

impl<'a> Drop for PooledClient<'a> {
    fn drop(&mut self) {
        if let Some(c) = self.client.take() {
            if !c.is_closed() {
                if let Ok(mut idle) = self.pool.idle.try_lock() {
                    idle.push(c);
                }
            }
        }
    }
}

impl<'a> PooledClient<'a> {
    /// Discard the connection without returning it to the idle pool. Used
    /// after a connection-level failure: the socket is dead, so the next
    /// acquire must open a fresh one instead of reusing it.
    pub fn kill(mut self) {
        self.client = None;
    }
}

/// Connection-level failures (server closed the socket, driver task died).
/// These must be distinguished from database errors: a dead connection is
/// discarded and the operation retried on a fresh one; a DB error is real.
fn is_conn_error(e: &tokio_postgres::Error) -> bool {
    let m = e.to_string().to_lowercase();
    m.contains("connection closed")
        || m.contains("error communicating")
        || m.contains("broken pipe")
        || m.contains("connection reset")
        || m.contains("server closed")
}

fn is_conn_error_str(e: &str) -> bool {
    let m = e.to_lowercase();
    m.contains("connection closed")
        || m.contains("error communicating")
        || m.contains("broken pipe")
        || m.contains("connection reset")
        || m.contains("server closed")
}

impl AgoraPg {
    pub async fn connect(url: &str, max_size: usize) -> Result<Self, AgoraPgError> {
        let pool = Self {
            url: url.to_string(),
            idle: Arc::new(Mutex::new(Vec::new())),
            permits: Arc::new(Semaphore::new(max_size.max(1))),
            driver_rt: driver_runtime(),
        };
        // Verify connectivity immediately.
        let c = pool.acquire().await?;
        let _ = c.simple_query("SELECT 1").await.map_err(|e| format!("agora pg ping: {e}"))?;
        drop(c);
        Ok(pool)
    }

    async fn open_one(&self) -> Result<Client, AgoraPgError> {
        let (client, connection) = tokio_postgres::connect(&self.url, NoTls)
            .await
            .map_err(|e| format!("agora pg connect: {e}"))?;
        // Spawn the driver on the dedicated long-lived runtime, never on the
        // caller's (possibly short-lived) runtime — otherwise pooled
        // connections die with the first caller runtime ("connection closed").
        let rt = self.driver_rt.clone();
        rt.spawn(async move {
            if let Err(e) = connection.await {
                eprintln!("[agora-pg] connection error: {e}");
            }
        });
        Ok(client)
    }

    pub async fn acquire(&self) -> Result<PooledClient<'_>, AgoraPgError> {
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| "agora pg pool closed".to_string())?;
        let mut reuse = None;
        {
            let mut idle = self.idle.lock().await;
            while let Some(c) = idle.pop() {
                if !c.is_closed() {
                    reuse = Some(c);
                    break;
                }
            }
        }
        let client = match reuse {
            Some(c) => c,
            None => self.open_one().await?,
        };
        Ok(PooledClient {
            pool: self,
            client: Some(client),
            _permit: permit,
        })
    }

    pub async fn execute(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<u64, AgoraPgError> {
        // Dead-connection retry: the server may drop idle/loaded sockets;
        // discard the dead connection and retry on a fresh one (never surface
        // "connection closed" to callers for a transient socket death).
        for attempt in 0..3u32 {
            let c = self.acquire().await?;
            match c.execute(sql, params).await {
                Ok(n) => return Ok(n),
                Err(e) if is_conn_error(&e) && attempt < 2 => {
                    c.kill();
                    continue;
                }
                Err(e) => {
                    return Err(if let Some(dbe) = e.as_db_error() {
                        format!("agora pg execute [{:?}]: {}", dbe.code(), dbe.message())
                    } else {
                        format!("agora pg execute: {e}")
                    })
                }
            }
        }
        unreachable!("retry loop always returns")
    }

    pub async fn query(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<Row>, AgoraPgError> {
        for attempt in 0..3u32 {
            let c = self.acquire().await?;
            match c.query(sql, params).await {
                Ok(rows) => return Ok(rows),
                Err(e) if is_conn_error(&e) && attempt < 2 => {
                    c.kill();
                    continue;
                }
                Err(e) => return Err(format!("agora pg query: {e}")),
            }
        }
        unreachable!("retry loop always returns")
    }

    pub async fn query_opt(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Option<Row>, AgoraPgError> {
        for attempt in 0..3u32 {
            let c = self.acquire().await?;
            match c.query_opt(sql, params).await {
                Ok(row) => return Ok(row),
                Err(e) if is_conn_error(&e) && attempt < 2 => {
                    c.kill();
                    continue;
                }
                Err(e) => return Err(format!("agora pg query_opt: {e}")),
            }
        }
        unreachable!("retry loop always returns")
    }

    pub async fn batch_execute(&self, sql: &str) -> Result<(), AgoraPgError> {
        for attempt in 0..3u32 {
            let c = self.acquire().await?;
            match c.batch_execute(sql).await {
                Ok(()) => return Ok(()),
                Err(e) if is_conn_error(&e) && attempt < 2 => {
                    c.kill();
                    continue;
                }
                Err(e) => return Err(format!("agora pg batch_execute: {e}")),
            }
        }
        unreachable!("retry loop always returns")
    }

    pub async fn health_check(&self) -> Result<i64, AgoraPgError> {
        let c = self.acquire().await?;
        let _ = c
            .simple_query("SELECT 1")
            .await
            .map_err(|e| format!("agora pg health: {e}"))?;
        let rows = c
            .query("SELECT version FROM hd_schema_migrations ORDER BY version DESC LIMIT 1", &[])
            .await
            .unwrap_or_default();
        Ok(rows.first().map(|r| r.get::<_, PgInt>(0).0).unwrap_or(0))
    }

    /// Run all versioned idempotent schema migrations (`v001`..`v009`).
    pub async fn run_migrations(&self) -> Result<Vec<i64>, AgoraPgError> {
        self.batch_execute(
            "CREATE TABLE IF NOT EXISTS hd_schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL
            );",
        )
        .await?;

        let applied_rows = self
            .query("SELECT version FROM hd_schema_migrations", &[])
            .await
            .unwrap_or_default();
        let applied: std::collections::HashSet<i64> = applied_rows
            .into_iter()
            .map(|r| r.get::<_, PgInt>(0).0)
            .collect();

        let mut newly_applied = Vec::new();
        for (version, name, ddl) in MIGRATIONS {
            if applied.contains(version) {
                continue;
            }
            for stmt in ddl.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                self.batch_execute(stmt)
                    .await
                    .map_err(|e| format!("migration v{version:03} ({name}) failed on [{stmt}]: {e}"))?;
            }
            let now = Utc::now().to_rfc3339();
            let ver = PgInt(*version);
            self.execute(
                "INSERT INTO hd_schema_migrations (version, name, applied_at) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                &[&ver, name, &now],
            )
            .await?;
            newly_applied.push(*version);
        }

        // Ensure singleton rows exist idempotently.
        let _ = self
            .execute(
                "INSERT INTO hd_event_seq (id, next_seq) VALUES (1, 1) ON CONFLICT DO NOTHING",
                &[],
            )
            .await;

        Ok(newly_applied)
    }

    /// Allocate the next monotonic event sequence number atomically, with
    /// dead-connection retry (the server may drop sockets under load).
    pub async fn next_event_seq(&self) -> Result<i64, AgoraPgError> {
        for conn_attempt in 0..3u32 {
            match self.next_event_seq_cas().await {
                Ok(seq) => return Ok(seq),
                Err(e) if is_conn_error_str(&e) && conn_attempt < 2 => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!("retry loop always returns")
    }

    /// CAS per ADR-001: the swap UPDATE must report `rows_affected == 1`;
    /// on contention (a concurrent allocator won the swap) roll back and
    /// retry with a fresh read — never hand out a duplicate seq.
    async fn next_event_seq_cas(&self) -> Result<i64, AgoraPgError> {
        for attempt in 0..32u32 {
            let mut c = self.acquire().await?;
            let tx = c
                .transaction()
                .await
                .map_err(|e| format!("agora pg tx start: {e}"))?;
            let row = tx
                .query_opt("SELECT next_seq FROM hd_event_seq WHERE id = 1", &[])
                .await
                .map_err(|e| format!("agora pg seq read: {e}"))?;
            let Some(r) = row else {
                // First allocation ever: initialise the singleton (idempotent
                // under concurrent initialisers).
                let inserted = tx
                    .execute(
                        "INSERT INTO hd_event_seq (id, next_seq) VALUES (1, 2) ON CONFLICT DO NOTHING",
                        &[],
                    )
                    .await
                    .map_err(|e| format!("agora pg seq init: {e}"))?;
                if inserted == 1 {
                    tx.commit()
                        .await
                        .map_err(|e| format!("agora pg seq commit: {e}"))?;
                    return Ok(1);
                }
                let _ = tx.rollback().await;
                continue;
            };
            let current: i64 = r.get::<_, PgInt>(0).0;
            let next = PgInt(current + 1);
            let cur_p = PgInt(current);
            let updated = tx
                .execute(
                    "UPDATE hd_event_seq SET next_seq = $1 WHERE id = 1 AND next_seq = $2",
                    &[&next, &cur_p],
                )
                .await
                .map_err(|e| format!("agora pg seq update: {e}"))?;
            if updated == 1 {
                tx.commit()
                    .await
                    .map_err(|e| format!("agora pg seq commit: {e}"))?;
                return Ok(current);
            }
            // CAS lost to a concurrent allocator — rollback and retry fresh.
            let _ = tx.rollback().await;
            if attempt == 31 {
                return Err("agora pg seq contention: 32 CAS retries exhausted".into());
            }
        }
        Err("agora pg seq: unreachable contention state".into())
    }
}

/// Versioned idempotent schema migrations (`v001`..`v009`) in strict portable SQL.
pub const MIGRATIONS: &[(i64, &str, &str)] = &[
    (
        1,
        "identity_and_audit",
        r#"
CREATE TABLE IF NOT EXISTS hd_users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL,
    scopes_json TEXT NOT NULL,
    project_ids_json TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_sessions (
    token_hash TEXT PRIMARY KEY,
    principal_id TEXT NOT NULL,
    email TEXT,
    role TEXT NOT NULL,
    scopes_json TEXT NOT NULL,
    project_ids_json TEXT NOT NULL,
    read_only INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_agent_credentials (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL,
    label TEXT NOT NULL,
    key_prefix TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    role TEXT NOT NULL,
    scopes_json TEXT NOT NULL,
    project_ids_json TEXT NOT NULL,
    read_only INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER,
    revoked_at TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT
);
CREATE TABLE IF NOT EXISTS hd_email_challenges (
    token_hash TEXT PRIMARY KEY,
    email TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    consumed_at TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_audit_log (
    id TEXT PRIMARY KEY,
    actor_id TEXT NOT NULL,
    actor_kind TEXT NOT NULL,
    action TEXT NOT NULL,
    resource TEXT NOT NULL,
    project_id TEXT,
    allowed INTEGER NOT NULL,
    detail TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_idempotency_keys (
    idem_key TEXT PRIMARY KEY,
    actor_id TEXT NOT NULL,
    route TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    status_code INTEGER NOT NULL,
    response_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    ),
    (
        2,
        "events_and_outbox",
        r#"
CREATE TABLE IF NOT EXISTS hd_event_seq (
    id INTEGER PRIMARY KEY,
    next_seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_events (
    seq INTEGER PRIMARY KEY,
    event_id TEXT NOT NULL UNIQUE,
    stream TEXT NOT NULL,
    event_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    project_id TEXT,
    payload_version INTEGER NOT NULL DEFAULT 1,
    payload_json TEXT NOT NULL,
    tx_ref TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_hd_events_stream_seq ON hd_events (stream, seq);
"#,
    ),
    (
        3,
        "workspace_pods_approvals_specs",
        r#"
CREATE TABLE IF NOT EXISTS hd_projects (
    id TEXT PRIMARY KEY,
    key_prefix TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_issue_sequences (
    project_id TEXT PRIMARY KEY,
    next_seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_issues (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    issue_key TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    status TEXT NOT NULL,
    priority TEXT NOT NULL,
    issue_type TEXT NOT NULL,
    assignee TEXT,
    parent_id TEXT,
    cycle_id TEXT,
    initiative_id TEXT,
    labels_json TEXT NOT NULL,
    custom_fields_json TEXT NOT NULL,
    worklog_minutes INTEGER NOT NULL DEFAULT 0,
    sandbox_mode TEXT NOT NULL,
    due_date TEXT,
    position INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_issue_subtasks (
    id TEXT PRIMARY KEY,
    issue_id TEXT NOT NULL,
    title TEXT NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    position INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_issue_links (
    id TEXT PRIMARY KEY,
    from_issue_id TEXT NOT NULL,
    to_issue_id TEXT NOT NULL,
    link_type TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_labels (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    group_name TEXT NOT NULL,
    color TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_cycles (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    goal TEXT NOT NULL,
    status TEXT NOT NULL,
    starts_at TEXT,
    ends_at TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_initiatives (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_saved_views (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    name TEXT NOT NULL,
    view_mode TEXT NOT NULL,
    filter_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_templates (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    prompt_template TEXT NOT NULL,
    default_labels_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_pods (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    name TEXT NOT NULL,
    topic TEXT NOT NULL,
    members_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_pod_messages (
    id TEXT PRIMARY KEY,
    pod_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    mentions_json TEXT NOT NULL,
    card_kind TEXT,
    claimed_by TEXT,
    claimed_at TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_approvals (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    action TEXT NOT NULL,
    params_json TEXT NOT NULL,
    params_sha256 TEXT NOT NULL,
    target TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    risk_level TEXT NOT NULL,
    status TEXT NOT NULL,
    decided_by TEXT,
    decided_at TEXT,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_specs (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    title TEXT NOT NULL,
    scope TEXT NOT NULL,
    acceptance_criteria_json TEXT NOT NULL,
    workspace_path TEXT NOT NULL,
    verify_cmd TEXT NOT NULL,
    branch TEXT,
    depends_on_json TEXT NOT NULL,
    status TEXT NOT NULL,
    last_verified_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_spec_runs (
    id TEXT PRIMARY KEY,
    spec_id TEXT NOT NULL,
    exit_code INTEGER NOT NULL,
    passed INTEGER NOT NULL,
    output_tail TEXT NOT NULL,
    git_branch TEXT,
    git_head TEXT,
    git_dirty INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    ),
    (
        4,
        "execution_runner_workflows",
        r#"
CREATE TABLE IF NOT EXISTS hd_jobs (
    id TEXT PRIMARY KEY,
    idempotency_key TEXT UNIQUE,
    project_id TEXT,
    queue TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0,
    job_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL,
    owner TEXT,
    lease_until INTEGER,
    heartbeat_at TEXT,
    attempt INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 3,
    timeout_secs INTEGER NOT NULL DEFAULT 300,
    result_ref TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_job_attempts (
    id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    attempt_num INTEGER NOT NULL,
    worker_id TEXT NOT NULL,
    status TEXT NOT NULL,
    exit_code INTEGER,
    log_tail TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT
);
CREATE TABLE IF NOT EXISTS hd_job_checkpoints (
    id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    step_key TEXT NOT NULL,
    state_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_plugins (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    kind TEXT NOT NULL,
    entrypoint TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    reloads INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_workflows (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    steps_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_schedules (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    name TEXT NOT NULL,
    cron_expr TEXT NOT NULL,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_run_at TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_webhooks (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    events_json TEXT NOT NULL,
    secret_hash TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_webhook_deliveries (
    id TEXT PRIMARY KEY,
    webhook_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    status_code INTEGER,
    attempt INTEGER NOT NULL DEFAULT 1,
    success INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_notifications (
    id TEXT PRIMARY KEY,
    recipient TEXT NOT NULL,
    channel TEXT NOT NULL,
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL,
    read_at TEXT,
    created_at TEXT NOT NULL
);
"#,
    ),
    (
        5,
        "memory_and_brain",
        r#"
CREATE TABLE IF NOT EXISTS hd_memories (
    id TEXT PRIMARY KEY,
    memory_type TEXT NOT NULL,
    partition TEXT NOT NULL,
    user_id TEXT,
    project_id TEXT,
    agent_id TEXT,
    content TEXT NOT NULL,
    source TEXT NOT NULL,
    tags_json TEXT NOT NULL,
    strength REAL NOT NULL DEFAULT 1.0,
    half_life_days REAL NOT NULL DEFAULT 30.0,
    pinned INTEGER NOT NULL DEFAULT 0,
    recall_count INTEGER NOT NULL DEFAULT 0,
    good_count INTEGER NOT NULL DEFAULT 0,
    bad_count INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    superseded_by TEXT,
    last_recalled_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_memory_edges (
    id TEXT PRIMARY KEY,
    from_id TEXT NOT NULL,
    to_id TEXT NOT NULL,
    edge_kind TEXT NOT NULL,
    weight REAL NOT NULL DEFAULT 1.0,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_memory_outcomes (
    id TEXT PRIMARY KEY,
    memory_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    good INTEGER NOT NULL,
    note TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_questions (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    question TEXT NOT NULL,
    answer TEXT,
    status TEXT NOT NULL,
    asked_by TEXT NOT NULL,
    answered_by TEXT,
    created_at TEXT NOT NULL,
    answered_at TEXT
);
CREATE TABLE IF NOT EXISTS hd_standing_practices (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    rule_text TEXT NOT NULL,
    context_hint TEXT NOT NULL,
    provenance TEXT NOT NULL,
    applied_count INTEGER NOT NULL DEFAULT 0,
    confirmed INTEGER NOT NULL DEFAULT 0,
    rejected INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_canonical_facts (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    fact_key TEXT NOT NULL,
    fact_value TEXT NOT NULL,
    source TEXT NOT NULL,
    supersedes_id TEXT,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    ),
    (
        6,
        "knowledge_and_versioning",
        r#"
CREATE TABLE IF NOT EXISTS hd_notebooks (
    id TEXT PRIMARY KEY,
    project_id TEXT,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_vault_docs (
    id TEXT PRIMARY KEY,
    notebook_id TEXT,
    partition TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    tags_json TEXT NOT NULL,
    read_if TEXT,
    body TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    source TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_vault_branches (
    name TEXT PRIMARY KEY,
    head_commit_id TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_vault_commits (
    id TEXT PRIMARY KEY,
    parent_id TEXT,
    merge_parent_id TEXT,
    branch TEXT NOT NULL,
    message TEXT NOT NULL,
    author TEXT NOT NULL,
    tree_hash TEXT NOT NULL,
    snapshot_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_vault_tags (
    name TEXT PRIMARY KEY,
    commit_id TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_vault_conflicts (
    id TEXT PRIMARY KEY,
    branch_ours TEXT NOT NULL,
    branch_theirs TEXT NOT NULL,
    doc_key TEXT NOT NULL,
    base_content TEXT,
    ours_content TEXT,
    theirs_content TEXT,
    resolution TEXT,
    resolved_by TEXT,
    resolved_at TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_blobs (
    id TEXT PRIMARY KEY,
    bucket TEXT NOT NULL,
    object_key TEXT NOT NULL UNIQUE,
    owner_scope TEXT NOT NULL,
    project_id TEXT,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    status TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    ),
    (
        7,
        "codeintel_and_aoci",
        r#"
CREATE TABLE IF NOT EXISTS hd_code_repos (
    id TEXT PRIMARY KEY,
    repo_path TEXT NOT NULL UNIQUE,
    commit_sha TEXT,
    files_count INTEGER NOT NULL DEFAULT 0,
    symbols_count INTEGER NOT NULL DEFAULT 0,
    edges_count INTEGER NOT NULL DEFAULT 0,
    last_indexed_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_code_nodes (
    id TEXT PRIMARY KEY,
    repo_path TEXT NOT NULL,
    file_path TEXT NOT NULL,
    symbol TEXT NOT NULL,
    kind TEXT NOT NULL,
    signature TEXT NOT NULL,
    line INTEGER NOT NULL,
    file_hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_code_edges (
    id TEXT PRIMARY KEY,
    repo_path TEXT NOT NULL,
    from_id TEXT NOT NULL,
    to_name TEXT NOT NULL,
    edge_kind TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_code_memories (
    id TEXT PRIMARY KEY,
    repo_path TEXT NOT NULL,
    file_path TEXT NOT NULL,
    symbol TEXT,
    line INTEGER NOT NULL,
    commit_sha TEXT,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    anchor_hash TEXT NOT NULL,
    status TEXT NOT NULL,
    stale_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_aoci_snapshots (
    id TEXT PRIMARY KEY,
    repo_path TEXT NOT NULL,
    aoci_txt TEXT NOT NULL,
    aoci_meta_txt TEXT NOT NULL,
    aoci_code_txt TEXT NOT NULL,
    aoci_database_txt TEXT NOT NULL,
    valid INTEGER NOT NULL,
    issues_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    ),
    (
        8,
        "skillcorpus",
        r#"
CREATE TABLE IF NOT EXISTS hd_skill_sources (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    location TEXT NOT NULL,
    license_hint TEXT,
    source_prior REAL NOT NULL DEFAULT 0.8,
    trust_green INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_synced_at TEXT,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS hd_skills (
    skill_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    body TEXT NOT NULL,
    frontmatter_json TEXT NOT NULL,
    source TEXT NOT NULL,
    source_url TEXT,
    source_path TEXT,
    license TEXT NOT NULL,
    license_tier TEXT NOT NULL,
    category TEXT NOT NULL,
    tags_json TEXT NOT NULL,
    quality_score REAL NOT NULL,
    utility_score INTEGER NOT NULL,
    robustness_score INTEGER NOT NULL,
    safety_score INTEGER NOT NULL,
    safety_flags_json TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    body_tokens INTEGER NOT NULL,
    has_scripts INTEGER NOT NULL DEFAULT 0,
    has_references INTEGER NOT NULL DEFAULT 0,
    active INTEGER NOT NULL DEFAULT 1,
    quarantined INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    superseded_by TEXT,
    rule_version TEXT NOT NULL,
    reviewer TEXT,
    reviewed_at TEXT,
    added_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_skill_blocked_patterns (
    name TEXT PRIMARY KEY,
    pattern TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_skill_usage (
    id TEXT PRIMARY KEY,
    skill_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    task TEXT NOT NULL,
    outcome_good INTEGER,
    latency_ms INTEGER,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_skill_runs (
    run_id TEXT PRIMARY KEY,
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL,
    ingested INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    safety_blocked INTEGER NOT NULL,
    license_gated INTEGER NOT NULL,
    dedup_merged INTEGER NOT NULL,
    active_total INTEGER NOT NULL,
    errors_json TEXT NOT NULL
);
"#,
    ),
    (
        9,
        "orchestrator_workflow_domain",
        r#"
CREATE TABLE IF NOT EXISTS hd_orch_agents (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    model TEXT NOT NULL,
    runner TEXT NOT NULL,
    status TEXT NOT NULL,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_orch_runners (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    kind TEXT NOT NULL,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_orch_teams (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    source TEXT NOT NULL,
    status TEXT NOT NULL,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_orch_tasks (
    id TEXT PRIMARY KEY,
    team_id TEXT NOT NULL,
    status TEXT NOT NULL,
    priority TEXT NOT NULL,
    assigned_agent TEXT,
    reviewer_agent TEXT,
    lease_until INTEGER,
    heartbeat_at TEXT,
    attempt INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 3,
    idempotency_key TEXT UNIQUE,
    depends_on_json TEXT NOT NULL DEFAULT '[]',
    plan_id TEXT,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_hd_orch_tasks_team ON hd_orch_tasks (team_id, status);
CREATE TABLE IF NOT EXISTS hd_orch_proposals (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    repo_path TEXT NOT NULL,
    status TEXT NOT NULL,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_proposal_revisions (
    id TEXT PRIMARY KEY,
    proposal_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    data_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_repos (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    url TEXT,
    local_path TEXT NOT NULL,
    branch TEXT,
    commit_sha TEXT,
    status TEXT NOT NULL,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_plans (
    id TEXT PRIMARY KEY,
    repo_id TEXT,
    team_id TEXT,
    status TEXT NOT NULL,
    current_version INTEGER NOT NULL DEFAULT 0,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hd_plan_versions (
    id TEXT PRIMARY KEY,
    plan_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    plan_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    note TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#,
    ),
];
