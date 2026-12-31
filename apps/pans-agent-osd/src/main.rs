mod agent;
mod api;
mod config;
mod events;
mod evolution;
mod gitguard;
mod hosts;
mod herdr;
mod http;
mod ingest;
mod kind;
mod mine;
mod plugins;
mod mcp;
mod models;
mod root;
mod scheduler;
mod state;
mod wecom;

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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let otel_provider = init_tracing()?;

    let cfg = Config::from_env();
    let workspace = PathBuf::from(&cfg.workspace_dir);
    std::fs::create_dir_all(&workspace).context("create workspace dir")?;
    std::fs::create_dir_all(&cfg.artifacts_dir).context("create artifacts dir")?;

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&cfg.database_url)
        .await
        .with_context(|| format!("connect to {}", cfg.database_url))?;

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

    // Crash recovery: never blindly replay a task whose side effects are unknown.
    let interrupted = sqlx::query(
        "UPDATE pans_tasks SET status = 'interrupted', \
         error = COALESCE(error, 'kernel restarted while task was in flight; needs manual resume'), \
         updated_at = now(), finished_at = now() \
         WHERE status IN ('queued','running','waiting_approval','cancelling') AND finished_at IS NULL",
    )
    .execute(&pool)
    .await?
    .rows_affected();
    if interrupted > 0 {
        tracing::warn!("marked {interrupted} in-flight task(s) as interrupted after restart");
    }
    // Reset agent runtime statuses left over from a previous process.
    let _ = sqlx::query(
        "UPDATE pans_agent_profiles SET status = 'idle', current_task_id = NULL \
         WHERE status IN ('working','blocked') OR current_task_id IS NOT NULL",
    )
    .execute(&pool)
    .await;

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
        host_monitor,
        evolution: evolution.map(std::sync::Arc::new),
    };

    // WeCom adapter (optional; enabled when WECOM_* env vars are set).
    let wecom_state: Option<Arc<wecom::WecomState>> = match wecom::WecomConfig::from_env() {
        Some(cfg) => {
            wecom::ensure_schema(&state.pool).await?;
            let ws = Arc::new(wecom::WecomState::new(
                cfg,
                state.pool.clone(),
                state.http.clone(),
                Arc::new(state.clone()),
            ));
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
            // Queued chain dispatcher.
            tokio::spawn(scheduler::run_chain_dispatcher(st.clone()));
            // Memories v2: auto-ingest conversations + mine insights.
            tokio::spawn(ingest::run_ingest(st.clone()));
            tokio::spawn(mine::run_mine(st.clone()));
            // Self-evolution daily window loop (EVOLUTION_ENABLED gate, default off).
            tokio::spawn(evolution::run(st.clone(), evo));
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
        .route("/approvals", get(api::list_approvals))
        .route("/approvals/{id}/decide", post(api::decide_approval))
        .route("/memories", post(api::create_memory))
        .route("/memories/mine", post(api::memories_mine))
        .route("/memories/mined", get(api::list_mined_memories))
        .route("/memories/recall", get(api::memories_recall))
        .route("/memories/search", get(api::search_memories))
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
        .route("/hosts/memory", get(api::host_memory))
        .route("/evolution/report", get(api::evolution_report))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            api::api_auth,
        ));

    // Frontend static serving is intentionally not mounted yet (kernel is
    // API/MCP-only until the operator wires the dashboard); keep the service
    // construction so enabling it is a one-line merge into the router.
    #[allow(unused_variables, reason = "frontend serving awaits operator enablement")]
    let index = PathBuf::from(&cfg.frontend_dir).join("index.html");
    let _static_service = ServeDir::new(&cfg.frontend_dir).fallback(ServeFile::new(index));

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

    let app = Router::new()
        .route("/healthz", any(legacy_moved))
        .route("/mcp", any(legacy_moved))
        .route("/api/{*rest}", any(legacy_moved))
        .route("/pans/healthz", get(api::health))
        .nest("/pans/api", api_routes)
        .merge(mcp_routes)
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

    axum::serve(listener, app).await?;
    if let Some(p) = otel_provider {
        let _ = p.shutdown();
    }
    Ok(())
}
