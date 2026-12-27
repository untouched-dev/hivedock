//! Workflows, Schedules, HMAC-Signed Outbound Webhooks & Notification Center.
//!
//! Persisted exclusively in Agora PostgreSQL (`hd_workflows`, `hd_schedules`,
//! `hd_webhooks`, `hd_webhook_deliveries`, `hd_notifications`).

use crate::agora::{AgoraPg, PgInt};
use crate::auth::sha256_hex;
use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkflowRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub description: String,
    pub steps: Value,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebhookRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationRecord {
    pub id: String,
    pub recipient: String,
    pub channel: String,
    pub subject: String,
    pub body: String,
    pub status: String,
    pub read_at: Option<String>,
    pub created_at: String,
}

pub fn sign_webhook_payload(secret: &str, timestamp: i64, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(format!("{timestamp}.").as_bytes());
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

pub async fn upsert_workflow(
    pg: &AgoraPg,
    project_id: Option<&str>,
    name: &str,
    description: &str,
    steps: Value,
) -> Result<WorkflowRecord, String> {
    if name.trim().is_empty() {
        return Err("Workflow name is required".into());
    }
    let id = format!("wf_{}", uuid::Uuid::new_v4().simple());
    let now = Utc::now().to_rfc3339();
    let steps_json = serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into());
    let proj = project_id.map(String::from);
    pg.execute(
        "INSERT INTO hd_workflows (id, project_id, name, description, steps_json, enabled, created_at, updated_at)
         VALUES ($1,$2,$3,$4,$5,1,$6,$7)",
        &[&id, &proj, &name, &description, &steps_json, &now, &now],
    )
    .await?;
    Ok(WorkflowRecord {
        id,
        project_id: proj,
        name: name.into(),
        description: description.into(),
        steps,
        enabled: true,
        created_at: now.clone(),
        updated_at: now,
    })
}

pub async fn list_workflows(pg: &AgoraPg) -> Result<Vec<WorkflowRecord>, String> {
    let rows = pg
        .query(
            "SELECT id, project_id, name, description, steps_json, enabled, created_at, updated_at
             FROM hd_workflows ORDER BY created_at DESC LIMIT 100",
            &[],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| WorkflowRecord {
            id: r.get(0),
            project_id: r.get(1),
            name: r.get(2),
            description: r.get(3),
            steps: serde_json::from_str(&r.get::<_, String>(4)).unwrap_or(json!([])),
            enabled: r.get::<_, PgInt>(5).0 != 0,
            created_at: r.get(6),
            updated_at: r.get(7),
        })
        .collect())
}

pub async fn create_webhook(
    pg: &AgoraPg,
    project_id: Option<&str>,
    name: &str,
    url: &str,
    events: Vec<String>,
    secret: &str,
) -> Result<WebhookRecord, String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("Webhook URL must use http:// or https://".into());
    }
    let id = format!("wh_{}", uuid::Uuid::new_v4().simple());
    let now = Utc::now().to_rfc3339();
    let events_json = serde_json::to_string(&events).unwrap_or_else(|_| "[]".into());
    let secret_hash = sha256_hex(secret);
    let proj = project_id.map(String::from);
    pg.execute(
        "INSERT INTO hd_webhooks (id, project_id, name, url, events_json, secret_hash, enabled, created_at)
         VALUES ($1,$2,$3,$4,$5,$6,1,$7)",
        &[&id, &proj, &name, &url, &events_json, &secret_hash, &now],
    )
    .await?;
    Ok(WebhookRecord {
        id,
        project_id: proj,
        name: name.into(),
        url: url.into(),
        events,
        enabled: true,
        created_at: now,
    })
}

pub async fn list_webhooks(pg: &AgoraPg) -> Result<Vec<WebhookRecord>, String> {
    let rows = pg
        .query(
            "SELECT id, project_id, name, url, events_json, enabled, created_at
             FROM hd_webhooks ORDER BY created_at DESC LIMIT 100",
            &[],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| WebhookRecord {
            id: r.get(0),
            project_id: r.get(1),
            name: r.get(2),
            url: r.get(3),
            events: serde_json::from_str(&r.get::<_, String>(4)).unwrap_or_default(),
            enabled: r.get::<_, PgInt>(5).0 != 0,
            created_at: r.get(6),
        })
        .collect())
}

pub async fn record_webhook_delivery(
    pg: &AgoraPg,
    webhook_id: &str,
    event_id: &str,
    status_code: Option<i64>,
    attempt: i64,
    success: bool,
    error: Option<&str>,
) -> Result<(), String> {
    let id = format!("whd_{}", uuid::Uuid::new_v4().simple());
    let now = Utc::now().to_rfc3339();
    let sc_p = status_code.map(PgInt);
    let att_p = PgInt(attempt);
    let ok_i = PgInt(if success { 1 } else { 0 });
    let err_s = error.map(|s| s.chars().take(500).collect::<String>());
    pg.execute(
        "INSERT INTO hd_webhook_deliveries (id, webhook_id, event_id, status_code, attempt, success, error, created_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
        &[&id, &webhook_id, &event_id, &sc_p, &att_p, &ok_i, &err_s, &now],
    )
    .await?;
    Ok(())
}

pub async fn enqueue_notification(
    pg: &AgoraPg,
    recipient: &str,
    channel: &str,
    subject: &str,
    body: &str,
) -> Result<NotificationRecord, String> {
    let id = format!("ntf_{}", uuid::Uuid::new_v4().simple());
    let now = Utc::now().to_rfc3339();
    pg.execute(
        "INSERT INTO hd_notifications (id, recipient, channel, subject, body, status, read_at, created_at)
         VALUES ($1,$2,$3,$4,$5,'unread',NULL,$6)",
        &[&id, &recipient, &channel, &subject, &body, &now],
    )
    .await?;
    Ok(NotificationRecord {
        id,
        recipient: recipient.into(),
        channel: channel.into(),
        subject: subject.into(),
        body: body.into(),
        status: "unread".into(),
        read_at: None,
        created_at: now,
    })
}

pub async fn list_notifications(pg: &AgoraPg, limit: i64) -> Result<Vec<NotificationRecord>, String> {
    let lim = PgInt(limit.clamp(1, 200));
    let rows = pg
        .query(
            "SELECT id, recipient, channel, subject, body, status, read_at, created_at
             FROM hd_notifications ORDER BY created_at DESC LIMIT $1",
            &[&lim],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| NotificationRecord {
            id: r.get(0),
            recipient: r.get(1),
            channel: r.get(2),
            subject: r.get(3),
            body: r.get(4),
            status: r.get(5),
            read_at: r.get(6),
            created_at: r.get(7),
        })
        .collect())
}
