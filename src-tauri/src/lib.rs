mod agent_cli;
mod agent_http;
mod agent_sources;
pub mod agora;
mod annual_letter;
pub mod aoci;
mod app_paths;
pub mod auth;
mod backup;
mod baidu_gateway;
pub mod cloud_sync;
pub mod code_graph;
pub mod doctor;
pub mod dolt_versioning;
mod desktop_lifecycle;
mod dsh_bridge;
mod dsh_injection;
mod dsh_mcp;
mod dsh_observe;
mod dsh_transcript;
mod env_manager;
mod equipment_profiles;
pub mod events;
pub mod fleet_specs;
pub mod hippo_engine;
pub mod hotplug;
pub mod hub_mcp;
pub mod jobs;
pub mod k2p_catalog;
pub mod k2p_engine;
pub mod openapi;
pub mod plaza_server;
pub mod sandbox;
pub mod webdav;
pub mod workflows;
mod hive_plaza;
mod hive_plaza_cards;
mod hive_plaza_documents;
pub mod knowledge_vault;
mod llm;
mod llm_trace;
mod mcp;
mod mcp_command;
mod mcp_fallback_resolver;
mod mcp_jsonl;
#[path = "../mcp-launcher/src/installation.rs"]
mod mcp_launcher_installation;
mod mcp_probe_connections;
mod mcp_probe_protocol;
mod mcp_probe_updater;
mod mcp_registry;
mod mcp_stdio_relay;
mod mcp_tool_discovery;
mod memory_backend;
mod memory_domain;
mod memory_dreaming;
mod memory_evidence;
mod memory_ingest;
mod memory_mcp;
mod memory_refinement;
mod memory_retrieval;
mod memory_write;
mod model_registry;
pub(crate) mod model_sync;
mod network_info;
mod network_proxy;
mod openlist_baidu;
mod openlist_runtime;
mod ports;
mod pricing;
mod process_util;
mod provider_catalog;
mod provider_store;
pub mod runner_engine;
mod skill_marketplace;
mod skill_registry;
pub mod skillcorpus;
mod startup;
mod telemetry_store;
#[cfg(test)]
mod test_http;
mod thinking;
pub mod tsk_engine;
pub mod orchestrator;
mod updater;
mod vault_remote;
mod web_dispatch;
mod web_runtime;
mod web_server;
#[cfg(windows)]
mod windows_browser;
pub mod workspace_board;

use web_runtime::{AppHandle, Emitter, Manager};

pub fn run() {
    startup::begin();
    let options = startup::parse_options(std::env::args());
    let host = options
        .host
        .clone()
        .or_else(|| std::env::var("HIVEDOCK_HOST").ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| web_server::DEFAULT_WEB_HOST.to_string());
    let port = options
        .port
        .or_else(|| std::env::var("HIVEDOCK_PORT").ok().and_then(|p| p.parse().ok()))
        .unwrap_or(web_server::DEFAULT_WEB_PORT);
    let dist_dir = options.dist_dir.clone();

    // Activation must precede schema migration. Otherwise a new database can
    // become newer than the runtime a just-started MCP client is still using.
    if let Err(error) = memory_mcp::server_executable() {
        eprintln!("[memory-mcp] runtime publication failed; existing runtime retained: {error}");
    }

    let telemetry = {
        let _phase = startup::phase("database.initialize");
        telemetry_store::TelemetryStore::new().expect("initialize telemetry store")
    };

    match memory_mcp::retire_incompatible_memory_processes() {
        Ok(pids) if !pids.is_empty() => {
            eprintln!("[memory-mcp] retired incompatible sessions: {pids:?}")
        }
        Ok(_) => {}
        Err(error) => eprintln!("[memory-mcp] stale session check failed: {error}"),
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");

    rt.block_on(async move {
        let app = AppHandle::new();
        app.manage(options);
        let ingest = memory_ingest::IngestStore::new();
        app.manage(ingest.clone());
        app.manage(telemetry.clone());

        desktop_lifecycle::setup(&app);

        // Local memory context, capture hooks, SkillCorpus matching and telemetry share port 9420.
        let store = agent_http::init_store();
        let agent_port = std::env::var("HIVEDOCK_AGENT_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(agent_http::AGENT_HTTP_PORT);
        tokio::spawn(async move {
            agent_http::start_agent_http_server(agent_port, store).await;
        });

        memory_ingest::init_ingest(ingest.clone());
        telemetry_store::init_shared(telemetry);
        mcp_probe_updater::start(app.clone());

        // Initialize Agora persistence & durable event outbox when configured.
        if let Some(cfg) = agora::AgoraConfig::from_env() {
            match agora::AgoraHub::connect(cfg).await {
                Ok(hub) => {
                    eprintln!("[agora] connected and migrations up to date");
                    events::start_outbox_poller(hub.pg.clone());
                    agora::AgoraHub::init_global(hub);
                }
                Err(e) => {
                    eprintln!("[agora] WARNING: failed to connect to Agora: {e}");
                }
            }
        }

        // Background maintenance waits for the WebUI shell to report ready (or bounded fallback).
        let startup_handle = app.clone();
        tokio::spawn(async move {
            startup::wait_for_frontend_ready().await;
            tokio::time::sleep(startup::MAINTENANCE_GRACE).await;
            let local_handle = startup_handle.clone();
            let local = tokio::task::spawn_blocking(move || {
                {
                    let _phase = startup::phase("maintenance.skills");
                    if skill_registry::skill_list_impl().is_err() {
                        eprintln!("[startup-perf] phase=maintenance.skills status=failed");
                    }
                }
                {
                    let _phase = startup::phase("maintenance.conversations");
                    if memory_ingest::backfill_conversations_impl().is_err() {
                        eprintln!("[startup-perf] phase=maintenance.conversations status=failed");
                    }
                }
                let _ = local_handle.emit("telemetry-updated", ());
                if let Some(store) = telemetry_store::shared_store() {
                    let _phase = startup::phase("maintenance.usage");
                    if store.refresh_transcript_usage().is_err() {
                        eprintln!("[startup-perf] phase=maintenance.usage status=failed");
                    }
                }
                let _ = local_handle.emit("telemetry-updated", ());
            })
            .await;
            startup::mark_initial_usage_ready();
            if local.is_err() {
                eprintln!("[startup-perf] phase=maintenance.local status=failed");
            }

            tokio::time::sleep(startup::MAINTENANCE_GRACE).await;
            let catalog = tokio::task::spawn_blocking(move || {
                if let Some(store) = telemetry_store::shared_store() {
                    {
                        let _phase = startup::phase("maintenance.catalog");
                        if crate::provider_store::catalog_sync_needed(&store) {
                            let synced = crate::provider_catalog::fetch_models_dev()
                                .ok()
                                .and_then(|rows| {
                                    store.conn.lock().ok().and_then(|conn| {
                                        crate::provider_catalog::apply_model_catalog_impl(&conn, &rows).ok()
                                    })
                                });
                            if synced.is_some() && store.invalidate_catalog_prices().is_ok() {
                                crate::provider_store::mark_catalog_synced(&store);
                            }
                        }
                    }
                    let _phase = startup::phase("maintenance.repricing");
                    let _ = store.recalculate_costs(false);
                }
                let _ = startup_handle.emit("telemetry-updated", ());
            })
            .await;
            if catalog.is_err() {
                eprintln!("[startup-perf] phase=maintenance.catalog_job status=failed");
            }
        });

        // Background schedulers
        memory_ingest::start_idle_flusher(ingest);
        memory_ingest::start_l2_l3_refresh_scheduler(app.clone());
        telemetry_store::start_usage_refresh_scheduler(app.clone());
        cloud_sync::start_cloud_sync_scheduler(app.clone());
        memory_backend::start_embedding_auto_build_scheduler(app.clone());
        telemetry_store::history_archive::start_history_archive_scheduler(app.clone());
        memory_dreaming::start_memory_dreaming_scheduler(app.clone());
        // Runner/Task worker loop: drain queued tsk tasks from boot (including any
        // backlog left by a restart) and dispatch them to the CLI agents
        // (claude/codex/gemini/opencode) inside the sandbox tier — instead of only
        // starting lazily on the first enqueue/status call. This is what makes the
        // runners actually work the task queue off automatically.
        tsk_engine::ensure_worker_loop(app.clone());

        if let Err(error) = web_server::start_web_server(app, &host, port, dist_dir.as_deref()).await {
            eprintln!("[HiveDock WebUI] fatal: {error}");
            openlist_runtime::stop();
            std::process::exit(1);
        }
        openlist_runtime::stop();
    });
}

/// Separate from the WebUI server runtime so the same installed executable
/// can act as a stdio MCP server for Codex and Claude.
pub fn run_memory_mcp_stdio() -> Result<(), String> {
    memory_mcp::run_stdio()
}

/// Standalone transport relay used by an Agent's existing stdio MCP entry.
pub fn run_mcp_stdio_relay(assignment_id: &str) -> Result<(), String> {
    mcp_stdio_relay::run_stdio(assignment_id)
}

/// Content-free compatibility information used before publishing a relay.
pub fn mcp_probe_info_json(build_sequence: &str) -> Result<String, String> {
    let info = mcp_probe_protocol::ProbeInfo {
        schema: mcp_probe_protocol::PROBE_SCHEMA,
        launcher_abi: mcp_probe_protocol::LAUNCHER_ABI,
        generation_resolution: 1,
        version: env!("CARGO_PKG_VERSION").into(),
        build_sequence: build_sequence
            .parse()
            .map_err(|_| "probe_build_sequence_invalid")?,
    };
    if !info.compatible() {
        return Err("probe_build_metadata_missing".into());
    }
    serde_json::to_string(&info).map_err(|_| "probe_info_serialization_failed".into())
}
