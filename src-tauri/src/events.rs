//! Durable Event Log, Transactional Outbox & Cursor-Based SSE Replay.
//!
//! Masterplan v2 §0.1 & §5.3:
//! - Events are persisted in Agora PG `hd_events` with strictly monotonic `seq`.
//! - SSE is a transport, never the storage.
//! - Outbox poller distributes newly committed events across processes.
//! - Reconnects replay from `Last-Event-ID` / `?after_seq=` filtered by `Principal`.

use crate::agora::{AgoraHub, AgoraPg, PgInt};
use crate::auth::Principal;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::broadcast;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DurableEvent {
    pub seq: i64,
    pub event_id: String,
    pub stream: String,
    pub event_type: String,
    pub actor_id: String,
    pub project_id: Option<String>,
    pub payload_version: i64,
    pub payload: Value,
    pub tx_ref: Option<String>,
    pub created_at: String,
}

static EVENT_TX: OnceLock<broadcast::Sender<DurableEvent>> = OnceLock::new();
static LAST_SEEN_SEQ: AtomicI64 = AtomicI64::new(0);

fn sender() -> &'static broadcast::Sender<DurableEvent> {
    EVENT_TX.get_or_init(|| {
        let (tx, _) = broadcast::channel(512);
        tx
    })
}

pub fn subscribe() -> broadcast::Receiver<DurableEvent> {
    sender().subscribe()
}

pub fn latest_seq_cached() -> i64 {
    LAST_SEEN_SEQ.load(Ordering::Relaxed)
}

/// Append a durable event into `hd_events` and broadcast it after commit.
pub async fn append_event(
    pg: &AgoraPg,
    stream: &str,
    event_type: &str,
    actor_id: &str,
    project_id: Option<&str>,
    payload: Value,
) -> Result<DurableEvent, String> {
    let seq = pg.next_event_seq().await?;
    let c = pg.acquire().await?;
    let ev = insert_event_row(&c, seq, stream, event_type, actor_id, project_id, payload).await?;
    drop(c);
    broadcast_event(&ev);
    Ok(ev)
}

/// Insert an event row with a pre-allocated sequence number on a pooled
/// client (autocommit). Mirrors `append_event` for callers that allocate the
/// sequence separately.
pub async fn insert_event_row(
    client: &tokio_postgres::Client,
    seq: i64,
    stream: &str,
    event_type: &str,
    actor_id: &str,
    project_id: Option<&str>,
    payload: Value,
) -> Result<DurableEvent, String> {
    let event_id = format!("evt_{}", uuid::Uuid::new_v4().simple());
    let payload_json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let proj = project_id.map(String::from);
    let tx_ref = format!("tx_{}", uuid::Uuid::new_v4().simple());
    let seq_p = PgInt(seq);

    client
        .execute(
            "INSERT INTO hd_events (seq, event_id, stream, event_type, actor_id, project_id, payload_version, payload_json, tx_ref, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,1,$7,$8,$9)",
            &[&seq_p, &event_id, &stream, &event_type, &actor_id, &proj, &payload_json, &tx_ref, &now],
        )
        .await
        .map_err(|e| format!("agora pg event insert: {e}"))?;

    Ok(DurableEvent {
        seq,
        event_id,
        stream: stream.into(),
        event_type: event_type.into(),
        actor_id: actor_id.into(),
        project_id: proj,
        payload_version: 1,
        payload,
        tx_ref: Some(tx_ref),
        created_at: now,
    })
}

/// Transactional variant: inserts the event row inside a caller-owned
/// transaction so the business state change and its event commit atomically
/// (Masterplan v2 §0.1: Geschäftsänderung und Outbox in derselben Transaktion).
/// Broadcast only after the caller commits.
pub async fn insert_event_row_tx(
    tx: &tokio_postgres::Transaction<'_>,
    seq: i64,
    stream: &str,
    event_type: &str,
    actor_id: &str,
    project_id: Option<&str>,
    payload: Value,
) -> Result<DurableEvent, String> {
    let event_id = format!("evt_{}", uuid::Uuid::new_v4().simple());
    let payload_json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let proj = project_id.map(String::from);
    let tx_ref = format!("tx_{}", uuid::Uuid::new_v4().simple());
    let seq_p = PgInt(seq);

    tx.execute(
        "INSERT INTO hd_events (seq, event_id, stream, event_type, actor_id, project_id, payload_version, payload_json, tx_ref, created_at)
         VALUES ($1,$2,$3,$4,$5,$6,1,$7,$8,$9)",
        &[&seq_p, &event_id, &stream, &event_type, &actor_id, &proj, &payload_json, &tx_ref, &now],
    )
    .await
    .map_err(|e| format!("agora pg event insert (tx): {e}"))?;

    Ok(DurableEvent {
        seq,
        event_id,
        stream: stream.into(),
        event_type: event_type.into(),
        actor_id: actor_id.into(),
        project_id: proj,
        payload_version: 1,
        payload,
        tx_ref: Some(tx_ref),
        created_at: now,
    })
}

/// Publish an already-committed event to in-process SSE subscribers.
pub fn broadcast_event(ev: &DurableEvent) {
    LAST_SEEN_SEQ.fetch_max(ev.seq, Ordering::Relaxed);
    let _ = sender().send(ev.clone());
}

/// Best-effort synchronous event publish when Agora is connected.
/// Only spawns when a runtime context exists — unit tests call this outside
/// the server runtime, and the event is best-effort by contract.
pub fn emit_durable_best_effort(
    stream: &str,
    event_type: &str,
    actor_id: &str,
    project_id: Option<&str>,
    payload: Value,
) {
    let Some(hub) = AgoraHub::try_global() else {
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let pg = hub.pg.clone();
    let stream = stream.to_string();
    let event_type = event_type.to_string();
    let actor_id = actor_id.to_string();
    let project_id = project_id.map(String::from);
    handle.spawn(async move {
        let _ = append_event(&pg, &stream, &event_type, &actor_id, project_id.as_deref(), payload).await;
    });
}

/// Replay committed events after `after_seq`, filtered by `principal` scope.
/// Returns `(events, reset_required)`.
pub async fn replay_events(
    pg: &AgoraPg,
    principal: &Principal,
    after_seq: i64,
    limit: i64,
) -> Result<(Vec<DurableEvent>, bool), String> {
    let min_row = pg.query_opt("SELECT MIN(seq) FROM hd_events", &[]).await?;
    let min_seq: Option<i64> = min_row
        .and_then(|r| r.try_get::<_, Option<PgInt>>(0).ok())
        .flatten()
        .map(|p| p.0);
    let reset_required = match min_seq {
        Some(m) if after_seq > 0 && after_seq < m - 1 => true,
        _ => false,
    };

    let lim = PgInt(limit.clamp(1, 500));
    let after_p = PgInt(after_seq);
    let rows = pg
        .query(
            "SELECT seq, event_id, stream, event_type, actor_id, project_id, payload_version, payload_json, tx_ref, created_at
             FROM hd_events WHERE seq > $1 ORDER BY seq ASC LIMIT $2",
            &[&after_p, &lim],
        )
        .await?;

    let mut out = Vec::new();
    for r in rows {
        let project_id: Option<String> = r.get(5);
        if !principal.can_access_project(project_id.as_deref()) {
            continue;
        }
        let payload: Value = serde_json::from_str(&r.get::<_, String>(7)).unwrap_or(Value::Null);
        out.push(DurableEvent {
            seq: r.get::<_, PgInt>(0).0,
            event_id: r.get(1),
            stream: r.get(2),
            event_type: r.get(3),
            actor_id: r.get(4),
            project_id,
            payload_version: r.get::<_, PgInt>(6).0,
            payload,
            tx_ref: r.get(8),
            created_at: r.get(9),
        });
    }
    Ok((out, reset_required))
}

/// Start background outbox poller for multi-process event delivery.
pub fn start_outbox_poller(pg: AgoraPg) {
    tokio::spawn(async move {
        if let Ok(Some(r)) = pg.query_opt("SELECT MAX(seq) FROM hd_events", &[]).await {
            if let Ok(Some(max_s)) = r.try_get::<_, Option<PgInt>>(0) {
                LAST_SEEN_SEQ.store(max_s.0, Ordering::Relaxed);
            }
        }
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let cursor = PgInt(LAST_SEEN_SEQ.load(Ordering::Relaxed));
            let Ok(rows) = pg
                .query(
                    "SELECT seq, event_id, stream, event_type, actor_id, project_id, payload_version, payload_json, tx_ref, created_at
                     FROM hd_events WHERE seq > $1 ORDER BY seq ASC LIMIT 100",
                    &[&cursor],
                )
                .await
            else {
                continue;
            };
            for r in rows {
                let seq: i64 = r.get::<_, PgInt>(0).0;
                let payload: Value = serde_json::from_str(&r.get::<_, String>(7)).unwrap_or(Value::Null);
                let ev = DurableEvent {
                    seq,
                    event_id: r.get(1),
                    stream: r.get(2),
                    event_type: r.get(3),
                    actor_id: r.get(4),
                    project_id: r.get(5),
                    payload_version: r.get::<_, PgInt>(6).0,
                    payload,
                    tx_ref: r.get(8),
                    created_at: r.get(9),
                };
                LAST_SEEN_SEQ.fetch_max(seq, Ordering::Relaxed);
                let _ = sender().send(ev);
            }
        }
    });
}
