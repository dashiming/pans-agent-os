mod agent;
mod api;
mod config;
mod events;
mod mcp;
mod state;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use axum::middleware;
use axum::routing::{get, patch, post};
use axum::Router;
use sqlx::postgres::PgPoolOptions;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::config::Config;
use crate::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "agent_osd=info,tower_http=warn".into()),
        )
        .init();

    let cfg = Config::from_env();
    let workspace = PathBuf::from(&cfg.workspace_dir);
    std::fs::create_dir_all(&workspace).context("create workspace dir")?;
    std::fs::create_dir_all(&cfg.artifacts_dir).context("create artifacts dir")?;

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&cfg.database_url)
        .await
        .with_context(|| format!("connect to {}", cfg.database_url))?;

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

    // Crash recovery: never blindly replay a task whose side effects are unknown.
    let interrupted = sqlx::query(
        "UPDATE tasks SET status = 'interrupted', \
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

    let state = AppState {
        cfg: Arc::new(cfg.clone()),
        pool,
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?,
    };

    // Backfill embeddings for memories written before the embedding service was enabled.
    if std::env::var("EMBEDDING_API_URL")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        let st = state.clone();
        tokio::spawn(async move {
            let rows: Vec<(uuid::Uuid, String)> = match sqlx::query_as(
                "SELECT id, content FROM memories WHERE embedding IS NULL ORDER BY created_at",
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
                        "UPDATE memories SET embedding = $2::vector, embedding_dim = $3, \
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
        .route("/agents/{id}", patch(api::update_agent))
        .route("/tasks", post(api::create_task).get(api::list_tasks))
        .route("/tasks/{id}", get(api::get_task))
        .route("/tasks/{id}/events", get(api::task_events))
        .route("/tasks/{id}/cancel", post(api::cancel_task))
        .route("/approvals", get(api::list_approvals))
        .route("/approvals/{id}/decide", post(api::decide_approval))
        .route("/memories", post(api::create_memory))
        .route("/memories/search", get(api::search_memories))
        .route("/artifacts", get(api::list_artifacts))
        .route("/stats", get(api::stats))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            api::api_auth,
        ));

    let index = PathBuf::from(&cfg.frontend_dir).join("index.html");
    let static_service = ServeDir::new(&cfg.frontend_dir).fallback(ServeFile::new(index));

    let app = Router::new()
        .route("/healthz", get(api::health))
        .nest("/api", api_routes)
        .route("/mcp", post(api::mcp_handler))
        .fallback_service(static_service)
        .layer(CorsLayer::permissive())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&cfg.bind)
        .await
        .with_context(|| format!("bind {}", cfg.bind))?;
    tracing::info!("agent-osd listening on http://{}", cfg.bind);
    tracing::info!(
        "hermes_api_url={} workspace={} frontend={}",
        if cfg.hermes_api_url.is_empty() { "(unset)" } else { &cfg.hermes_api_url },
        cfg.workspace_dir,
        cfg.frontend_dir
    );

    axum::serve(listener, app).await?;
    Ok(())
}
