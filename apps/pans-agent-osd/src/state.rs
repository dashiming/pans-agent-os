use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub pool: PgPool,
    pub http: reqwest::Client,
    pub herdr: crate::herdr::HerdrCore,
    pub plugins: crate::plugins::PluginManager,
    pub obscura: crate::obscura::Obscura,
    pub host_monitor: crate::hosts::HostMonitor,
    /// Evolution PR listing + creation client; Some when GITHUB_TOKEN and
    /// EVOLUTION_GITHUB_REPO are both set. Built once in main and shared with
    /// the report endpoint and the ship trigger.
    pub evolution: Option<Arc<crate::evolution::GitHubEvolution>>,
}

#[derive(Debug)]
pub struct ApiError(pub String);

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ApiError {}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        ApiError(format!("database error: {e}"))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(e.to_string())
    }
}

impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        ApiError(format!("http error: {e}"))
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError(format!("json error: {e}"))
    }
}

impl axum::response::IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({"error": self.0})),
        )
            .into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
