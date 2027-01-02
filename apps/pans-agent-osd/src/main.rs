mod agent;
mod api;
mod config;
mod events;
mod evolution;
mod gitbest;
mod gitguard;
mod hosts;
mod herdr;
mod http;
mod ingest;
mod kind;
mod lifecycle;
mod mine;
mod plugins;
mod mcp;
mod models;
mod obscura;
mod root;
mod scheduler;
mod state;
mod wecom;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use axum::middleware;
use axum::routing::{any, delete, get, patch, post};
use axum::Router;
use opentelemetry::trace::TracerProvider as _;
use sqlx::postgres::PgPoolOptions;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::config::Config;
use crate::state::AppState;

/// Install console logging always; add an OTLP trace exporter when an endpoint is configured.
fn init_tracing() -> anyhow::Result<Option<opentelemetry_sdk::trace::SdkTracerProvider>> {
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "pans_agent_osd=info,tower_http=warn".into());
    let endpoint = ["OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "OTEL_EXPORTER_OTLP_ENDPOINT"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty());
    match endpoint {
        Some(endpoint) => {
            use opentelemetry_otlp::WithExportConfig as _;
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .with_endpoint(&endpoint)
                .build()
                .context("build OTLP span exporter")?;
            let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
                .with_resource(
                    opentelemetry_sdk::Resource::builder()
                        .with_service_name("pans-agent-os")
                        .build(),
                )
                .with_batch_exporter(exporter)
                .build();
            let tracer = provider.tracer("pans-agent-os");
            tracing_subscriber::registry()
                .with(filter)
                .with(tracing_subscriber::fmt::layer())
                .with(tracing_opentelemetry::layer().with_tracer(tracer))
                .init();
            Ok(Some(provider))
        }
        None => {
            tracing_subscriber::registry()
                .with(filter)
                .with(tracing_subscriber::fmt::layer())
                .init();
            Ok(None)
        }
    }
}

async fn legacy_moved() -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    (
        axum::http::StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({"error": "endpoint moved: use /pans/api, /pans/mcp or /pans/healthz"})),
    )
}

/// Startup classification of tasks left in flight from the previous process.
/// Delegates to the worker recovery routines so startup and the periodic
/// recovery loop take exactly the same transactional path (guarded status
/// transition + task event in one transaction, then agent-profile reconcile):
/// - `running` / `cancelling` with an expired or missing lease → interrupted /
///   cancelled, each with a `task.lease_expired` event. Live leases are left
///   to their worker processes.
/// - `queued` tasks whose agent is disabled or deleted → failed, so the queue
///   cannot hold tasks that can never be claimed.
/// - everything else (`queued`, `waiting_approval`, live leases) is untouched.
async fn recover_in_flight_tasks(pool: &sqlx::PgPool) -> anyhow::Result<()> {
    let expired = crate::worker::recover_expired_leases(pool).await?;
    let failed = crate::worker::fail_tasks_for_unavailable_agents(pool).await?;
    if expired > 0 || failed > 0 {
        tracing::warn!(
            expired,
            failed,
            "startup recovery: recovered expired-lease tasks and failed tasks of unavailable agents"
        );
    }
    crate::events::reconcile_all_agent_profiles(pool).await?;
    Ok(())
}

/// Resolve when the process should stop: SIGTERM, SIGINT (ctrl-c), or the
/// lifecycle shutdown flag (API-triggered restart / deferred-restart watcher).
/// Returns a human-readable reason for logs.
async fn wait_for_shutdown() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("failed to install SIGTERM handler: {e}");
                return "signal handler failed; shutting down anyway";
            }
        };
        tokio::pin!(term);
        tokio::select! {
            _ = term.recv() => "SIGTERM received",
            _ = tokio::signal::ctrl_c() => "SIGINT (ctrl-c) received",
            reason = poll_shutdown_flag() => reason,
        }
    }
    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => "SIGINT (ctrl-c) received",
            reason = poll_shutdown_flag() => reason,
        }
    }
}

/// Poll the lifecycle shutdown flag (set by the deferred-restart watcher or an
/// API-triggered shutdown path) so axum::serve stops accepting connections.
async fn poll_shutdown_flag() -> &'static str {
    loop {
        if lifecycle::shutting_down() {
            return "lifecycle shutdown flag set";
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// After the listener stops: let in-flight tasks finish within a grace window
/// (PANS_SHUTDOWN_GRACE_SECS, default 30, min 0, cap 600). Rows still running at
/// the deadline only get an error note — status stays 'running' so the next
/// startup's recovery classifies them as interrupted.
async fn drain_running_tasks(pool: &sqlx::PgPool) {
    let grace_secs: u64 = std::env::var("PANS_SHUTDOWN_GRACE_SECS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(30)
        .min(600);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(grace_secs);
    // Worker-owned tasks (worker_id set) keep running in the worker process;
    // the kernel only drains tasks it executed itself.
    let count_running = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pans_tasks WHERE status = 'running' AND finished_at IS NULL AND worker_id IS NULL",
        )
        .fetch_one(pool)
        .await
        .unwrap_or(0)
    };
    let mut remaining = count_running().await;
    if remaining == 0 {
        tracing::info!("shutdown drain: no running tasks");
        return;
    }
    tracing::info!(
        remaining,
        grace_secs,
        "shutdown drain: waiting for running tasks to finish"
    );
    loop {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        remaining = count_running().await;
        if remaining == 0 {
            tracing::info!("shutdown drain: all running tasks finished");
            return;
        }
    }
    if remaining > 0 {
        tracing::warn!(
            remaining,
            "shutdown drain: grace period ({grace_secs}s) expired with tasks still running"
        );
        let _ = sqlx::query(
            "UPDATE pans_tasks SET \
             error = COALESCE(error, 'kernel shutdown grace period expired while task was in flight; needs manual resume'), \
             updated_at = now() \
             WHERE status = 'running' AND finished_at IS NULL AND worker_id IS NULL",
        )
        .execute(pool)
        .await;
    }
}

/// Deferred restart: once the restart API has been called, wait for running
/// tasks to finish, then flip the shutdown flag so the listener stops and the
/// supervisor (deploy/supervise-kernel-mac.sh) brings the kernel back.
async fn watch_deferred_restart(pool: sqlx::PgPool) {
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if !lifecycle::restart_pending() {
            continue;
        }
        let running: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pans_tasks WHERE status = 'running' AND finished_at IS NULL AND worker_id IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap_or(0);
        if running == 0 {
            tracing::info!(
                "deferred restart: no running tasks left; shutting down for restart"
            );
            lifecycle::begin_shutdown();
            return;
        }
    }
}

async fn connect_pool(cfg: &Config) -> anyhow::Result<sqlx::PgPool> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect(&cfg.database_url)
        .await
        .with_context(|| format!("connect to {}", cfg.database_url))
}

/// Worker-mode AppState: same shape as the kernel's, but no migrations, no
/// host sampler, no evolution client — the worker only executes tasks.
fn build_worker_state(cfg: &Config, pool: sqlx::PgPool) -> anyhow::Result<AppState> {
    let local_label = crate::models::local_machine_label(cfg);
    Ok(AppState {
        cfg: Arc::new(cfg.clone()),
        pool,
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?,
        herdr: crate::herdr::HerdrCore::new(cfg.herdr_bin.clone()),
        plugins: crate::plugins::PluginManager::new(),
        obscura: crate::obscura::Obscura::new(
            cfg.obscura_bin.clone(),
            cfg.obscura_cdp_url.clone(),
            cfg.obscura_allow_private_network,
        ),
        host_monitor: crate::hosts::HostMonitor::new(local_label, cfg.host_monitors.clone()),
        evolution: None,
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let otel_provider = init_tracing()?;

    // Worker mode: same binary, separate process (`pans-agent-osd --worker`).
    // No migrations, no HTTP server, no kernel recovery loops — just the
    // advisory-lock singleton, registration, heartbeats, and the claim loop.
    if std::env::args().any(|a| a == "--worker") {
        let cfg = Config::from_env();
        let workspace = PathBuf::from(&cfg.workspace_dir);
        std::fs::create_dir_all(&workspace).context("create workspace dir")?;
        std::fs::create_dir_all(&cfg.artifacts_dir).context("create artifacts dir")?;
        let pool = connect_pool(&cfg).await?;
        let state = build_worker_state(&cfg, pool)?;
        let result = worker::run(state).await;
        if let Some(p) = otel_provider {
            let _ = p.shutdown();
        }
        return result;
    }

    let cfg = Config::from_env();
    // Finding #3 (pre-existing, deployment-mitigated): the API token defaults
    // to a well-known dev value when PANS_API_TOKEN is unset. Production .env
    // sets a real token, but a misconfigured deploy would expose the API
    // unauthenticated — make that visible at startup instead of silent.
    if cfg.api_token == "pans-dev-api-token" {
        tracing::warn!(
            "PANS_API_TOKEN is not set — using the default dev token; \
             set a strong token in production"
        );
    }
    let workspace = PathBuf::from(&cfg.workspace_dir);
    std::fs::create_dir_all(&workspace).context("create workspace dir")?;
    std::fs::create_dir_all(&cfg.artifacts_dir).context("create artifacts dir")?;

    let pool = connect_pool(&cfg).await?;

    sqlx::raw_sql(include_str!("../../../migrations/0000_rename_legacy.sql"))
        .execute(&pool)
        .await
        .context("rename legacy tables")?;
    sqlx::raw_sql(include_str!("../../../migrations/0001_init.sql"))
        .execute(&pool)
        .await
        .context("run schema init")?;
    sqlx::raw_sql(include_str!("../../../migrations/0002_chat.sql"))
        .execute(&pool)
        .await
        .context("run chat migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0003_pi.sql"))
        .execute(&pool)
        .await
        .context("run pi migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0004_agent_links.sql"))
        .execute(&pool)
        .await
        .context("run agent links migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0005_runtime_chain.sql"))
        .execute(&pool)
        .await
        .context("run runtime/chain migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0006_models.sql"))
        .execute(&pool)
        .await
        .context("run models migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0007_hosts_machine.sql"))
        .execute(&pool)
        .await
        .context("run hosts/machine migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0008_session_agents.sql"))
        .execute(&pool)
        .await
        .context("run session agents migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0009_plugins.sql"))
        .execute(&pool)
        .await
        .context("run plugins migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0010_memories_v2.sql"))
        .execute(&pool)
        .await
        .context("run memories v2 migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0011_session_titles.sql"))
        .execute(&pool)
        .await
        .context("run session titles migration")?;
    sqlx::raw_sql(include_str!("../../../migrations/0012_normalize_agent_kinds.sql"))
        .execute(&pool)
        .await
        .context("normalize agent kinds")?;
    sqlx::raw_sql(include_str!("../../../migrations/0013_rename_still_approval_kind.sql"))
        .execute(&pool)
        .await
        .context("rename still approval kind")?;
    sqlx::raw_sql(include_str!("../../../migrations/0014_memories_trgm.sql"))
        .execute(&pool)
        .await
        .context("memories trigram search")?;
    sqlx::raw_sql(include_str!("../../../migrations/0015_unify_echo_to_root.sql"))
        .execute(&pool)
        .await
        .context("unify echo to root")?;
    sqlx::raw_sql(include_str!("../../../migrations/0016_memories_quantized.sql"))
        .execute(&pool)
        .await
        .context("memories quantization support")?;
    sqlx::raw_sql(include_str!("../../../migrations/0018_task_checkpoints.sql"))
        .execute(&pool)
        .await
        .context("task checkpoints schema")?;
    sqlx::raw_sql(include_str!("../../../migrations/0019_gitbest.sql"))
        .execute(&pool)
        .await
        .context("gitbest catalog schema")?;
    {
        // GitBest seed: idempotent (ON CONFLICT DO NOTHING), never overwrites.
        let seed = gitbest::SeedData::parse(gitbest::SEED_JSON)
            .context("parse gitbest seed")?;
        gitbest::validate_seed(&seed).map_err(|e| anyhow::anyhow!("validate gitbest seed: {e}"))?;
        let n = gitbest::apply_seed(&pool, &seed).await.context("apply gitbest seed")?;
        if n > 0 {
            tracing::info!("gitbest seed: inserted {n} new rows");
        }
    }
    sqlx::raw_sql(include_str!("../../../migrations/0020_task_leases_workers.sql"))
        .execute(&pool)
        .await
        .context("task leases/workers schema")?;
    sqlx::raw_sql(include_str!("../../../migrations/0021_worker_claim_fencing.sql"))
        .execute(&pool)
        .await
        .context("worker claim fencing schema")?;
    sqlx::raw_sql(include_str!("../../../migrations/0022_knowledge_base.sql"))
        .execute(&pool)
        .await
        .context("knowledge base schema")?;
    sqlx::raw_sql(include_str!("../../../migrations/0017_plugins_obscura.sql"))
        .execute(&pool)
        .await
        .context("register obscura plugin")?;
    sqlx::raw_sql(include_str!("../../../migrations/0023_memory_links.sql"))
        .execute(&pool)
        .await
        .context("memory links migration")?;
    let local_label = crate::models::local_machine_label(&cfg);
    let _ = sqlx::query("UPDATE pans_agent_profiles SET host = $1 WHERE host = '' OR host = $2")
        .bind(&local_label)
        .bind(&cfg.node_name)
        .execute(&pool)
        .await;
    let _ = sqlx::query("UPDATE pans_model_endpoints SET machine = $1 WHERE machine = '' OR machine = $2")
        .bind(&local_label)
        .bind(&cfg.node_name)
        .execute(&pool)
        .await;

    // Crash recovery: classify tasks left in flight by the previous process
    // and reconcile agent profiles against actual task state (both handled
    // inside recover_in_flight_tasks).
    recover_in_flight_tasks(&pool).await?;

    let host_monitor = crate::hosts::HostMonitor::new(local_label.clone(), cfg.host_monitors.clone());
    host_monitor.spawn_sampler();
    let evolution = crate::evolution::GitHubEvolution::from_env();
    let state = AppState {
        cfg: Arc::new(cfg.clone()),
        pool,
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?,
        herdr: crate::herdr::HerdrCore::new(cfg.herdr_bin.clone()),
        plugins: crate::plugins::PluginManager::new(),
        obscura: crate::obscura::Obscura::new(
            cfg.obscura_bin.clone(),
            cfg.obscura_cdp_url.clone(),
            cfg.obscura_allow_private_network,
        ),
        host_monitor,
        evolution: evolution.map(std::sync::Arc::new),
    };

    // Auto-start the worker process (P2). Runs after migrations/recovery so a
    // fresh DB schema is in place; a duplicate exits immediately on the
    // advisory-lock check, so an already-running worker is not disturbed.
    match worker::spawn_worker_process("") {
        Ok(true) => {}
        Ok(false) => tracing::info!("worker autostart disabled (PANS_WORKER_AUTOSTART)"),
        Err(e) => tracing::warn!("failed to spawn worker process: {e}"),
    }

    // WeCom adapter (optional; enabled when WECOM_* env vars are set).
    let wecom_state: Option<Arc<wecom::WecomState>> = match wecom::WecomConfig::from_env() {
        Some(cfg) => {
            wecom::ensure_schema(&state.pool).await?;
            let ws = Arc::new(wecom::WecomState::new(cfg, state.pool.clone(), state.http.clone()));
            wecom::spawn_poller(ws.clone());
            tracing::info!("wecom adapter enabled");
            Some(ws)
        }
        None => {
            tracing::info!("wecom adapter disabled (WECOM_* env not set)");
            None
        }
    };
    {
        let st = state.clone();
        let evo = st.evolution.clone();
        tokio::spawn(async move {
            // Worker lease recovery (kernel side): expired-lease tasks are
            // classified here; the worker process itself never recovers.
            tokio::spawn(worker::run_recovery_loop(st.clone()));
            // Worker auto-start safety net: spawn a worker when none is online.
            tokio::spawn(worker::ensure_worker_loop(st.clone()));
            // Memories v2: auto-ingest conversations + mine insights.
            tokio::spawn(ingest::run_ingest(st.clone()));
            tokio::spawn(mine::run_mine(st.clone()));
            // Self-evolution daily window loop (EVOLUTION_ENABLED gate, default off).
            tokio::spawn(evolution::run(st.clone(), evo));
            // GitBest daily star refresh (04:00 UTC+8; idle without GITHUB_TOKEN).
            tokio::spawn(gitbest::run(st.clone()));
            // Periodic Herdr runtime status refresh (agents changed outside the kernel).
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(6));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                scheduler::refresh_herdr_agents(&st).await;
            }
        });
    }

    // Backfill embeddings for memories written before the embedding service was enabled.
    if std::env::var("EMBEDDING_API_URL")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        let st = state.clone();
        tokio::spawn(async move {
            let rows: Vec<(uuid::Uuid, String)> = match sqlx::query_as(
                "SELECT id, content FROM pans_memories WHERE embedding IS NULL ORDER BY created_at",
            )
            .fetch_all(&st.pool)
            .await
            {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("memory backfill query failed: {e}");
                    return;
                }
            };
            let mut done = 0;
            for (id, content) in rows {
                if let Some(vec) = crate::api::embed_text(&content).await {
                    let lit = format!(
                        "[{}]",
                        vec.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",")
                    );
                    let _ = sqlx::query(
                        "UPDATE pans_memories SET embedding = $2::vector, embedding_dim = $3, \
                         embedding_model = $4, updated_at = now() WHERE id = $1 AND embedding IS NULL",
                    )
                    .bind(id)
                    .bind(&lit)
                    .bind(vec.len() as i32)
                    .bind(std::env::var("EMBEDDING_MODEL").unwrap_or_default())
                    .execute(&st.pool)
                    .await;
                    done += 1;
                }
            }
            if done > 0 {
                tracing::info!("backfilled embeddings for {done} memories");
            }
        });
    }

    // Authenticated API routes. The auth gate is a route_layer (not a layer),
    // so it applies only to the routes defined below it — this lets the public
    // GitBest GET routes ride the same /pans/api nest without inheriting auth.
    let api_routes: Router<AppState> = Router::new()
        .route("/agents", get(api::list_agents).post(api::register_agent))
        .route("/agent-context", get(api::agent_context))
        .route("/agents/probe", post(api::probe_agent_command))
        .route("/agents/{id}", patch(api::update_agent).delete(api::delete_agent))
        .route("/links", get(api::list_links).post(api::create_link))
        .route("/links/{id}", delete(api::delete_link))
        .route("/tasks", post(api::create_task).get(api::list_tasks))
        .route("/tasks/{id}", get(api::get_task))
        .route("/tasks/{id}/events", get(api::task_events))
        .route("/tasks/{id}/cancel", post(api::cancel_task))
        .route("/tasks/{id}/resume", post(api::resume_task))
        .route("/approvals", get(api::list_approvals))
        .route("/approvals/{id}/decide", post(api::decide_approval))
        .route("/memories", get(api::list_memories).post(api::create_memory))
        .route("/memories/{id}", patch(api::update_memory).delete(api::delete_memory))
        .route("/memories/query", post(api::memories_query))
        .route("/memories/mine", post(api::memories_mine))
        .route("/memories/mined", get(api::list_mined_memories))
        .route("/memories/recall", get(api::memories_recall))
        .route("/memories/search", get(api::search_memories))
        .route("/knowledge", get(api::list_knowledge).post(api::create_knowledge))
        .route("/knowledge/bases", get(api::list_knowledge_bases).post(api::create_knowledge_base))
        .route("/knowledge/bases/{id}", patch(api::patch_knowledge_base).delete(api::delete_knowledge_base))
        .route("/knowledge/bases/{id}/documents", get(api::list_knowledge_documents).post(api::create_knowledge_document))
        .route("/knowledge/bases/{id}/documents/import", post(api::import_knowledge_document))
        .route("/knowledge/documents/{id}", delete(api::delete_knowledge_document))
        .route("/knowledge/documents/{id}/segments", get(api::list_knowledge_segments))
        .route("/knowledge/segments/{id}", delete(api::delete_knowledge_segment))
        .route("/knowledge/retrieval", post(api::retrieve_knowledge))
        .route("/knowledge/{id}", delete(api::delete_knowledge))
        .route("/artifacts", get(api::list_artifacts))
        .route("/stats", get(api::stats))
        .route("/sessions", get(api::list_sessions))
        .route("/sessions/{session_id}", delete(api::delete_session).patch(api::rename_session))
        .route("/magpie", get(api::magpie_status))
        .route("/models", get(api::list_models))
        .route("/models/scan", post(api::scan_models))
        .route("/models/refresh", post(api::refresh_models))
        .route("/models/endpoints", post(api::add_model_endpoint))
        .route("/models/endpoints/{id}", patch(api::update_model_endpoint).delete(api::delete_model_endpoint))
        .route("/agents/{id}/model", post(api::assign_agent_model))
        .route("/plugins", get(api::list_plugins))
        .route("/plugins/{id}", get(api::get_plugin).patch(api::patch_plugin))
        .route("/plugins/{id}/check", post(api::check_plugin))
        .route("/plugins/{id}/update", post(api::update_plugin))
        .route("/plugins/pi-web/start", post(api::start_pi_web))
        .route("/plugins/pi-web/stop", post(api::stop_pi_web))
        .route("/plugins", post(api::create_plugin))
        .route("/gitbest/refresh", post(api::gitbest_refresh))
        .route("/hosts/memory", get(api::host_memory))
        .route("/evolution/report", get(api::evolution_report))
        .route("/kernel/restart", post(api::restart_kernel))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            api::api_auth,
        ));

    // GitBest catalog read-only query routes: no auth, same as /pans/healthz.
    // They live in api_routes (single /pans/api nest) *after* the auth
    // route_layer, so route_layer semantics leave them unauthenticated.
    let api_routes = api_routes
        .route("/gitbest/categories", get(api::gitbest_categories))
        .route("/gitbest/projects", get(api::gitbest_projects));

    let index = PathBuf::from(&cfg.frontend_dir).join("index.html");
    let static_service = ServeDir::new(&cfg.frontend_dir).fallback(ServeFile::new(index));

    let mcp_service = rmcp::transport::streamable_http_server::StreamableHttpService::new(
        {
            let st = state.clone();
            move || Ok(crate::mcp::PansMcp::new(st.clone()))
        },
        rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default().into(),
        rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default(),
    );
    let mcp_routes: Router<AppState> = Router::new()
        .route_service("/pans/mcp", mcp_service)
        .layer(middleware::from_fn_with_state(state.clone(), api::mcp_auth));

    // `state` is moved into the router below; keep a pool handle for post-serve draining.
    let drain_pool = state.pool.clone();

    let app = Router::new()
        .route("/healthz", any(legacy_moved))
        .route("/mcp", any(legacy_moved))
        .route("/api/{*rest}", any(legacy_moved))
        .route("/pans/healthz", get(api::health))
        .nest("/pans/api", api_routes)
        .merge(mcp_routes)
        .fallback_service(static_service)
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .layer(CorsLayer::permissive())
        .with_state(state);

    let app: Router = match wecom_state {
        Some(ws) => {
            let wecom_routes: Router<()> = Router::<Arc<wecom::WecomState>>::new()
                .route("/callback", get(wecom::callback_get).post(wecom::callback_post))
                .with_state(ws);
            app.nest("/pans/wecom", wecom_routes)
        }
        None => app,
    };

    let listener = tokio::net::TcpListener::bind(&cfg.bind)
        .await
        .with_context(|| format!("bind {}", cfg.bind))?;
    tracing::info!("pans-agent-osd listening on http://{}", cfg.bind);
    tracing::info!(
        "hermes_api_url={} workspace={} frontend={}",
        if cfg.hermes_api_url.is_empty() { "(unset)" } else { &cfg.hermes_api_url },
        cfg.workspace_dir,
        cfg.frontend_dir
    );

    tokio::spawn(watch_deferred_restart(drain_pool.clone()));

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let reason = wait_for_shutdown().await;
            lifecycle::begin_shutdown();
            tracing::info!(reason, "kernel shutdown requested; HTTP listener stopping");
        })
        .await?;

    drain_running_tasks(&drain_pool).await;

    if let Some(p) = otel_provider {
        let _ = p.shutdown();
    }
    Ok(())
}
