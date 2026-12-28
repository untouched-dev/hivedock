//! Live Agora integration tests against the isolated throwaway instance.
//!
//! Run with:
//! `HIVEDOCK_TEST_AGORA=1 cargo test --manifest-path src-tauri/Cargo.toml --lib agora::tests`
//! (started via `./tools/agora-test-harness.sh reset` or daemon on `:19080..:19085`).

use super::*;
use crate::auth::{self, AuthManager, CreateAgentKeyInput, Principal};
use crate::events;
use crate::jobs::{self, EnqueueJobInput};
use crate::workflows;
use serde_json::json;

fn test_config() -> AgoraConfig {
    let pg_url = std::env::var("HIVEDOCK_TEST_AGORA_PG_URL")
        .unwrap_or_else(|_| "postgres://hivedock:hd_test_pg_pass@127.0.0.1:19081/hivedock".into());
    let s3_url = std::env::var("HIVEDOCK_TEST_AGORA_S3_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:19084".into());
    let redis_url = std::env::var("HIVEDOCK_TEST_AGORA_REDIS_URL")
        .unwrap_or_else(|_| "redis://hivedock:hd_test_pg_pass@127.0.0.1:19085/0".into());
    AgoraConfig {
        pg_url,
        pg_pool_size: 4,
        s3_url,
        s3_bucket: "hivedock-test".into(),
        s3_access_key: "hivedock".into(),
        s3_secret_key: "hd_test_pg_pass".into(),
        s3_region: "us-east-1".into(),
        redis_url: Some(redis_url),
        http_url: Some("http://127.0.0.1:19080".into()),
    }
}

fn should_run() -> bool {
    std::env::var("HIVEDOCK_TEST_AGORA")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

#[tokio::test]
async fn agora_pg_migrations_events_jobs_and_cas_claims() {
    if !should_run() {
        return;
    }
    let cfg = test_config();
    let pg = AgoraPg::connect(&cfg.pg_url, cfg.pg_pool_size)
        .await
        .expect("connect throwaway Agora PG :19081");

    // 1. Migrations run cleanly & are idempotent
    let first = pg.run_migrations().await.expect("run migrations v001..v009");
    let second = pg.run_migrations().await.expect("idempotent migrations");
    assert!(second.is_empty(), "re-running migrations must be a no-op (first={first:?})");
    let ver = pg.health_check().await.expect("pg health");
    assert_eq!(ver, 9, "all 9 migrations applied");

    // 2. Durable event log: monotonic seq + Principal scope filtering
    let e1 = events::append_event(&pg, "workspace", "issue.created", "user:a", Some("proj-a"), json!({"k":"A-1"}))
        .await
        .expect("append event 1");
    let e2 = events::append_event(&pg, "workspace", "issue.created", "user:b", Some("proj-b"), json!({"k":"B-1"}))
        .await
        .expect("append event 2");
    assert!(e2.seq > e1.seq, "event seq must strictly increase");

    let ro_a = Principal {
        id: "agent:a".into(),
        kind: auth::PrincipalKind::Agent,
        email: None,
        agent_id: Some("a".into()),
        role: auth::Role::ReadOnly,
        scopes: vec!["workspace:read".into()],
        project_ids: vec!["proj-a".into()],
        read_only: true,
        auth_method: "agent_key".into(),
    };
    let (replayed, _) = events::replay_events(&pg, &ro_a, e1.seq - 1, 50)
        .await
        .expect("replay events");
    assert!(replayed.iter().any(|e| e.event_id == e1.event_id));
    assert!(!replayed.iter().any(|e| e.event_id == e2.event_id), "cross-project event leak!");

    // 3. Persistent Job Queue + Concurrent CAS claiming (exactly 1 winner)
    let qname = format!("test-q-{}", uuid::Uuid::new_v4().simple());
    let idem = format!("idem-{}", uuid::Uuid::new_v4().simple());
    let j1 = jobs::enqueue_job(
        &pg,
        "user:a",
        EnqueueJobInput {
            idempotency_key: Some(idem.clone()),
            project_id: Some("proj-a".into()),
            queue: qname.clone(),
            priority: 10,
            job_type: "runner.exec".into(),
            payload: json!({"prompt": "test"}),
            max_attempts: 2,
            timeout_secs: 60,
        },
    )
    .await
    .expect("enqueue job");
    let j1_dup = jobs::enqueue_job(
        &pg,
        "user:a",
        EnqueueJobInput {
            idempotency_key: Some(idem),
            project_id: Some("proj-a".into()),
            queue: qname.clone(),
            priority: 10,
            job_type: "runner.exec".into(),
            payload: json!({"prompt": "test"}),
            max_attempts: 2,
            timeout_secs: 60,
        },
    )
    .await
    .expect("idempotent enqueue");
    assert_eq!(j1.id, j1_dup.id, "idempotency key must dedup");

    let (c1, c2) = tokio::join!(
        jobs::claim_next_job(&pg, &qname, "worker-1", 30),
        jobs::claim_next_job(&pg, &qname, "worker-2", 30),
    );
    let r1 = c1.expect("claim 1");
    let r2 = c2.expect("claim 2");
    let wins = usize::from(r1.is_some()) + usize::from(r2.is_some());
    assert_eq!(wins, 1, "CAS claiming must allow exactly 1 worker to win");
    let winner = r1.or(r2).unwrap();
    let owner = winner.owner.clone().unwrap();

    // Heartbeat, checkpoint, fail -> retry -> reclaim -> complete
    assert!(jobs::heartbeat_job(&pg, &winner.id, &owner, 60).await.unwrap());
    assert!(!jobs::heartbeat_job(&pg, &winner.id, "impostor", 60).await.unwrap());
    jobs::save_checkpoint(&pg, &winner.id, "step-1", json!({"pct": 50})).await.unwrap();
    let next_st = jobs::fail_job(&pg, &winner.id, &owner, "transient").await.unwrap();
    assert_eq!(next_st, "queued", "attempt 1/2 must requeue");
    let reclaimed = jobs::claim_next_job(&pg, &qname, "worker-3", 30).await.unwrap().expect("reclaim");
    assert_eq!(reclaimed.attempt, 2);
    assert!(jobs::complete_job(&pg, &reclaimed.id, "worker-3", Some("s3://ok")).await.unwrap());

    // 4. Workflows & Notifications
    let wf = workflows::upsert_workflow(&pg, Some("proj-a"), "CI Gate", "Verify PR", json!([{"step":"test"}]))
        .await
        .expect("upsert workflow");
    assert!(workflows::list_workflows(&pg).await.unwrap().iter().any(|w| w.id == wf.id));
    let ntf = workflows::enqueue_notification(&pg, "bkg@eysho.info", "web", "Gate OK", "All green")
        .await
        .expect("notification");
    assert!(workflows::list_notifications(&pg, 10).await.unwrap().iter().any(|n| n.id == ntf.id));

    // 5. Auth unit check against live PG migration schema
    let am = AuthManager::for_test("hd_test_master_key", "bkg@eysho.info", "https://hive.untouched.dev");
    let ak = am
        .create_agent_key(
            CreateAgentKeyInput {
                agent_id: "runner-1".into(),
                label: "Test Key".into(),
                role: "agent".into(),
                scopes: vec!["workspace:read".into()],
                project_ids: vec!["proj-a".into()],
                read_only: true,
                ttl_days: Some(1),
            },
            "admin",
        )
        .expect("create agent key");
    assert!(ak.api_key.starts_with("hda_"));
}

#[tokio::test]
async fn agora_s3_upload_checksum_scope_and_delete() {
    if !should_run() {
        return;
    }
    let cfg = test_config();
    let pg = AgoraPg::connect(&cfg.pg_url, cfg.pg_pool_size)
        .await
        .expect("connect pg");
    pg.run_migrations().await.unwrap();
    let s3 = AgoraS3::new(cfg.s3_url, cfg.s3_bucket, cfg.s3_access_key, cfg.s3_secret_key, cfg.s3_region);
    s3.health_check().await.expect("s3 health :19084");

    let payload = b"hello agora s3 integrity check 123456";
    // Reject oversize
    let too_big = s3.put_blob(&pg, "workspace", Some("proj-a"), "big.bin", "application/octet-stream", payload, "tester", 8).await;
    assert!(too_big.is_err(), "oversize blob must be rejected");

    let meta = s3
        .put_blob(&pg, "workspace", Some("proj-a"), "note.txt", "text/plain", payload, "tester", 1024 * 1024)
        .await
        .expect("put_blob");
    assert_eq!(meta.status, "available");

    // Cross-project denied
    let denied = s3.get_blob(&pg, &meta.id, Some(&["proj-b".to_string()])).await;
    assert!(denied.is_err(), "cross-project blob access must be denied");

    // Allowed scope succeeds & checksum matches
    let (got_meta, got_bytes) = s3
        .get_blob(&pg, &meta.id, Some(&["proj-a".to_string()]))
        .await
        .expect("get_blob");
    assert_eq!(got_meta.sha256, meta.sha256);
    assert_eq!(got_bytes.as_slice(), payload);

    let presigned = s3.presign_get(&meta.object_key, 120);
    assert!(presigned.contains("X-Amz-Signature="));

    s3.delete_blob(&pg, &meta.id).await.expect("delete_blob");
}

#[tokio::test]
async fn agora_resp_cache_and_graceful_degradation() {
    if !should_run() {
        return;
    }
    let cfg = test_config();
    let resp = AgoraResp::from_url(cfg.redis_url.as_deref().unwrap()).expect("parse redis url");
    assert_eq!(resp.ping().await.expect("resp ping :19085"), "PONG");
    resp.set_ex("hd:test:k", "val123", 30).await;
    assert_eq!(resp.get("hd:test:k").await.as_deref(), Some("val123"));
    resp.del("hd:test:k").await;
    assert_eq!(resp.get("hd:test:k").await, None);

    // Guaranteed unbound port must degrade cleanly without panic or error propagation.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);
    let dead = AgoraResp::from_url(&format!("redis://127.0.0.1:{dead_port}/0")).unwrap();
    assert_eq!(dead.get("hd:test:k").await, None);
    dead.set_ex("hd:test:k", "ignored", 10).await;
}
