use std::collections::HashMap;

use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::agent;
use crate::events::{append_event, complete_task};
use crate::mcp;
use crate::models;
use crate::state::{ApiError, ApiResult, AppState};

pub async fn api_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let token = state.cfg.api_token.clone();
    if !token.is_empty() {
        let ok = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(|h| h == format!("Bearer {token}"))
            .unwrap_or(false);
        if !ok {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    }
    next.run(req).await
}

fn client_error(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": msg.into()})),
    )
        .into_response()
}

pub async fn health(State(state): State<AppState>) -> Response {
    let db_ok = sqlx::query_scalar::<_, bool>("SELECT true")
        .fetch_one(&state.pool)
        .await
        .is_ok();
    let body = json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "db": db_ok,
        "hermes_configured": !state.cfg.hermes_api_url.is_empty(),
        "version": env!("CARGO_PKG_VERSION"),
    });
    let code = if db_ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (code, Json(body)).into_response()
}

pub async fn list_agents(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT id, name, kind, enabled, config, created_at, status, current_task_id, last_heartbeat, workspace, session_key, model_endpoint_id, model_name, host FROM pans_agent_profiles WHERE deleted_at IS NULL ORDER BY id) t",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

/// Per-agent context window usage, compression cadence and early warnings.
pub async fn agent_context(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let agents: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT id, name, kind, enabled, model_endpoint_id, model_name FROM pans_agent_profiles WHERE deleted_at IS NULL AND enabled ORDER BY id) t",
    )
    .fetch_one(&state.pool)
    .await?;
    let endpoints: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT id, models FROM pans_model_endpoints) t",
    )
    .fetch_one(&state.pool)
    .await?;
    let stats: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT agent_id, \
                COUNT(*)::int8, \
                COUNT(DISTINCT session_id)::int8, \
                COALESCE(SUM(sess), 0)::int8, \
                COALESCE(MAX(sess), 0)::int8 \
         FROM (SELECT agent_id, session_id, \
                      SUM(char_length(prompt) + char_length(coalesce(result, ''))) / 4 AS sess \
               FROM pans_tasks GROUP BY agent_id, session_id) x \
         GROUP BY agent_id",
    )
    .fetch_all(&state.pool)
    .await?;
    let stat_map: std::collections::HashMap<String, (i64, i64, i64, i64)> = stats
        .into_iter()
        .map(|(id, msgs, sessions, total, max)| (id, (msgs, sessions, total, max)))
        .collect();
    let ep_models: std::collections::HashMap<String, Value> = endpoints
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    let id = e.get("id")?.as_str()?.to_string();
                    Some((id, e.get("models").cloned().unwrap_or(Value::Null)))
                })
                .collect()
        })
        .unwrap_or_default();
    let overflow_rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT agent_id, bool_or(recover_retry_count > 0 OR COALESCE(error, '') ~* $1) FROM pans_tasks GROUP BY agent_id",
    )
    .bind(crate::ingest::OVERFLOW_RE)
    .fetch_all(&state.pool)
    .await?;
    let overflow_map: std::collections::HashMap<String, bool> = overflow_rows.into_iter().collect();
    let mut out = Vec::new();
    if let Some(arr) = agents.as_array() {
        for a in arr {
            let id = a.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let model_name = a.get("model_name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let ep_id = a.get("model_endpoint_id").and_then(|v| v.as_str()).unwrap_or("");
            let limit = ep_models
                .get(ep_id)
                .and_then(|m| models::model_context_length(m, &model_name))
                .unwrap_or(131072)
                .clamp(8192, 2_000_000);
            let (messages, sessions, total_tokens, used) = stat_map
                .get(&id)
                .copied()
                .unwrap_or((0, 0, 0, 0));
            let pct = if limit > 0 { (used as f64 / limit as f64 * 100.0).round() as i64 } else { 0 };
            let avg_per_msg = if messages > 0 { total_tokens / messages } else { 0 };
            let turns_left = if avg_per_msg > 0 { ((limit - used).max(0) / avg_per_msg).max(0) } else { 0 };
            let status = if pct >= 95 { "critical" } else if pct >= 80 { "warn" } else { "ok" };
            let peak_session = used;
            let turns_to_limit = if avg_per_msg > 0 {
                ((limit as f64 * 0.8) / avg_per_msg as f64).floor() as i64
            } else {
                0
            };
            let overflow_observed = overflow_map.get(&id).copied().unwrap_or(false);
            let effective_limit = if overflow_observed {
                ((limit as f64).min((peak_session as f64 * 1.25).ceil())) as i64
            } else {
                limit
            };
            out.push(json!({
                "agent_id": id,
                "name": a.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                "kind": a.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                "model": model_name,
                "context_limit": limit,
                "used_tokens": used,
                "total_tokens": total_tokens,
                "messages": messages,
                "sessions": sessions,
                "avg_tokens_per_msg": avg_per_msg,
                "turns_left": turns_left,
                "usage_pct": pct,
                "status": status,
                "turns_to_limit": turns_to_limit,
                "peak_session_tokens": peak_session,
                "overflow_observed": overflow_observed,
                "effective_limit": effective_limit,
            }));
        }
    }
    Ok(Json(json!({ "agents": out })))
}

async fn task_json(state: &AppState, id: Uuid) -> ApiResult<Option<Value>> {
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM \
         (SELECT t.*, EXISTS (SELECT 1 FROM pans_task_checkpoints c WHERE c.task_id = t.id) AS resumable \
          FROM pans_tasks t WHERE t.id = $1) t",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(row)
}

pub async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    if crate::lifecycle::shutting_down() {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "kernel is shutting down"})),
        )
            .into_response());
    }
    let input = body
        .get("input")
        .or_else(|| body.get("prompt"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if input.is_empty() {
        return Ok(client_error("input is required"));
    }
    let agent_id = body
        .get("agent")
        .or_else(|| body.get("agent_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("white")
        .to_string();
    let session_id = body
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 200);

    let idem = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or_else(|| {
            body.get("idempotency_key")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });

    if let Some(key) = &idem {
        let existing: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM pans_tasks WHERE idempotency_key = $1")
                .bind(key)
                .fetch_optional(&state.pool)
                .await?;
        if let Some(id) = existing {
            if let Some(t) = task_json(&state, id).await? {
                return Ok(Json(t).into_response());
            }
        }
    }

    let enabled: Option<bool> = sqlx::query_scalar("SELECT enabled FROM pans_agent_profiles WHERE id = $1 AND deleted_at IS NULL")
        .bind(&agent_id)
        .fetch_optional(&state.pool)
        .await?;
    match enabled {
        Some(true) => {}
        Some(false) => return Ok(client_error(format!("agent '{agent_id}' is disabled"))),
        None => return Ok(client_error(format!("unknown agent '{agent_id}'"))),
    }

    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pans_tasks \
         WHERE status IN ('queued','running','waiting_approval','cancelling') AND finished_at IS NULL \
         AND NOT (status = 'queued' AND parent_task_id IS NOT NULL)",
    )
    .fetch_one(&state.pool)
    .await?;
    if active >= state.cfg.max_active_tasks {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": format!("too many active tasks (max {})", state.cfg.max_active_tasks),
                "max_active_tasks": state.cfg.max_active_tasks
            })),
        )
            .into_response());
    }

    // Insert and creation event commit together: a queued task can never exist
    // without its task.created event, and `claimable = true` puts it in the
    // worker claim loop's view of the queue from the first instant.
    let id = Uuid::new_v4();
    {
        let mut tx = state.pool.begin().await?;
        sqlx::query(
            "INSERT INTO pans_tasks (id, agent_id, prompt, session_id, status, claimable, idempotency_key) \
             VALUES ($1,$2,$3,$4,'queued',true,$5)",
        )
        .bind(id)
        .bind(&agent_id)
        .bind(&input)
        .bind(&session_id)
        .bind(&idem)
        .execute(&mut *tx)
        .await?;
        crate::events::append_event_conn(
            &mut tx,
            id,
            "task.created",
            "user",
            json!({"agent": agent_id, "input": input}),
        )
        .await?;
        tx.commit().await?;
    }

    // P2: the task is queued; the worker process claims it (kernel never
    // executes tasks in-process anymore).
    let t = task_json(&state, id).await?;
    Ok((StatusCode::CREATED, Json(t.unwrap_or_else(|| json!({"id": id})))).into_response())
}

/// Validate + normalize a `cli` agent config: required resolvable `command`,
/// `args_template` defaulting to `{prompt}`, optional `env` and existing `cwd`.
pub(crate) fn validate_cli_config(config: &mut Value) -> Result<(), String> {
    if !config.is_object() {
        return Err("cli config must be an object".into());
    }
    let command = config
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if command.is_empty() {
        return Err("cli config requires 'command'".into());
    }
    if agent::resolve_command(&command).is_none() {
        return Err(format!("command not found: {command} (check PATH or install it first)"));
    }
    config["command"] = serde_json::json!(command);
    let args_template = config
        .get("args_template")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("{prompt}")
        .to_string();
    config["args_template"] = serde_json::json!(args_template);
    if let Some(env) = config.get("env").and_then(|v| v.as_str()) {
        config["env"] = serde_json::json!(env.trim());
    }
    if let Some(cwd) = config.get("cwd").and_then(|v| v.as_str()) {
        let cwd = cwd.trim();
        if !cwd.is_empty() {
            if !std::path::Path::new(cwd).is_dir() {
                return Err(format!("cwd is not a directory: {cwd}"));
            }
            config["cwd"] = serde_json::json!(cwd);
        }
    }
    Ok(())
}

pub async fn register_agent(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let kind_raw = body.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        || id.len() > 40
    {
        return Ok(client_error("id must be lowercase alphanumeric/-/_ (<=40 chars)"));
    }
    if name.is_empty() {
        return Ok(client_error("name is required"));
    }
    let Some(kind) = crate::kind::canonical_kind(kind_raw) else {
        return Ok(client_error(
            "kind must be one of: hermes, pi, session, cli, root (aliases: herdr, native)",
        ));
    };
    let kind = kind.to_string();
    let mut config = body.get("config").cloned().unwrap_or_else(|| json!({}));
    if !config.is_object() {
        config = json!({});
    }
    if kind == "cli" {
        if let Err(msg) = validate_cli_config(&mut config) {
            return Ok(client_error(msg));
        }
    }
    let enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    if kind == "session" {
        let target = config
            .get("agent")
            .or_else(|| config.get("harness"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(target) = target else {
            return Ok(client_error("常驻会话 requires config.agent (terminal agent: pi / codex / claude)"));
        };
        config["agent"] = json!(target);
    }
    let workspace = body
        .get("workspace")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            config
                .get("cwd")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        });
    let session_key = body
        .get("session_key")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            config
                .get("session")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        });
    sqlx::query(
        "INSERT INTO pans_agent_profiles (id, name, kind, config, enabled, workspace, session_key, host) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8) \
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, kind = EXCLUDED.kind, \
         config = EXCLUDED.config, enabled = EXCLUDED.enabled, \
         workspace = EXCLUDED.workspace, session_key = EXCLUDED.session_key, host = EXCLUDED.host, deleted_at = NULL",
    )
    .bind(&id)
    .bind(&name)
    .bind(kind)
    .bind(&config)
    .bind(enabled)
    .bind(&workspace)
    .bind(&session_key)
    .bind(&crate::models::local_machine_label(&state.cfg))
    .execute(&state.pool)
    .await?;
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM (SELECT id, name, kind, enabled, config, created_at, status, current_task_id, last_heartbeat, workspace, session_key, model_endpoint_id, model_name, host FROM pans_agent_profiles WHERE id = $1) t",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?;
    Ok((StatusCode::CREATED, Json(row.unwrap_or_else(|| json!({"id": id})))).into_response())
}

pub async fn update_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let enabled = body.get("enabled").and_then(|v| v.as_bool());
    let name = body.get("name").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    let kind_raw = body.get("kind").and_then(|v| v.as_str());
    let mut config = body.get("config").cloned();
    let workspace = body.get("workspace").and_then(|v| v.as_str());
    let session_key = body.get("session_key").and_then(|v| v.as_str());
    if enabled.is_none()
        && name.is_none()
        && kind_raw.is_none()
        && config.is_none()
        && workspace.is_none()
        && session_key.is_none()
    {
        return Ok(client_error(
            "nothing to update (enabled/name/kind/config/workspace/session_key)",
        ));
    }
    let existing_kind: Option<String> = sqlx::query_scalar("SELECT kind FROM pans_agent_profiles WHERE id = $1 AND deleted_at IS NULL")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?;
    let kind = match kind_raw {
        Some(k) => {
            let Some(canonical) = crate::kind::canonical_kind(k) else {
                return Ok(client_error(
                    "kind must be one of: hermes, pi, session, cli, root (aliases: herdr, native)",
                ));
            };
            if canonical == "session" {
                let mut cfg = config.take().unwrap_or_else(|| json!({}));
                if !cfg.is_object() {
                    cfg = json!({});
                }
                let target = cfg
                    .get("agent")
                    .or_else(|| cfg.get("harness"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let Some(target) = target else {
                    return Ok(client_error(
                        "常驻会话 requires config.agent (terminal agent: pi / codex / claude)",
                    ));
                };
                cfg["agent"] = json!(target);
                config = Some(cfg);
            }
            if canonical == "cli" {
                let mut cfg = config.take().unwrap_or_else(|| json!({}));
                if !cfg.is_object() {
                    cfg = json!({});
                }
                if let Err(msg) = validate_cli_config(&mut cfg) {
                    return Ok(client_error(msg));
                }
                config = Some(cfg);
            }
            Some(canonical)
        }
        None => {
            // Config-only update: keep an existing cli agent's config valid.
            if existing_kind.as_deref() == Some("cli") {
                if let Some(cfg) = config.as_mut() {
                    if let Err(msg) = validate_cli_config(cfg) {
                        return Ok(client_error(msg));
                    }
                }
            }
            None
        }
    };
    let updated = sqlx::query(
        "UPDATE pans_agent_profiles SET \
           enabled = COALESCE($2, enabled), \
           name = COALESCE($3, name), \
           kind = COALESCE($7, kind), \
           config = COALESCE($4, config), \
           workspace = COALESCE($5, workspace), \
           session_key = COALESCE($6, session_key) \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&id)
    .bind(enabled)
    .bind(&name)
    .bind(&config)
    .bind(&workspace)
    .bind(&session_key)
    .bind(kind.map(|k| k.to_string()))
    .execute(&state.pool)
    .await?
    .rows_affected();
    if updated == 0 {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "agent not found"}))).into_response());
    }
    // Disabling an agent can strand queued tasks it will never run: sweep them
    // to failed immediately (best-effort; the recovery loop re-checks anyway).
    if enabled == Some(false) {
        match crate::worker::fail_tasks_for_unavailable_agents(&state.pool).await {
            Ok(n) if n > 0 => {
                tracing::warn!("disabled agent '{id}': failed {n} queued task(s) that could no longer be claimed");
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("disabled agent '{id}': queued-task sweep failed: {e:#}"),
        }
    }
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM (SELECT id, name, kind, enabled, config, created_at, status, current_task_id, last_heartbeat, workspace, session_key, model_endpoint_id, model_name, host FROM pans_agent_profiles WHERE id = $1) t",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(Json(row.unwrap_or_else(|| json!({"id": id}))).into_response())
}

pub async fn delete_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let exists: Option<bool> = sqlx::query_scalar(
        "SELECT true FROM pans_agent_profiles WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await?;
    if exists.is_none() {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "agent not found"}))).into_response());
    }
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pans_tasks WHERE agent_id = $1 AND finished_at IS NULL \
         AND status IN ('queued','running','waiting_approval','cancelling')",
    )
    .bind(&id)
    .fetch_one(&state.pool)
    .await?;
    if active > 0 {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({"error": "agent has active task(s); cancel or wait before deleting"})),
        )
            .into_response());
    }
    let task_count: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_tasks WHERE agent_id = $1")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    let _ = sqlx::query("DELETE FROM pans_agent_links WHERE from_agent = $1 OR to_agent = $1")
        .bind(&id)
        .execute(&state.pool)
        .await;
    let soft = task_count > 0;
    if soft {
        sqlx::query(
            "UPDATE pans_agent_profiles SET deleted_at = now(), enabled = false, status = 'idle', \
             current_task_id = NULL WHERE id = $1",
        )
        .bind(&id)
        .execute(&state.pool)
        .await?;
    } else {
        sqlx::query("DELETE FROM pans_agent_profiles WHERE id = $1")
            .bind(&id)
            .execute(&state.pool)
            .await?;
    }
    // The agent is gone; sweep any queued tasks left behind (best-effort).
    match crate::worker::fail_tasks_for_unavailable_agents(&state.pool).await {
        Ok(n) if n > 0 => {
            tracing::warn!("deleted agent '{id}': failed {n} queued task(s) that could no longer be claimed");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("deleted agent '{id}': queued-task sweep failed: {e:#}"),
    }
    Ok(Json(json!({"deleted": id, "soft": soft})).into_response())
}

/// POST /agents/probe — resolve a locally installed CLI agent command and try
/// `--version` (read-only; no prompt is sent). Always HTTP 200; the verdict is
/// in the body's `ok`/`error` fields.
pub async fn probe_agent_command(
    State(_state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let command = body
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if command.is_empty() {
        return Ok(Json(json!({
            "ok": false,
            "command": command,
            "path": null,
            "version": null,
            "error": "command is required"
        })));
    }
    let Some(path) = agent::resolve_command(&command) else {
        return Ok(Json(json!({
            "ok": false,
            "command": command,
            "path": null,
            "version": null,
            "error": "command not found in PATH"
        })));
    };
    let mut cmd = tokio::process::Command::new(&path);
    cmd.arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (version, error) = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        cmd.output(),
    )
    .await
    {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).to_string();
            if text.trim().is_empty() {
                text = String::from_utf8_lossy(&out.stderr).to_string();
            }
            let line = text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .chars()
                .take(200)
                .collect::<String>();
            (Some(line), None)
        }
        Ok(Err(_)) => (None, Some("version check failed".to_string())),
        Err(_) => (None, Some("version check timed out".to_string())),
    };
    Ok(Json(json!({
        "ok": true,
        "command": command,
        "path": path,
        "version": version,
        "error": error
    })))
}

pub async fn host_memory(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(state.host_monitor.snapshot().await))
}

pub async fn list_plugins(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::plugins::list(&state).await?))
}

pub async fn get_plugin(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    match crate::plugins::status(&state, &id).await {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok((StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))).into_response()),
    }
}

pub async fn check_plugin(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    match crate::plugins::check(&state, &id).await {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok((StatusCode::BAD_GATEWAY, Json(json!({"error": format!("plugin check failed: {e}")}))).into_response()),
    }
}

pub async fn update_plugin(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let force = body.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    match crate::plugins::update(&state, &id, force).await {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok((StatusCode::BAD_GATEWAY, Json(json!({"error": format!("plugin update failed: {e}")}))).into_response()),
    }
}

pub async fn patch_plugin(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    match crate::plugins::patch(&state, &id, enabled).await {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok((StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))).into_response()),
    }
}

pub async fn start_pi_web(State(state): State<AppState>) -> ApiResult<Response> {
    match crate::plugins::pi_web_start(&state).await {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok((StatusCode::BAD_GATEWAY, Json(json!({"error": format!("pi-web start failed: {e}")}))).into_response()),
    }
}

pub async fn stop_pi_web(State(state): State<AppState>) -> ApiResult<Response> {
    match crate::plugins::pi_web_stop(&state).await {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok((StatusCode::BAD_GATEWAY, Json(json!({"error": format!("pi-web stop failed: {e}")}))).into_response()),
    }
}

pub async fn magpie_status(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::models::magpie_status(&state).await?))
}

pub async fn list_models(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(models::list_models(&state).await?))
}

pub async fn scan_models(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    models::scan(&state, &body).await?;
    Ok(Json(models::list_models(&state).await?))
}

pub async fn refresh_models(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    models::refresh_all(&state).await?;
    Ok(Json(models::list_models(&state).await?))
}

pub async fn add_model_endpoint(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    match models::add_endpoint(&state, &body).await? {
        Ok(v) => Ok((StatusCode::CREATED, Json(v)).into_response()),
        Err(e) => Ok(client_error(e)),
    }
}

pub async fn update_model_endpoint(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    match models::update_endpoint(&state, id, &body).await? {
        Some(v) => Ok(Json(v).into_response()),
        None => Ok((StatusCode::NOT_FOUND, Json(json!({"error": "endpoint not found"}))).into_response()),
    }
}

pub async fn delete_model_endpoint(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    if models::delete_endpoint(&state, id).await? {
        Ok(Json(json!({"deleted": id})).into_response())
    } else {
        Ok((StatusCode::NOT_FOUND, Json(json!({"error": "endpoint not found"}))).into_response())
    }
}

pub async fn assign_agent_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    match models::assign_model(&state, &id, &body).await? {
        Ok(v) => Ok(Json(v).into_response()),
        Err(e) => Ok(client_error(e)),
    }
}

pub async fn list_sessions(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
           SELECT t.session_id, \
                  COALESCE(max(st.title), (array_agg(t.prompt ORDER BY t.created_at ASC))[1]) AS title, \
                  (array_agg(t.agent_id ORDER BY t.created_at DESC))[1] AS last_agent, \
                  (array_agg(t.status ORDER BY t.created_at DESC))[1] AS last_status, \
                  count(*) AS task_count, \
                  min(t.created_at) AS created_at, \
                  max(t.created_at) AS last_activity \
           FROM pans_tasks t \
           LEFT JOIN pans_sessions st ON st.session_id = t.session_id \
           WHERE t.session_id IS NOT NULL AND t.session_id <> '' \
           GROUP BY t.session_id \
           ORDER BY max(t.created_at) DESC \
           LIMIT 100 \
         ) t",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn rename_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let title: String = body
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(120)
        .collect();
    let exists: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_tasks WHERE session_id = $1")
        .bind(&session_id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "session not found" })),
        )
            .into_response());
    }
    if title.is_empty() {
        sqlx::query("DELETE FROM pans_sessions WHERE session_id = $1")
            .bind(&session_id)
            .execute(&state.pool)
            .await?;
        return Ok(Json(json!({ "session_id": session_id, "title": null })).into_response());
    }
    sqlx::query(
        "INSERT INTO pans_sessions (session_id, title, updated_at) VALUES ($1, $2, now()) \
         ON CONFLICT (session_id) DO UPDATE SET title = EXCLUDED.title, updated_at = now()",
    )
    .bind(&session_id)
    .bind(&title)
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({ "session_id": session_id, "title": title })).into_response())
}

pub async fn delete_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pans_tasks WHERE session_id = $1 AND status IN ('queued','running','waiting_approval','cancelling')",
    )
    .bind(&session_id)
    .fetch_one(&state.pool)
    .await?;
    if active > 0 {
        return Err(internal_error("该对话还有正在运行的任务，请先停止或等待完成后再删除"));
    }
    let res = sqlx::query("DELETE FROM pans_tasks WHERE session_id = $1")
        .bind(&session_id)
        .execute(&state.pool)
        .await?;
    let _ = sqlx::query("DELETE FROM pans_sessions WHERE session_id = $1")
        .bind(&session_id)
        .execute(&state.pool)
        .await;
    Ok(Json(serde_json::json!({ "deleted": res.rows_affected(), "session_id": session_id })))
}

pub async fn list_links(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT id, from_agent, to_agent, label, created_at FROM pans_agent_links ORDER BY created_at, id) t",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn create_link(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let from = body
        .get("from_agent")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let to = body
        .get("to_agent")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let label = body
        .get("label")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if from.is_empty() || to.is_empty() || from == to {
        return Ok(client_error("from_agent and to_agent are required and must differ"));
    }
    let existing: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pans_agent_profiles WHERE id = $1 OR id = $2")
            .bind(&from)
            .bind(&to)
            .fetch_one(&state.pool)
            .await?;
    if existing < 2 {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "agent not found"}))).into_response());
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO pans_agent_links (from_agent, to_agent, label) VALUES ($1,$2,$3) \
         ON CONFLICT (from_agent, to_agent) DO UPDATE SET label = EXCLUDED.label RETURNING id",
    )
    .bind(&from)
    .bind(&to)
    .bind(&label)
    .fetch_one(&state.pool)
    .await?;
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM (SELECT id, from_agent, to_agent, label, created_at FROM pans_agent_links WHERE id = $1) t",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    Ok((StatusCode::CREATED, Json(row.unwrap_or_else(|| json!({"id": id})))).into_response())
}

pub async fn delete_link(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let n = sqlx::query("DELETE FROM pans_agent_links WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "link not found"}))).into_response());
    }
    Ok(Json(json!({"deleted": id})).into_response())
}

pub async fn list_tasks(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let limit = q
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .min(500) as i64;
    let session = q
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT t.id, t.agent_id, t.prompt, t.status, t.run_id, t.session_id, t.result, t.error, \
                 t.created_at, t.updated_at, t.finished_at, \
                 EXISTS (SELECT 1 FROM pans_task_checkpoints c WHERE c.task_id = t.id) AS resumable \
          FROM pans_tasks t WHERE ($2 = '' OR t.session_id = $2) ORDER BY t.created_at DESC LIMIT $1) t",
    )
    .bind(limit)
    .bind(&session)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn get_task(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    match task_json(&state, id).await? {
        Some(t) => Ok(Json(t).into_response()),
        None => Ok((StatusCode::NOT_FOUND, Json(json!({"error": "task not found"}))).into_response()),
    }
}

pub async fn task_events(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let after = q.get("after").and_then(|v| v.as_i64()).unwrap_or(0);
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT seq, ts, actor, kind, payload FROM pans_task_events \
          WHERE task_id = $1 AND seq > $2 ORDER BY seq) t",
    )
    .bind(id)
    .bind(after)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn cancel_task(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let row: Option<(String, Option<String>, String, String)> = sqlx::query_as(
        "SELECT t.status, t.run_id, t.agent_id, COALESCE(p.kind, t.agent_id) \
         FROM pans_tasks t LEFT JOIN pans_agent_profiles p ON p.id = t.agent_id \
         WHERE t.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((status, run_id, agent_id, kind)) = row else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "task not found"}))).into_response());
    };
    let _ = &agent_id;
    if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "interrupted") {
        return Ok(Json(task_json(&state, id).await?.unwrap_or(json!({}))).into_response());
    }
    // COALESCE can yield agent_id (not a kind) for tasks without a profile; unknown kinds fall through to the default branch.
    let kind = crate::kind::canonical_kind(&kind).unwrap_or(kind.as_str());
    if kind == "hermes" {
        if let Some(rid) = run_id {
            let base = state.cfg.hermes_api_url.trim_end_matches('/').to_string();
            if !base.is_empty() {
                let _ = state
                    .http
                    .post(format!("{base}/v1/runs/{rid}/stop"))
                    .bearer_auth(&state.cfg.hermes_api_key)
                    .send()
                    .await;
            }
            sqlx::query("UPDATE pans_tasks SET status='cancelling', updated_at=now() WHERE id=$1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        } else {
            complete_task(&state, id, "cancelled", None, Some("cancelled by user")).await?;
        }
    } else if kind == "pi" {
        if run_id.is_some() {
            // The pi watcher polls task status, sends {"type":"abort"} and completes the task.
            sqlx::query("UPDATE pans_tasks SET status='cancelling', updated_at=now() WHERE id=$1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        } else {
            complete_task(&state, id, "cancelled", None, Some("cancelled by user")).await?;
        }
    } else if kind == "session" {
        if run_id.is_some() {
            // The Herdr watcher polls task status, sends ctrl+c and completes the task.
            sqlx::query("UPDATE pans_tasks SET status='cancelling', updated_at=now() WHERE id=$1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        } else {
            complete_task(&state, id, "cancelled", None, Some("cancelled by user")).await?;
        }
    } else if kind == "cli" {
        if run_id.is_some() {
            // The cli watcher polls task status, kills the process and completes the task.
            sqlx::query("UPDATE pans_tasks SET status='cancelling', updated_at=now() WHERE id=$1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        } else {
            complete_task(&state, id, "cancelled", None, Some("cancelled by user")).await?;
        }
    } else if kind == "root" {
        if run_id.is_some() {
            // The root executor polls task status, kills the process and completes the task.
            sqlx::query("UPDATE pans_tasks SET status='cancelling', updated_at=now() WHERE id=$1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        } else {
            complete_task(&state, id, "cancelled", None, Some("cancelled by user")).await?;
        }
    } else {
        complete_task(&state, id, "cancelled", None, Some("cancelled by user")).await?;
    }
    append_event(&state.pool, id, "cancel.requested", "user", json!({})).await?;
    Ok(Json(task_json(&state, id).await?.unwrap_or(json!({}))).into_response())
}

/// Resume an interrupted task from its LLM checkpoint. Only root (White) LLM
/// tasks write checkpoints, so anything else must use retry instead.
pub async fn resume_task(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    if crate::lifecycle::shutting_down() {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "kernel is shutting down"})),
        )
            .into_response());
    }
    let task: Option<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT agent_id, prompt, session_id, status FROM pans_tasks WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((agent_id, _prompt, _session_id, status)) = task else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "task not found"}))).into_response());
    };
    if status != "interrupted" {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({"error": format!("only interrupted tasks can be resumed (current status: {status})")})),
        )
            .into_response());
    }
    let profile: Option<(String, String, String)> = sqlx::query_as(
        "SELECT COALESCE(p.kind, ''), COALESCE(p.model_name, ''), COALESCE(e.base_url, '') \
         FROM pans_agent_profiles p \
         LEFT JOIN pans_model_endpoints e ON e.id = p.model_endpoint_id \
         WHERE p.id = $1 AND p.deleted_at IS NULL",
    )
    .bind(&agent_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((kind_raw, model_name, base_url)) = profile else {
        return Ok(client_error(format!("unknown agent '{agent_id}'")));
    };
    if crate::kind::canonical_kind(&kind_raw) != Some("root") {
        return Ok(client_error(
            "checkpoint resume currently supports White (root) LLM tasks only",
        ));
    }
    if model_name.trim().is_empty() || base_url.trim().is_empty() {
        return Ok(client_error(
            "White has no model endpoint assigned; assign a model before resuming",
        ));
    }
    let checkpoint: Option<Value> =
        sqlx::query_scalar("SELECT messages FROM pans_task_checkpoints WHERE task_id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?;
    let checkpoint_len = checkpoint
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    if checkpoint_len == 0 {
        return Ok(client_error(
            "no checkpoint available for this task; use retry instead",
        ));
    }
    // Atomic transition: a concurrent resume or cancellation must lose one
    // side. The requeue re-arms the claim fence (claimable = true) and clears
    // the stale claim generation (claim_token = NULL), and the task.resumed
    // event commits in the same transaction so the requeued task and its
    // event are never observed apart.
    {
        let mut tx = state.pool.begin().await?;
        let moved = sqlx::query(
            "UPDATE pans_tasks SET status = 'queued', claimable = true, claim_token = NULL, \
             error = NULL, result = NULL, run_id = NULL, \
             finished_at = NULL, updated_at = now() \
             WHERE id = $1 AND status = 'interrupted'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if moved != 1 {
            tx.rollback().await?;
            return Ok((
                StatusCode::CONFLICT,
                Json(json!({"error": "task is no longer interrupted"})),
            )
                .into_response());
        }
        crate::events::append_event_conn(
            &mut tx,
            id,
            "task.resumed",
            "user",
            json!({"from_status": "interrupted", "checkpoint_messages": checkpoint_len}),
        )
        .await?;
        tx.commit().await?;
    }

    // P2: requeued; the worker claims it and root.rs replays from the checkpoint.
    Ok((
        StatusCode::ACCEPTED,
        Json(task_json(&state, id).await?.unwrap_or_else(|| json!({"id": id}))),
    )
        .into_response())
}

pub async fn list_approvals(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let status = q
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("pending");
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT id, task_id, tool_call_id, kind, status, external_id, payload, decided_by, decided_at, \
                 expires_at, created_at \
          FROM pans_approval_requests WHERE ($1 = 'all' OR status = $1) ORDER BY created_at DESC LIMIT 200) t",
    )
    .bind(status)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn decide_approval(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let decision = body
        .get("choice")
        .or_else(|| body.get("decision"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    let approved = matches!(decision.as_str(), "approve" | "approved" | "once" | "allow");
    if !approved && !matches!(decision.as_str(), "deny" | "denied" | "reject") {
        return Ok(client_error("choice must be approve or deny"));
    }
    let decided_by = body
        .get("decided_by")
        .and_then(|v| v.as_str())
        .unwrap_or("user")
        .to_string();

    let row: Option<(String, String, Option<Uuid>, Option<String>, Value)> = sqlx::query_as(
        "SELECT kind, status, tool_call_id, external_id, payload FROM pans_approval_requests WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((kind, status, tool_call_id, external_id, payload)) = row else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "approval not found"}))).into_response());
    };
    if status != "pending" {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({"error": format!("approval already {status}")})),
        )
            .into_response());
    }

    let mut extra = json!({});
    if kind == "tool" {
        if let Some(tcid) = tool_call_id {
            if approved {
                match mcp::execute_approved_write(&state, tcid).await {
                    Ok(v) => extra = v,
                    Err(e) => {
                        return Ok((
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": e.to_string()})),
                        )
                            .into_response())
                    }
                }
            } else {
                mcp::mark_tool_denied(&state, tcid).await?;
            }
        }
    } else if kind == "hermes" {
        let run_id = external_id
            .as_deref()
            .and_then(|e| e.split(':').next())
            .unwrap_or("")
            .to_string();
        let request_id = payload
            .get("request_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let base = state.cfg.hermes_api_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "hermes is not configured"})),
            )
                .into_response());
        }
        let mut req = json!({"choice": if approved { "once" } else { "deny" }});
        if let Some(rid) = &request_id {
            req["request_id"] = json!(rid);
        }
        let resp = state
            .http
            .post(format!("{base}/v1/runs/{run_id}/approval"))
            .bearer_auth(&state.cfg.hermes_api_key)
            .json(&req)
            .send()
            .await?;
        let st = resp.status();
        let txt = resp.text().await.unwrap_or_default();
        if !st.is_success() {
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": format!("hermes approval failed: HTTP {st} {txt}")})),
            )
                .into_response());
        }
        extra = json!({"hermes": txt});
    } else if kind == "herdr" {
        let target = payload
            .get("agent")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let session = payload.get("session").and_then(|v| v.as_str());
        if target.is_empty() {
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Herdr approval payload missing agent"})),
            )
                .into_response());
        }
        let key = if approved { "enter" } else { "esc" };
        match crate::herdr::send_keys(&state.cfg.herdr_bin, session, &target, &[key]).await {
            Ok(out) => extra = json!({"herdr": out}),
            Err(e) => {
                return Ok((
                    StatusCode::BAD_GATEWAY,
                    Json(json!({"error": format!("Herdr send-keys failed: {e}")})),
                )
                    .into_response())
            }
        }
    }

    let new_status = if approved { "approved" } else { "denied" };
    sqlx::query(
        "UPDATE pans_approval_requests SET status=$2, decided_by=$3, decided_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(new_status)
    .bind(&decided_by)
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({"id": id, "status": new_status, "decided_by": decided_by, "result": extra})).into_response())
}

pub async fn create_memory(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let content = body
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if content.is_empty() {
        return Ok(client_error("content is required"));
    }
    let memory_type = body
        .get("memory_type")
        .and_then(|v| v.as_str())
        .unwrap_or("note")
        .to_string();
    let metadata = body.get("metadata").cloned().unwrap_or_else(|| json!({}));
    let (id, embedded) = insert_memory(&state, &content, &memory_type, &metadata).await?;
    Ok((StatusCode::CREATED, Json(json!({"id": id, "embedded": embedded}))).into_response())
}

/// Shared by REST and the MCP `memory_write` tool.
pub(crate) async fn insert_memory(
    state: &AppState,
    content: &str,
    memory_type: &str,
    metadata: &Value,
) -> ApiResult<(Uuid, bool)> {
    let embedding = embed_text(content).await;
    let embedded = embedding.is_some();
    let id = Uuid::new_v4();

    match embedding {
        Some(vec) => {
            let vec_val = pgvector::Vector::from(vec.clone());
            sqlx::query(
                "INSERT INTO pans_memories (id, content, memory_type, metadata, embedding, embedding_model, embedding_dim, embedding_profile_id) \
                 VALUES ($1,$2,$3,$4,$5::vector,$6,$7,'default')",
            )
            .bind(id)
            .bind(content)
            .bind(memory_type)
            .bind(metadata)
            .bind(vec_val)
            .bind(std::env::var("EMBEDDING_MODEL").unwrap_or_default())
            .bind(vec.len() as i32)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO pans_memories (id, content, memory_type, metadata) VALUES ($1,$2,$3,$4)",
            )
            .bind(id)
            .bind(content)
            .bind(memory_type)
            .bind(metadata)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok((id, embedded))
}

pub(crate) async fn embed_text(text: &str) -> Option<Vec<f32>> {
    let url = std::env::var("EMBEDDING_API_URL").ok()?;
    let key = std::env::var("EMBEDDING_API_KEY").unwrap_or_default();
    let model = std::env::var("EMBEDDING_MODEL").ok()?;
    if url.is_empty() || model.is_empty() {
        return None;
    }
    let client = reqwest::Client::new();
    let mut req = client.post(&url).json(&json!({"model": model, "input": text}));
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    let arr = v.get("data")?.get(0)?.get("embedding")?.as_array()?;
    let out: Vec<f32> = arr.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Validate and split the body of PATCH /pans/api/memories/{id}. Each field
/// keeps its "provided but invalid" and "absent" states distinct: a field
/// with a wrong JSON type is an error, an absent key means "leave unchanged".
fn parse_memory_update(
    body: &Value,
) -> Result<(Option<String>, Option<String>, Option<Value>, Option<bool>), String> {
    let field = |key: &str| -> Result<Option<&Value>, String> {
        match body.get(key) {
            None => Ok(None),
            Some(Value::Null) => Err(format!("{key} must not be null")),
            Some(_) => Ok(body.get(key)),
        }
    };
    let content = match field("content")? {
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "content must be a string".to_string())?
                .trim();
            if s.is_empty() {
                return Err("content must not be empty".to_string());
            }
            Some(s.to_string())
        }
        None => None,
    };
    let memory_type = match field("memory_type")? {
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "memory_type must be a string".to_string())?
                .trim();
            if s.is_empty() {
                return Err("memory_type must not be empty".to_string());
            }
            Some(s.to_string())
        }
        None => None,
    };
    if content.is_none() && memory_type.is_none() && field("metadata")?.is_none() && field("pinned")?.is_none() {
        return Err("nothing to update (content/memory_type/metadata/pinned)".to_string());
    }
    let metadata = match field("metadata")? {
        Some(v) => {
            if !v.is_object() {
                return Err("metadata must be an object".to_string());
            }
            Some(v.clone())
        }
        None => None,
    };
    let pinned = match field("pinned")? {
        Some(v) => Some(
            v.as_bool()
                .ok_or_else(|| "pinned must be a boolean".to_string())?,
        ),
        None => None,
    };
    Ok((content, memory_type, metadata, pinned))
}

/// Merge metadata per PATCH semantics: existing || provided (provided keys
/// win), then apply `pinned` if provided. `pinned` is stored in metadata
/// like list_memories expects (checked as 'true'/'1').
fn merge_memory_metadata(
    existing: &Value,
    provided: Option<&Value>,
    pinned: Option<bool>,
) -> Value {
    let existing = if existing.is_object() {
        existing
    } else {
        &json!({})
    };
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    if let Some(obj) = provided.and_then(|v| v.as_object()) {
        for (k, v) in obj {
            merged.insert(k.clone(), v.clone());
        }
    }
    if let Some(p) = pinned {
        merged.insert("pinned".to_string(), json!(p.to_string()));
    }
    Value::Object(merged)
}

/// PATCH /pans/api/memories/{id} — partial update used by the runtime's
/// memory_update tool. Metadata merges (provided keys override); changing
/// content re-embeds with the new text.
pub async fn update_memory(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let (content, memory_type, metadata, pinned) = match parse_memory_update(&body) {
        Ok(v) => v,
        Err(msg) => return Ok(client_error(msg)),
    };

    let existing: Option<(String, String, Value)> = sqlx::query_as(
        "SELECT memory_type, content, metadata FROM pans_memories WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((cur_type, cur_content, cur_metadata)) = existing else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "memory not found"}))).into_response());
    };

    let new_content = content.unwrap_or_else(|| cur_content.clone());
    let new_type = memory_type.unwrap_or(cur_type);
    let new_metadata = merge_memory_metadata(&cur_metadata, metadata.as_ref(), pinned);
    let content_changed = new_content != cur_content;

    let embedding = if content_changed {
        embed_text(&new_content).await
    } else {
        None
    };
    match embedding {
        Some(vec) => {
            let vec_val = pgvector::Vector::from(vec.clone());
            sqlx::query_as::<_, (String, String, Value, chrono::DateTime<chrono::Utc>)>(
                "UPDATE pans_memories \
                 SET content = $2, memory_type = $3, metadata = $4, \
                     embedding = $5::vector, embedding_model = $6, embedding_dim = $7, \
                     updated_at = now() \
                 WHERE id = $1 \
                 RETURNING memory_type, content, metadata, created_at",
            )
            .bind(id)
            .bind(&new_content)
            .bind(&new_type)
            .bind(&new_metadata)
            .bind(vec_val)
            .bind(std::env::var("EMBEDDING_MODEL").unwrap_or_default())
            .bind(vec.len() as i32)
            .fetch_one(&state.pool)
            .await?;
        }
        None => {
            if content_changed {
                // Content changed but no embedding service: null out the
                // stale vector; embedding_h is kept in sync by trigger.
                sqlx::query(
                    "UPDATE pans_memories \
                     SET content = $2, memory_type = $3, metadata = $4, \
                         embedding = NULL, embedding_model = NULL, embedding_dim = NULL, \
                         updated_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(&new_content)
                .bind(&new_type)
                .bind(&new_metadata)
                .execute(&state.pool)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE pans_memories \
                     SET memory_type = $2, metadata = $3, updated_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(&new_type)
                .bind(&new_metadata)
                .execute(&state.pool)
                .await?;
            }
        }
    }

    let row: (String, String, Value, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT memory_type, content, metadata, created_at FROM pans_memories WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({
        "id": id,
        "content": row.1,
        "memory_type": row.0,
        "metadata": row.2,
        "created_at": row.3,
    }))
    .into_response())
}

/// DELETE /pans/api/memories/{id} — used by the runtime's memory_delete tool.
pub async fn delete_memory(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let deleted: Option<Uuid> = sqlx::query_scalar("DELETE FROM pans_memories WHERE id = $1 RETURNING id")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    match deleted {
        Some(id) => Ok(Json(json!({"deleted": true, "id": id})).into_response()),
        None => Ok((StatusCode::NOT_FOUND, Json(json!({"error": "memory not found"}))).into_response()),
    }
}

/// Predicate excluding memories superseded via metadata.valid_until (an ISO
/// timestamp written by the runtime). The regex guard makes the timestamptz
/// cast safe: malformed/empty values are treated as non-expired, never an
/// error. Bind-parameter-free so it can be spliced into any query.
const NOT_EXPIRED_SQL: &str = "(metadata->>'valid_until' IS NULL OR metadata->>'valid_until' = '' \
     OR NOT ((metadata->>'valid_until') ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}' \
     AND (metadata->>'valid_until')::timestamptz <= now()))";

/// GET /pans/api/memories — list memories with optional filters for the
/// shared runtime memory client (preferences, global knowledge browsing).
/// Optional query params: memory_type, scope (metadata->>'scope'),
/// user_id (metadata->>'user_id'), tier (metadata->>'tier'), pinned,
/// include_expired=true|1 (expired memories are hidden by default),
/// limit (default 100, 1..200).
pub async fn list_memories(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let param = |key: &str| -> Option<String> {
        q.get(key)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let memory_type = param("memory_type");
    let scope = param("scope");
    let user_id = param("user_id");
    let tier = param("tier");
    let include_expired = param("include_expired")
        .map(|v| matches!(v.as_str(), "true" | "1"))
        .unwrap_or(false);
    let pinned = param("pinned")
        .map(|v| matches!(v.as_str(), "true" | "1"))
        .unwrap_or(false);
    let limit: i64 = q
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(100)
        .clamp(1, 200);

    let mut conds: Vec<String> = Vec::new();
    let mut binds: Vec<String> = Vec::new();
    let mut next = 1;
    let bind = |expr: &str, value: String, conds: &mut Vec<String>, binds: &mut Vec<String>, next: &mut i32| {
        conds.push(format!("{expr} ${next}"));
        binds.push(value);
        *next += 1;
    };
    if let Some(v) = &memory_type {
        bind("memory_type = ", v.clone(), &mut conds, &mut binds, &mut next);
    }
    if let Some(v) = &scope {
        bind("metadata->>'scope' = ", v.clone(), &mut conds, &mut binds, &mut next);
    }
    if let Some(v) = &user_id {
        bind("metadata->>'user_id' = ", v.clone(), &mut conds, &mut binds, &mut next);
    }
    // Only the documented profile-layer values; an unrecognized tier would
    // otherwise surface as an operator regex error from Postgres.
    if let Some(v) = tier.filter(|v| matches!(v.as_str(), "core" | "stable" | "context" | "episodic" | "global")) {
        bind("metadata->>'tier' = ", v, &mut conds, &mut binds, &mut next);
    }
    if pinned {
        conds.push("metadata->>'pinned' IN ('true','1')".to_string());
    }
    if !include_expired {
        conds.push(NOT_EXPIRED_SQL.to_string());
    }

    let mut sql = "SELECT COALESCE(jsonb_agg(to_jsonb(t) - 'pinned'::text), '[]'::jsonb) FROM ( \
        SELECT id, content, memory_type, metadata, created_at, \
               (metadata->>'pinned' IN ('true','1')) AS pinned \
        FROM pans_memories".to_string();
    if !conds.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&conds.join(" AND "));
    }
    sql.push_str(&format!(" ORDER BY pinned DESC, created_at DESC LIMIT {limit}) t"));

    let mut query = sqlx::query_scalar::<_, Value>(&sql);
    for b in &binds {
        query = query.bind(b.as_str());
    }
    let rows: Value = query.fetch_one(&state.pool).await?;
    Ok(Json(rows))
}

/// Parse the body of POST /pans/api/memories/query: trimmed non-empty
/// `query`, optional memory_type / scope / user_id / tier filters (empty or
/// absent means no filter), optional `include_expired` bool (default false:
/// expired memories are hidden), and `limit` defaulting to 5, clamped to
/// 1..20.
fn parse_memories_query(body: &Value) -> Result<MemoriesQuery, String> {
    let query = body
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "query is required".to_string())?;
    let filter = |key: &str| {
        body.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Ok(MemoriesQuery {
        query: query.to_string(),
        memory_type: filter("memory_type"),
        scope: filter("scope"),
        user_id: filter("user_id"),
        tier: filter("tier"),
        include_expired: body
            .get("include_expired")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        limit: body
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v.clamp(1, 20) as i64)
            .unwrap_or(5),
    })
}

pub(crate) struct MemoriesQuery {
    pub query: String,
    pub memory_type: Option<String>,
    pub scope: Option<String>,
    pub user_id: Option<String>,
    pub tier: Option<String>,
    pub include_expired: bool,
    pub limit: i64,
}

/// POST /pans/api/memories/query — hybrid (vector + keyword, RRF-fused)
/// memory search with optional memory_type / metadata scope / user_id
/// filters, applied to both search legs. Used by the runtime's
/// memory_search tool and per-turn memory prefetch.
pub async fn memories_query(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let params = match parse_memories_query(&body) {
        Ok(p) => p,
        Err(msg) => return Ok(client_error(msg)),
    };
    let rows = query_memories_value(&state, &params).await?;
    Ok(Json(rows).into_response())
}

/// Hybrid search over pans_memories with optional filters: same semantic
/// (pgvector cosine, honoring the quantized halfvec candidate scan) +
/// keyword (FTS / pg_trgm / ILIKE) legs and RRF fusion as
/// `search_memories_value`, but both legs additionally respect
/// memory_type / metadata scope / user_id / tier filters and hides
/// superseded (valid_until-expired) memories unless include_expired.
pub(crate) async fn query_memories_value(
    state: &AppState,
    p: &MemoriesQuery,
) -> ApiResult<Value> {
    let like = format!("%{}%", p.query.replace('%', "\\%").replace('_', "\\_"));

    // Filter predicates shared by both legs. Numbering is explicit per leg
    // because the semantic leg reserves 1 or 2 vector params and the keyword
    // leg reserves query + Like params before the filters.
    let build_filters = |start: i32| -> (String, Vec<String>) {
        let mut n = start;
        let mut sql = String::new();
        let mut binds: Vec<String> = Vec::new();
        if let Some(v) = &p.memory_type {
            sql.push_str(&format!(" AND memory_type = ${n}"));
            binds.push(v.clone());
            n += 1;
        }
        if let Some(v) = &p.scope {
            sql.push_str(&format!(" AND metadata->>'scope' = ${n}"));
            binds.push(v.clone());
            n += 1;
        }
        if let Some(v) = &p.user_id {
            sql.push_str(&format!(" AND metadata->>'user_id' = ${n}"));
            binds.push(v.clone());
            n += 1;
        }
        if let Some(v) = p.tier.as_deref().filter(|v| {
            matches!(*v, "core" | "stable" | "context" | "episodic" | "global")
        }) {
            sql.push_str(&format!(" AND metadata->>'tier' = ${n}"));
            binds.push(v.to_string());
        }
        if !p.include_expired {
            sql.push_str(&format!(" AND {NOT_EXPIRED_SQL}"));
        }
        (sql, binds)
    };

    // Semantic leg: only when an embedding endpoint is configured.
    let vec_rows: Vec<Value> = if let Some(vec) = embed_text(&p.query).await {
        let vec_val = pgvector::Vector::from(vec);
        let (meta, filter_binds) = build_filters(if state.cfg.memory_quantized { 3 } else { 2 });
        let sql = if state.cfg.memory_quantized {
            format!(
                "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
                    SELECT id, content, memory_type, metadata, created_at, \
                           1 - (embedding <=> $1::vector) AS similarity \
                    FROM ( \
                        SELECT * FROM pans_memories \
                        WHERE embedding_h IS NOT NULL{meta} \
                        ORDER BY embedding_h <=> $2::halfvec LIMIT 120 \
                    ) cand \
                    ORDER BY similarity DESC LIMIT 40) t"
            )
        } else {
            format!(
                "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
                    SELECT id, content, memory_type, metadata, created_at, \
                           1 - (embedding <=> $1::vector) AS similarity \
                    FROM pans_memories \
                    WHERE embedding IS NOT NULL{meta} \
                    ORDER BY embedding <=> $1::vector LIMIT 40) t"
            )
        };
        let mut q = sqlx::query_scalar::<_, Value>(&sql);
        q = q.bind(vec_val.clone());
        if state.cfg.memory_quantized {
            q = q.bind(vec_val);
        }
        for b in &filter_binds {
            q = q.bind(b.as_str());
        }
        let rows: Value = q.fetch_one(&state.pool).await?;
        rows.as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };

    // Keyword leg: always run. FTS + pg_trgm + ILIKE, then the filters.
    let (kw_meta, kw_binds) = build_filters(3);
    let kw_sql = format!(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
            SELECT id, content, memory_type, metadata, created_at, \
                   GREATEST( \
                     ts_rank(to_tsvector('simple', content), websearch_to_tsquery('simple', $1)), \
                     similarity(content, $1), \
                     CASE WHEN content ILIKE $2 ESCAPE '\\' THEN 0.5 ELSE 0 END \
                   ) AS similarity \
            FROM pans_memories \
            WHERE (to_tsvector('simple', content) @@ websearch_to_tsquery('simple', $1) \
               OR content % $1 \
               OR similarity(content, $1) > 0.05 \
               OR content ILIKE $2 ESCAPE '\\'){kw_meta} \
            ORDER BY similarity DESC, created_at DESC LIMIT 40) t"
    );
    let mut kw_query = sqlx::query_scalar::<_, Value>(&kw_sql);
    kw_query = kw_query.bind(&p.query).bind(&like);
    for b in &kw_binds {
        kw_query = kw_query.bind(b.as_str());
    }
    let kw_rows: Value = match kw_query.fetch_one(&state.pool).await {
        Ok(v) => v,
        Err(_) => {
            // Defensive fallback: plain ILIKE if trgm/FTS fails (e.g. missing extension).
            let (fb_meta, fb_binds) = build_filters(3);
            let fb_sql = format!(
                "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
                    SELECT id, content, memory_type, metadata, created_at, 0.5 AS similarity \
                    FROM pans_memories WHERE content ILIKE $2 ESCAPE '\\'{fb_meta} \
                    ORDER BY created_at DESC LIMIT 40) t"
            );
            let mut q = sqlx::query_scalar::<_, Value>(&fb_sql).bind(&p.query).bind(&like);
            for b in &fb_binds {
                q = q.bind(b.as_str());
            }
            q.fetch_one(&state.pool).await?
        }
    };
    let mut kw_rows: Vec<Value> = kw_rows.as_array().cloned().unwrap_or_default();

    if vec_rows.is_empty() {
        kw_rows.truncate(p.limit as usize);
        return Ok(Value::Array(kw_rows));
    }

    // RRF fusion: score = sum over lists of 1/(60 + 1-based rank).
    use std::collections::HashMap;
    let mut fused: HashMap<Uuid, (Value, f64)> = HashMap::new();
    for (i, v) in vec_rows.iter().enumerate() {
        let id = v.get("id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok());
        if let Some(id) = id {
            fused.insert(id, (v.clone(), 1.0 / (60.0 + i as f64 + 1.0)));
        }
    }
    for (i, k) in kw_rows.iter().enumerate() {
        let id = k.get("id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok());
        let Some(id) = id else { continue };
        let rank_score = 1.0 / (60.0 + i as f64 + 1.0);
        match fused.get_mut(&id) {
            Some((_obj, score)) => *score += rank_score,
            None => {
                fused.insert(id, (k.clone(), rank_score));
            }
        }
    }
    let mut merged: Vec<(f64, Value)> = fused
        .into_values()
        .map(|(mut obj, score)| {
            obj.as_object_mut().map(|m| m.insert("rrf".into(), json!(score)));
            (score, obj)
        })
        .collect();
    merged.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    merged.truncate(p.limit as usize);
    Ok(Value::Array(merged.into_iter().map(|(_, v)| v).collect()))
}

pub async fn search_memories(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let query = q
        .get("q")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if query.trim().is_empty() {
        return Ok(Json(json!([])));
    }
    let rows = search_memories_value(&state, &query).await?;
    Ok(Json(rows))
}

/// Shared by REST and the MCP `memory_search` tool. Hybrid search: pgvector cosine
/// candidates + keyword candidates (FTS / pg_trgm / ILIKE) fused with Reciprocal Rank
/// Fusion, so keyword hits survive even when embeddings exist.
pub(crate) async fn search_memories_value(state: &AppState, query: &str) -> ApiResult<Value> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(json!([]));
    }
    let like = format!("%{}%", query.replace('%', "\\%").replace('_', "\\_"));

    // Semantic leg (only when an embedding endpoint is configured). When
    // MEMORY_QUANTIZED=on, the coarse candidate scan runs against the
    // half-precision mirror column (embedding_h, 2x smaller index) and the
    // top candidates are reranked with the full-precision vector column.
    let vec_rows: Vec<Value> = if let Some(vec) = embed_text(query).await {
        let vec_val = pgvector::Vector::from(vec);
        let sql = if state.cfg.memory_quantized {
            "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
                SELECT id, content, memory_type, metadata, created_at, \
                       1 - (embedding <=> $1::vector) AS similarity \
                FROM ( \
                    SELECT *, embedding <=> $2::halfvec AS coarse_dist \
                    FROM pans_memories WHERE embedding_h IS NOT NULL \
                    ORDER BY embedding_h <=> $2::halfvec LIMIT 120 \
                ) cand \
                ORDER BY similarity DESC LIMIT 40) t"
        } else {
            "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
                SELECT id, content, memory_type, metadata, created_at, \
                       1 - (embedding <=> $1::vector) AS similarity \
                FROM pans_memories WHERE embedding IS NOT NULL \
                ORDER BY embedding <=> $1::vector LIMIT 40) t"
        };
        let mut q = sqlx::query_scalar::<_, Value>(sql);
        if state.cfg.memory_quantized {
            q = q.bind(vec_val.clone()).bind(vec_val);
        } else {
            q = q.bind(vec_val);
        }
        let rows: Value = q.fetch_one(&state.pool).await?;
        rows.as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };

    // Keyword leg: always run. FTS for English/identifiers, pg_trgm + ILIKE for
    // Chinese substring/fuzzy matches.
    let kw_sql = "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
        SELECT id, content, memory_type, metadata, created_at, \
               GREATEST( \
                 ts_rank(to_tsvector('simple', content), websearch_to_tsquery('simple', $1)), \
                 similarity(content, $1), \
                 CASE WHEN content ILIKE $2 ESCAPE '\\' THEN 0.5 ELSE 0 END \
               ) AS similarity \
        FROM pans_memories \
        WHERE to_tsvector('simple', content) @@ websearch_to_tsquery('simple', $1) \
           OR content % $1 \
           OR similarity(content, $1) > 0.05 \
           OR content ILIKE $2 ESCAPE '\\' \
        ORDER BY similarity DESC, created_at DESC LIMIT 40) t";
    let kw_rows: Value = match sqlx::query_scalar(kw_sql)
        .bind(query)
        .bind(&like)
        .fetch_one(&state.pool)
        .await
    {
        Ok(v) => v,
        Err(_) => {
            // Defensive fallback: plain ILIKE if trgm/FTS expression fails (e.g. missing extension).
            sqlx::query_scalar(
                "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
                    SELECT id, content, memory_type, metadata, created_at, 0.5 AS similarity \
                    FROM pans_memories WHERE content ILIKE $1 ESCAPE '\\' \
                    ORDER BY created_at DESC LIMIT 40) t",
            )
            .bind(&like)
            .fetch_one(&state.pool)
            .await?
        }
    };
    let mut kw_rows: Vec<Value> = kw_rows.as_array().cloned().unwrap_or_default();

    if vec_rows.is_empty() {
        kw_rows.truncate(20);
        return Ok(Value::Array(kw_rows));
    }

    // RRF fusion: score = sum over lists of 1/(60 + 1-based rank).
    use std::collections::HashMap;
    let mut fused: HashMap<Uuid, (Value, f64)> = HashMap::new();
    for (i, v) in vec_rows.iter().enumerate() {
        let id = v.get("id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok());
        if let Some(id) = id {
            fused.insert(id, (v.clone(), 1.0 / (60.0 + i as f64 + 1.0)));
        }
    }
    for (i, k) in kw_rows.iter().enumerate() {
        let id = k.get("id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok());
        let Some(id) = id else { continue };
        let rank_score = 1.0 / (60.0 + i as f64 + 1.0);
        match fused.get_mut(&id) {
            Some((obj, score)) => {
                *score += rank_score;
                if obj.get("similarity").and_then(|s| s.as_f64()).is_none() {
                    if let Some(sim) = k.get("similarity").cloned() {
                        obj.as_object_mut().map(|m| m.insert("similarity".into(), sim));
                    }
                }
            }
            None => {
                let mut obj = k.clone();
                // Keyword-only items borrow vector-style similarity for the UI bar.
                if obj.get("similarity").and_then(|s| s.as_f64()).is_none() {
                    obj.as_object_mut()
                        .map(|m| m.insert("similarity".into(), json!(0.5)));
                }
                fused.insert(id, (obj, rank_score));
            }
        }
    }
    let mut merged: Vec<(f64, Value)> = fused
        .into_values()
        .map(|(mut obj, score)| {
            if let Some(sim) = obj.get("similarity").and_then(|s| s.as_f64()) {
                obj.as_object_mut().map(|m| {
                    m.insert("similarity".into(), json!(sim.clamp(0.0, 1.0)));
                });
            } else {
                obj.as_object_mut()
                    .map(|m| m.insert("similarity".into(), json!(0.5)));
            }
            obj.as_object_mut().map(|m| m.insert("rrf".into(), json!(score)));
            (score, obj)
        })
        .collect();
    merged.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    merged.truncate(20);
    Ok(Value::Array(merged.into_iter().map(|(_, v)| v).collect()))
}

pub async fn list_artifacts(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM \
         (SELECT id, task_id, path, sha256, size, mime, created_at FROM pans_artifacts ORDER BY created_at DESC LIMIT 200) t",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

pub async fn stats(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let tasks_by_status: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_object_agg(t.status, t.c), '{}'::jsonb) FROM \
         (SELECT status, count(*) AS c FROM pans_tasks GROUP BY status) t",
    )
    .fetch_one(&state.pool)
    .await?;
    let pending_approvals: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pans_approval_requests WHERE status = 'pending'")
            .fetch_one(&state.pool)
            .await?;
    let memories: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_memories")
        .fetch_one(&state.pool)
        .await?;
    let memories_embedded: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_memories WHERE embedding IS NOT NULL")
        .fetch_one(&state.pool)
        .await?;
    let memory_types: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_object_agg(t.memory_type, t.c), '{}'::jsonb) FROM \
         (SELECT memory_type, count(*) AS c FROM pans_memories GROUP BY memory_type) t",
    )
    .fetch_one(&state.pool)
    .await?;
    let tool_calls: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_tool_calls")
        .fetch_one(&state.pool)
        .await?;
    let artifacts: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_artifacts")
        .fetch_one(&state.pool)
        .await?;
    let agent_links: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_agent_links")
        .fetch_one(&state.pool)
        .await?;
    let conversation_chunks: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pans_memories WHERE source_task_id IS NOT NULL")
            .fetch_one(&state.pool)
            .await?;
    let mined_memories: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pans_memories WHERE mined = true")
            .fetch_one(&state.pool)
            .await?;
    let ingest_last_at: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(created_at)::text FROM pans_memories WHERE source_task_id IS NOT NULL",
    )
    .fetch_one(&state.pool)
    .await?;
    let last_mine_at: Option<String> = sqlx::query_scalar::<_, String>(
        "SELECT updated_at::text FROM pans_mine_state WHERE key = 'conversation' LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    Ok(Json(json!({
        "tasks_by_status": tasks_by_status,
        "pending_approvals": pending_approvals,
        "memories": memories,
        "memories_embedded": memories_embedded,
        "memory_types": memory_types,
        "tool_calls": tool_calls,
        "artifacts": artifacts,
        "agent_links": agent_links,
        "conversation_chunks": conversation_chunks,
        "mined_memories": mined_memories,
        "ingest_last_at": ingest_last_at,
        "last_mine_at": last_mine_at,
    })))
}

/// POST /pans/api/memories/mine — trigger a mining pass on demand.
pub async fn memories_mine(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let n = crate::mine::mine_once(&state).await?;
    Ok(Json(json!({"mined": n})))
}

/// GET /pans/api/memories/mined — mined insights (preference/habit/key_info) for the 对话分析 card.
pub async fn list_mined_memories(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object( \
           'id', id, 'content', content, 'memory_type', memory_type, \
           'created_at', created_at, 'source_agent_id', source_agent_id) \
         FROM pans_memories WHERE mined = true ORDER BY created_at DESC LIMIT 200",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!(rows)))
}

/// GET /pans/api/memories/recall?session_id=&q=&limit= — recovery digest for agents.
pub async fn memories_recall(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let session_id = q.get("session_id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let query = q.get("q").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if session_id.is_empty() {
        return Err(ApiError("session_id is required".into()));
    }
    let digest = crate::ingest::build_recall_digest(&state, &session_id, &query, 8000).await?;
    let memories = if query.trim().is_empty() {
        Value::Array(vec![])
    } else {
        crate::api::search_memories_value(&state, &query).await.unwrap_or(Value::Array(vec![]))
    };
    Ok(Json(json!({"digest": digest, "memories": memories})))
}

/// Normalize user-supplied knowledge tags: array of strings, or a
/// comma/newline-separated string. Trims, drops empties, dedupes.
fn normalize_tags(v: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |t: String| {
        let t = t.trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    };
    match v {
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push(s.to_string());
                }
            }
        }
        Some(Value::String(s)) => {
            for part in s.split([',', '，', '\n']) {
                push(part.to_string());
            }
        }
        _ => {}
    }
    out
}

/// GET /pans/api/knowledge?q=&limit= — user-authored long-term knowledge entries.
pub async fn list_knowledge(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let query = q.get("q").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let limit = q
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(100)
        .clamp(1, 200) as i64;
    let base = "SELECT id, content, metadata, created_at FROM pans_memories WHERE memory_type = 'knowledge'";
    type KnowledgeRow = (Uuid, String, Value, chrono::DateTime<chrono::Utc>);
    let rows: Vec<KnowledgeRow> = if query.is_empty() {
        let sql = format!("{base} ORDER BY created_at DESC LIMIT {limit}");
        sqlx::query_as::<_, KnowledgeRow>(&sql)
            .fetch_all(&state.pool)
            .await?
    } else {
        let like = format!("%{}%", query.replace('%', "\\%").replace('_', "\\_"));
        let sql = format!(
            "{base} AND (content ILIKE $1 ESCAPE '\\' \
             OR metadata->>'title' ILIKE $1 ESCAPE '\\') ORDER BY created_at DESC LIMIT {limit}"
        );
        sqlx::query_as::<_, KnowledgeRow>(&sql)
            .bind(&like)
            .fetch_all(&state.pool)
            .await?
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, content, metadata, created_at)| {
            let title = metadata
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            json!({
                "id": id,
                "title": title,
                "content": content,
                "tags": normalize_tags(metadata.get("tags")),
                "memory_type": "knowledge",
                "created_at": created_at.to_rfc3339(),
                "metadata": metadata,
            })
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

/// POST /pans/api/knowledge — add a user-authored knowledge entry.
pub async fn create_knowledge(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let content = body
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if content.is_empty() {
        return Ok(client_error("content is required"));
    }
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let tags = normalize_tags(body.get("tags"));
    let metadata = json!({"title": title, "tags": tags, "source": "console-knowledge-base"});
    let (id, embedded) = insert_memory(&state, &content, "knowledge", &metadata).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "embedded": embedded,
            "title": title,
            "content": content,
            "tags": tags,
            "created_at": chrono::Utc::now().to_rfc3339(),
        })),
    )
        .into_response())
}

/// DELETE /pans/api/knowledge/{id} — remove one knowledge entry.
pub async fn delete_knowledge(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid knowledge id"));
    };
    let deleted: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM pans_memories WHERE id = $1 AND memory_type = 'knowledge' RETURNING id",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    if deleted.is_none() {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "knowledge entry not found"})),
        )
            .into_response());
    }
    Ok(Json(json!({"deleted": true, "id": id})).into_response())
}

// ---------------------------------------------------------------------------
// Structured knowledge base (Dify-style): knowledge base -> documents -> segments.
// Every segment is also mirrored into pans_memories (memory_type='knowledge',
// metadata.source='knowledge-base') so the existing memory_search / recall
// hybrid pipeline serves KB chunks unchanged.
// ---------------------------------------------------------------------------

const DEFAULT_RETRIEVAL_MODEL: &str = r#"{"search_method":"hybrid_search","top_k":4,"score_threshold_enabled":false,"score_threshold":0.5,"reranking_enable":false}"#;
const DEFAULT_PROCESS_RULE: &str = r#"{"mode":"automatic","rules":{"segmentation":{"delimiter":"\n","max_tokens":500,"chunk_overlap":50}}}"#;

/// Paragraph-aware chunking: join blank-line-separated paragraphs into windows
/// of at most `max_chars`, carrying `overlap_chars` from the end of each window
/// into the next. Falls back to hard-cutting oversized paragraphs.
pub(crate) fn split_segments(content: &str, max_chars: usize, overlap_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let overlap_chars = overlap_chars.min(max_chars.saturating_sub(1));

    let cleaned: Vec<String> = content
        .lines()
        .map(|l| l.trim_end().to_string())
        .collect();
    let mut paragraphs: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in cleaned {
        if line.trim().is_empty() {
            if !cur.trim().is_empty() {
                paragraphs.push(cur.trim().to_string());
            }
            cur.clear();
        } else {
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(&line);
        }
    }
    if !cur.trim().is_empty() {
        paragraphs.push(cur.trim().to_string());
    }
    if paragraphs.is_empty() {
        return Vec::new();
    }

    let mut segments: Vec<String> = Vec::new();
    // `cur` accumulates the current window; after flushing it is reset to the
    // last `overlap_chars` of the flushed window (tail carry-over).
    let mut cur = String::new();
    let cur_len = |s: &str| s.chars().count();
    let tail_of = |s: &str| -> String {
        let total = s.chars().count();
        if total <= overlap_chars {
            s.to_string()
        } else {
            s.chars().skip(total - overlap_chars).collect()
        }
    };
    for para in &paragraphs {
        let mut rest = para.as_str();
        loop {
            let used = cur_len(&cur);
            let sep = if cur.is_empty() { 0 } else { 1 };
            let room = max_chars.saturating_sub(used + sep);
            if cur_len(rest) <= room {
                if !cur.is_empty() {
                    cur.push('\n');
                }
                cur.push_str(rest);
                rest = "";
                break;
            }
            if room == 0 {
                // Window already full (e.g. oversized tail carry-over): flush and restart.
                segments.push(std::mem::take(&mut cur));
                continue;
            }
            // Hard-cut `rest` at a char boundary and flush the window.
            let cut = rest
                .char_indices()
                .nth(room)
                .map(|(i, _)| i)
                .unwrap_or(rest.len());
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(&rest[..cut]);
            segments.push(std::mem::take(&mut cur));
            cur = tail_of(segments.last().unwrap());
            rest = &rest[cut..];
        }
    }
    if !cur.trim().is_empty() {
        segments.push(cur);
    }
    segments.retain(|s| !s.trim().is_empty());
    segments
}

/// ~tokens estimate for CJK-friendly mixed text (4 chars per token).
fn approx_tokens(s: &str) -> i32 {
    (s.chars().count() as f64 / 4.0).ceil() as i32
}

async fn base_chunk_params(pool: &sqlx::PgPool, kb_id: Uuid) -> (usize, usize) {
    let rule: Value = sqlx::query_scalar("SELECT process_rule FROM pans_knowledge_bases WHERE id = $1")
        .bind(kb_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let max_tokens = rule
        .pointer("/rules/segmentation/max_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(500)
        .clamp(50, 8000);
    let overlap = rule
        .pointer("/rules/segmentation/chunk_overlap")
        .and_then(|v| v.as_i64())
        .unwrap_or(50)
        .max(0)
        .min(max_tokens / 2);
    // Token counts are CJK-ish approximations; convert to a character budget.
    ((max_tokens as usize) * 2, (overlap as usize) * 2)
}

/// Insert one chunk as a segment (with embedding when available) and mirror it
/// into pans_memories. Returns the segment id.
async fn insert_segment(
    pool: &sqlx::PgPool,
    kb_id: Uuid,
    document_id: Uuid,
    position: i32,
    content: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let embedding = embed_text(content).await;
    let model = std::env::var("EMBEDDING_MODEL").unwrap_or_default();
    match &embedding {
        Some(vec) => {
            let vec_val = pgvector::Vector::from(vec.clone());
            sqlx::query(
                "INSERT INTO pans_knowledge_segments \
                 (id, kb_id, document_id, position, content, word_count, tokens, enabled, status, embedding, embedding_model, embedding_dim) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,true,'completed',$8::vector,$9,$10)",
            )
            .bind(id)
            .bind(kb_id)
            .bind(document_id)
            .bind(position)
            .bind(content)
            .bind(content.chars().count() as i32)
            .bind(approx_tokens(content))
            .bind(vec_val)
            .bind(&model)
            .bind(vec.len() as i32)
            .execute(pool)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO pans_knowledge_segments \
                 (id, kb_id, document_id, position, content, word_count, tokens, enabled, status) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,true,'completed')",
            )
            .bind(id)
            .bind(kb_id)
            .bind(document_id)
            .bind(position)
            .bind(content)
            .bind(content.chars().count() as i32)
            .bind(approx_tokens(content))
            .execute(pool)
            .await?;
        }
    }
    let meta = json!({
        "kb_id": kb_id.to_string(),
        "document_id": document_id.to_string(),
        "segment_id": id.to_string(),
        "position": position,
        "source": "knowledge-base",
    });
    sqlx::query(
        "INSERT INTO pans_memories (id, content, memory_type, metadata, embedding, embedding_model, embedding_dim, embedding_profile_id) \
         VALUES (gen_random_uuid(), $1, 'knowledge', $2, $3::vector, $4, $5, 'default')",
    )
    .bind(content)
    .bind(&meta)
    .bind(embedding.as_ref().map(|vec| pgvector::Vector::from(vec.clone())))
    .bind(&model)
    .bind(match &embedding {
        Some(vec) => vec.len() as i32,
        None => 0,
    })
    .execute(pool)
    .await?;
    Ok(id)
}

/// Remove mirrored knowledge memories for a deleted kb/document/segment.
/// `field` is matched against a hardcoded whitelist so the SQL stays injection-free.
async fn delete_knowledge_memories(pool: &sqlx::PgPool, field: &str, id: Uuid) -> Result<(), sqlx::Error> {
    let col = match field {
        "segment_id" => "metadata->>'segment_id'",
        "document_id" => "metadata->>'document_id'",
        "kb_id" => "metadata->>'kb_id'",
        _ => return Ok(()),
    };
    let sql = format!(
        "DELETE FROM pans_memories WHERE memory_type = 'knowledge' AND {col} = $1::text"
    );
    sqlx::query(&sql).bind(id.to_string()).execute(pool).await?;
    Ok(())
}

/// GET /pans/api/knowledge/bases — list knowledge bases with counts.
pub async fn list_knowledge_bases(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t) - 'word_total'), '[]'::jsonb) FROM ( \
         SELECT b.id, b.name, b.description, b.indexing_technique, b.embedding_model, \
                b.embedding_model_provider, b.retrieval_model, b.process_rule, b.permission, \
                b.created_at, b.updated_at, \
                (SELECT count(*) FROM pans_knowledge_documents d WHERE d.kb_id = b.id)::int AS document_count, \
                (SELECT count(*) FROM pans_knowledge_segments s WHERE s.kb_id = b.id)::int AS segment_count, \
                (SELECT COALESCE(sum(length(d.content)), 0) FROM pans_knowledge_documents d WHERE d.kb_id = b.id)::int AS word_total \
         FROM pans_knowledge_bases b ORDER BY b.created_at DESC) t",
    )
    .fetch_one(&state.pool)
    .await?;
    let mut out: Vec<Value> = rows.as_array().cloned().unwrap_or_default();
    for v in out.iter_mut() {
        let word_total = v
            .as_object_mut()
            .and_then(|m| m.remove("word_total"))
            .and_then(|x| x.as_i64())
            .unwrap_or(0);
        if let Some(m) = v.as_object_mut() {
            m.insert("word_count".into(), json!(word_total));
        }
    }
    Ok(Json(Value::Array(out)))
}

/// POST /pans/api/knowledge/bases — create a knowledge base.
pub async fn create_knowledge_base(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        return Ok(client_error("name is required"));
    }
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // Accept objects or JSON-string encodings; sqlx would store a serde String
    // into jsonb as a quoted JSON string, breaking later pointer lookups.
    let parse_model = |v: &Value| -> Value {
        match v {
            Value::Object(_) => v.clone(),
            Value::String(s) => serde_json::from_str(s).unwrap_or(json!({})),
            _ => json!({}),
        }
    };
    let retrieval = body
        .get("retrieval_model")
        .map(parse_model)
        .unwrap_or_else(|| serde_json::from_str(DEFAULT_RETRIEVAL_MODEL).unwrap_or(json!({})));
    let process = body
        .get("process_rule")
        .map(parse_model)
        .unwrap_or_else(|| serde_json::from_str(DEFAULT_PROCESS_RULE).unwrap_or(json!({})));
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO pans_knowledge_bases (name, description, retrieval_model, process_rule, embedding_model) \
         VALUES ($1, $2, $3, $4, COALESCE(NULLIF(current_setting('EMBEDDING_MODEL', true), ''), '')) RETURNING id",
    )
    .bind(&name)
    .bind(&description)
    .bind(&retrieval)
    .bind(&process)
    .fetch_one(&state.pool)
    .await?;
    let base = fetch_knowledge_base(&state, id).await?;
    Ok((StatusCode::CREATED, Json(base)).into_response())
}

async fn fetch_knowledge_base(state: &AppState, id: Uuid) -> ApiResult<Value> {
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(b) FROM pans_knowledge_bases b WHERE b.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    row.ok_or_else(|| ApiError("knowledge base not found".into()))
}

/// PATCH /pans/api/knowledge/bases/{id} — update name/description/retrieval_model/process_rule.
pub async fn patch_knowledge_base(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid knowledge base id"));
    };
    let mut sets: Vec<String> = Vec::new();
    let mut idx = 0usize;
    let bind_name = body.get("name").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    if let Some(name) = bind_name.as_deref() {
        if name.is_empty() {
            return Ok(client_error("name cannot be empty"));
        }
        idx += 1;
        sets.push(format!("name = ${idx}"));
    }
    if body.get("description").is_some() {
        idx += 1;
        sets.push(format!("description = ${idx}"));
    }
    if body.get("retrieval_model").is_some() {
        idx += 1;
        sets.push(format!("retrieval_model = ${idx}"));
    }
    if body.get("process_rule").is_some() {
        idx += 1;
        sets.push(format!("process_rule = ${idx}"));
    }
    if sets.is_empty() {
        return Ok(client_error("nothing to update"));
    }
    sets.push("updated_at = now()".to_string());
    // The id is bound first, so it must be the LAST positional placeholder.
    let sql = format!(
        "UPDATE pans_knowledge_bases SET {} WHERE id = $1 RETURNING id",
        sets.join(", ")
    );
    let parse_model = |v: &Value| -> Value {
        match v {
            Value::Object(_) => v.clone(),
            Value::String(s) => serde_json::from_str(s).unwrap_or(json!({})),
            _ => json!({}),
        }
    };
    let mut q = sqlx::query_scalar::<_, Uuid>(&sql).bind(id);
    if let Some(name) = bind_name.as_deref() {
        q = q.bind(name);
    }
    if let Some(desc) = body.get("description").and_then(|v| v.as_str()) {
        q = q.bind(desc);
    }
    if let Some(rm) = body.get("retrieval_model") {
        let rm = parse_model(rm);
        q = q.bind(rm);
    }
    if let Some(pr) = body.get("process_rule") {
        let pr = parse_model(pr);
        q = q.bind(pr);
    }
    let updated: Option<Uuid> = q.fetch_optional(&state.pool).await?;
    if updated.is_none() {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "knowledge base not found"}))).into_response());
    }
    let base = fetch_knowledge_base(&state, id).await?;
    Ok(Json(base).into_response())
}

/// DELETE /pans/api/knowledge/bases/{id} — remove base, documents, segments (FK cascade)
/// and the mirrored knowledge memories.
pub async fn delete_knowledge_base(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid knowledge base id"));
    };
    let deleted: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM pans_knowledge_bases WHERE id = $1 RETURNING id",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    if deleted.is_none() {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "knowledge base not found"}))).into_response());
    }
    delete_knowledge_memories(&state.pool, "kb_id", id).await?;
    Ok(Json(json!({"deleted": true, "id": id})).into_response())
}

/// GET /pans/api/knowledge/bases/{id}/documents — list documents of one base.
pub async fn list_knowledge_documents(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let Ok(kb_id) = Uuid::parse_str(&id) else {
        return Ok(Json(Value::Array(vec![])));
    };
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
         SELECT d.id, d.kb_id, d.name, d.data_source_type, d.word_count, d.tokens, d.indexing_status, \
                d.enabled, d.archived, d.error, d.doc_metadata, d.created_at, d.updated_at, \
                (SELECT count(*) FROM pans_knowledge_segments s WHERE s.document_id = d.id)::int AS segment_count \
         FROM pans_knowledge_documents d WHERE d.kb_id = $1 ORDER BY d.created_at DESC) t",
    )
    .bind(kb_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

fn normalize_data_source_type(raw: Option<&Value>) -> &'static str {
    match raw.and_then(|v| v.as_str()).map(|s| s.trim()) {
        Some("upload_file") => "upload_file",
        Some("website_crawl") => "website_crawl",
        _ => "paste",
    }
}

/// Shared document pipeline: insert document row, chunk it, embed + mirror each
/// segment, then return the 201 document JSON (same shape as creation, incl.
/// segment_count). 404 when the knowledge base does not exist.
pub(crate) async fn create_knowledge_document_from_text(
    state: &AppState,
    kb_id: Uuid,
    name: &str,
    content: &str,
    data_source_type: &str,
    data_source_info: &Value,
    doc_metadata: &Value,
) -> Result<Response, ApiError> {
    let base_exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM pans_knowledge_bases WHERE id = $1")
        .bind(kb_id)
        .fetch_optional(&state.pool)
        .await?;
    if base_exists.is_none() {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "knowledge base not found"}))).into_response());
    }

    let (max_chars, overlap) = base_chunk_params(&state.pool, kb_id).await;

    let doc_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pans_knowledge_documents (kb_id, name, data_source_type, data_source_info, content, indexing_status, doc_metadata) \
         VALUES ($1, $2, $3, $4, $5, 'indexing', $6) RETURNING id",
    )
    .bind(kb_id)
    .bind(name)
    .bind(data_source_type)
    .bind(data_source_info)
    .bind(content)
    .bind(doc_metadata)
    .fetch_one(&state.pool)
    .await?;

    let chunks = split_segments(content, max_chars, overlap);
    let mut total = 0i32;
    let mut err: Option<String> = None;
    for (i, chunk) in chunks.iter().enumerate() {
        match insert_segment(&state.pool, kb_id, doc_id, i as i32, chunk).await {
            Ok(_) => total += 1,
            Err(e) => {
                err = Some(e.to_string());
                break;
            }
        }
    }
    let status = if err.is_some() { "error" } else { "completed" };
    sqlx::query(
        "UPDATE pans_knowledge_documents SET indexing_status = $2, error = $3, word_count = $4, tokens = $5, updated_at = now() WHERE id = $1",
    )
    .bind(doc_id)
    .bind(status)
    .bind(&err)
    .bind(content.chars().count() as i32)
    .bind(approx_tokens(content))
    .execute(&state.pool)
    .await?;
    let doc: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(d) - 'content' FROM pans_knowledge_documents d WHERE d.id = $1",
    )
    .bind(doc_id)
    .fetch_optional(&state.pool)
    .await?;
    let mut doc = doc.unwrap_or_else(|| json!({"id": doc_id}));
    if let Some(m) = doc.as_object_mut() {
        m.insert("segment_count".into(), json!(total));
    }
    Ok((StatusCode::CREATED, Json(doc)).into_response())
}

/// Extract readable plain text from an HTML/XML document (pure Rust, no JS
/// execution). Drops script/style/noscript blocks, keeps `<title>` at the top,
/// breaks on block-level tags, and captures `title="..."` / `img alt="..."`
/// attributes as their own lines so card/gallery names survive extraction.
pub(crate) fn html_to_text(html: &str) -> String {
    const BLOCK_TAGS: &[&str] = &[
        "p", "li", "tr", "div", "section", "article", "header", "footer", "br", "blockquote", "td", "th",
    ];
    const SKIP_TAGS: &[&str] = &["script", "style", "noscript"];

    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() / 2);
    let mut title = String::new();
    let mut skip_tag: Option<String> = None; // currently-skipping block tag
    let mut skip_depth = 0usize;
    let mut i = 0usize;
    let mut title_start: Option<usize> = None;

    let mut capped = false;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Comments and doctypes/PIs: skip to their closing marker.
            if html[i..].starts_with("<!--") {
                i += html[i..]
                    .find("-->")
                    .map(|p| i + p + 3)
                    .unwrap_or(html.len());
                continue;
            }
            if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
                i += html[i..]
                    .find('>')
                    .map(|p| i + p + 1)
                    .unwrap_or(html.len());
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                if let Some(end) = html[i..].find('>') {
                    let tag = html[i + 2..i + end].trim().to_ascii_lowercase();
                    if skip_tag.as_deref() == Some(tag.as_str()) {
                        skip_depth = skip_depth.saturating_sub(1);
                        if skip_depth == 0 {
                            skip_tag = None;
                        }
                    }
                    if BLOCK_TAGS.contains(&tag.as_str()) {
                        out.push('\n');
                    }
                    i += end + 1;
                    continue;
                }
            }
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
                let end = html[i..].find('>').map(|p| i + p).unwrap_or(html.len());
                let mut inner = &html[i + 1..end];
                let self_closing = inner.trim_end().ends_with('/');
                if self_closing {
                    inner = inner.trim_end().trim_end_matches('/');
                }
                let mut parts = inner.splitn(2, char::is_whitespace);
                let tag = parts.next().unwrap_or("").trim().to_ascii_lowercase();
                let attrs = parts.next().unwrap_or("");

                let is_skip = SKIP_TAGS.contains(&tag.as_str());
                if let Some(skipping) = skip_tag.as_deref() {
                    if skipping == tag {
                        skip_depth += 1;
                    }
                } else if is_skip && !self_closing {
                    skip_tag = Some(tag.clone());
                    skip_depth = 1;
                } else if tag == "title" && !self_closing {
                    title_start = Some(end + 1);
                }

                // Capture title / alt attributes as standalone lines.
                if skip_tag.is_none() && !capped {
                    for attr in ["title", "alt"] {
                        if let Some(v) = find_attr(attrs, attr) {
                            let line = collapse_lines(&v);
                            let last = out.lines().last().unwrap_or("").to_string();
                            if !line.is_empty() && line != last {
                                if !out.is_empty() {
                                    out.push('\n');
                                }
                                out.push_str(&line);
                                if out.len() >= 400_000 {
                                    capped = true;
                                }
                            }
                        }
                    }
                }

                if skip_tag.is_none()
                    && (BLOCK_TAGS.contains(&tag.as_str())
                        || matches!(tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6"))
                {
                    out.push('\n');
                }
                i = end + 1;
                continue;
            }
        }
        // Text node: copy until the next '<'.
        let next = html[i..].find('<').map(|p| i + p).unwrap_or(html.len());
        if let Some(start) = title_start {
            if start < next {
                title.push_str(&html[start..next]);
            }
            title_start = None;
        } else if skip_tag.is_none() && !capped {
            out.push_str(&html[i..next]);
        }
        i = next;
        if capped {
            break;
        }
    }
    if let Some(start) = title_start {
        title.push_str(&html[start..]);
    }

    let title_line = collapse_lines(&unescape_entities(&title));
    let mut result = String::new();
    if !title_line.is_empty() {
        result.push_str(&title_line);
        result.push('\n');
    }
    // Collapse 3+ newlines and drop trailing ones.
    let mut blank = 0usize;
    let mut prev_line: Option<String> = None;
    for raw in out.lines() {
        // Entities are decoded after collection: re-collapse `&nbsp;` spacing.
        let line = collapse_lines(raw);
        if line.is_empty() {
            blank += 1;
            if blank <= 1 && !result.is_empty() && !result.ends_with('\n') {
                result.push('\n');
            }
        } else {
            blank = 0;
            if prev_line.as_deref() == Some(line.as_str()) {
                continue;
            }
            prev_line = Some(line.clone());
            if !result.is_empty() && !result.ends_with('\n') {
                result.push('\n');
            }
            result.push_str(&line);
            result.push('\n');
        }
    }
    while result.ends_with('\n') {
        result.pop();
    }
    if result.chars().count() > 400_000 {
        result = result.chars().take(400_000).collect();
    }
    result
}

/// Decode HTML entities first (so `&nbsp;` counts as a collapsible space),
/// then collapse all whitespace runs to single spaces and trim.
fn collapse_lines(s: &str) -> String {
    let decoded = unescape_entities(s);
    let mut out = String::with_capacity(decoded.len());
    let mut in_ws = false;
    for c in decoded.chars() {
        if c.is_whitespace() || c == '\u{a0}' || c == '\u{200b}' {
            in_ws = true;
        } else {
            if in_ws && !out.is_empty() {
                out.push(' ');
            }
            in_ws = false;
            out.push(c);
        }
    }
    out
}

/// Extract the first `attr="..."` (double/single-quoted or bare) value from a
/// tag's attribute string; word-boundary aware so `data-title` never matches
/// `title`. Returns None when the attribute is absent or boolean (no value).
fn find_attr(attrs: &str, attr: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = attr.to_ascii_lowercase();
    let bytes = attrs.as_bytes();
    let is_word_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let mut search_from = 0usize;
    while let Some(pos) = lower[search_from..].find(&needle) {
        let start = search_from + pos;
        let after = start + needle.len();
        // Boundary check on raw bytes: correct for non-ASCII too (a CJK char
        // before the match has continuation bytes >= 0x80, which are not word bytes).
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = after >= bytes.len() || !is_word_byte(bytes[after]);
        if before_ok && after_ok {
            let rest = attrs[after..].trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim_start();
                let mut chars = rest.chars();
                return Some(match chars.next() {
                    Some(q @ ('"' | '\'')) => chars.take_while(|c| *c != q).collect(),
                    _ => rest.chars().take_while(|c| !c.is_whitespace() && *c != '>').collect(),
                });
            }
            // Boolean attribute (e.g. `<img alt>`): nothing to capture, but keep
            // scanning — another occurrence may carry a value.
        }
        search_from = after;
    }
    None
}

/// Decode the common HTML entities plus numeric references.
fn unescape_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        // Entity must be `;`-terminated and at most 9 name chars; otherwise keep '&'.
        let end = match after.find(';') {
            Some(p) if p >= 1 && p <= 9 => p + 1,
            _ => {
                out.push('&');
                rest = after;
                continue;
            }
        };
        let entity = &after[..end];
        let decoded = match entity.trim_end_matches(';').to_ascii_lowercase().as_str() {
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" => Some("'".to_string()),
            "nbsp" => Some(" ".to_string()),
            "middot" => Some("·".to_string()),
            "ndash" => Some("–".to_string()),
            "mdash" => Some("—".to_string()),
            "hellip" => Some("…".to_string()),
            "copy" => Some("©".to_string()),
            "reg" => Some("®".to_string()),
            "trade" => Some("™".to_string()),
            other => {
                if let Some(hex) = other.strip_prefix("#x").or_else(|| other.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).map(|c| c.to_string())
                } else if let Some(dec) = other.strip_prefix('#') {
                    u32::from_str_radix(dec, 10).ok().and_then(char::from_u32).map(|c| c.to_string())
                } else {
                    quick_xml::escape::unescape(&format!("&{entity}")).map(|c| c.to_string()).ok()
                }
            }
        };
        match decoded {
            Some(c) => out.push_str(&c),
            None => out.push_str(&rest[..pos + end]),
        }
        rest = &rest[pos + end + 1..];
    }
    out.push_str(rest);
    out
}

/// Resolve the user-supplied `source` of POST .../documents/import into a local
/// file path. Accepts `file:///...` URLs (percent-decoded) and absolute or
/// `~/`-rooted filesystem paths.
fn resolve_local_source(source: &str) -> Result<std::path::PathBuf, String> {
    let raw = source.trim();
    if raw.is_empty() {
        return Err("source 不能为空".into());
    }
    let path_str = if let Some(rest) = raw.strip_prefix("file://") {
        percent_decode(rest)
    } else {
        raw.to_string()
    };
    if path_str.is_empty() {
        return Err("source 不能为空".into());
    }
    let path = if path_str.starts_with("~/") {
        let home = std::env::var("HOME").map_err(|_| "无法展开 ~（HOME 未设置）")?;
        std::path::PathBuf::from(home).join(&path_str[2..])
    } else if path_str.starts_with('/') {
        std::path::PathBuf::from(path_str)
    } else {
        return Err(format!("无法识别的本地路径：{raw}（请提供绝对路径或 file:/// 链接）"));
    };
    Ok(path)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn guess_ext(path: &std::path::Path, url: Option<&str>) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .or_else(|| url.and_then(|u| u.rsplit('/').next().map(|s| s.to_string())))
        .unwrap_or_default();
    std::path::Path::new(&name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

const KB_IMPORT_MAX_BYTES: u64 = 5 * 1024 * 1024;
const KB_HTML_EXTS: &[&str] = &["html", "htm", "svg", "xml"];
const KB_TEXT_EXTS: &[&str] = &[
    "md", "markdown", "txt", "json", "csv", "jsonl", "log", "yaml", "yml", "tsv", "text", "rst", "ini", "toml",
];

fn kb_mime_for(ext: &str) -> &'static str {
    match ext {
        "html" | "htm" => "text/html",
        "svg" => "image/svg+xml",
        "xml" => "application/xml",
        "json" | "jsonl" => "application/json",
        "csv" => "text/csv",
        "md" | "markdown" => "text/markdown",
        _ => "text/plain",
    }
}

/// Turn raw bytes into (content, extracted_format). HTML-like input goes
/// through `html_to_text`; known text formats pass through unchanged; anything
/// else is rejected with a clear message. `ext` must be non-empty (the caller
/// resolves extensionless inputs before calling).
fn kb_bytes_to_content(ext: &str, bytes: &[u8]) -> Result<(String, String), String> {
    if KB_HTML_EXTS.contains(&ext) {
        let text = html_to_text(&String::from_utf8_lossy(bytes));
        return Ok((text, "html".to_string()));
    }
    if KB_TEXT_EXTS.contains(&ext) {
        let text = String::from_utf8_lossy(bytes).into_owned();
        return Ok((text, ext.to_string()));
    }
    if ext.is_empty() {
        Err("无法识别文件类型（缺少扩展名）".to_string())
    } else {
        Err(format!("暂不支持的文件类型：.{ext}"))
    }
}

/// POST /pans/api/knowledge/bases/{id}/documents/import — import a document
/// from a local filesystem path (`file:///...`, `/abs/path`, `~/...`) or an
/// `http(s)://` URL. HTML/SVG/XML gets server-side text extraction; other
/// known text formats are stored as-is.
pub async fn import_knowledge_document(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let Ok(kb_id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid knowledge base id"));
    };
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if source.is_empty() {
        return Ok(client_error("source is required"));
    }
    let name_override = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let (bytes, display_name, mut ext, file_size, is_url) = if source.starts_with("http://") || source.starts_with("https://") {
        let client = match reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
        {
            Ok(c) => c,
            Err(e) => return Ok(client_error(format!("HTTP 客户端初始化失败：{e}"))),
        };
        let resp = match client.get(&source).send().await {
            Ok(r) => r,
            Err(e) => return Ok(client_error(format!("下载失败：{source} — {e}"))),
        };
        let status = resp.status();
        if !status.is_success() {
            return Ok(client_error(format!("下载失败：HTTP {status} — {source}")));
        }
        let ctype = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => return Ok(client_error(format!("下载失败：{e}"))),
        };
        if bytes.len() as u64 > KB_IMPORT_MAX_BYTES {
            return Ok(client_error(format!(
                "文件超过 5MB 上限（实际 {} KB），无法导入",
                bytes.len() / 1024
            )));
        }
        let from_path = reqwest::Url::parse(&source)
            .ok()
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let name = std::path::Path::new(&from_path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let mut ext = guess_ext(std::path::Path::new(&name), None);
        if ext.is_empty() {
            let ctype_root = ctype.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            ext = match ctype_root.as_str() {
                "text/html" | "application/xhtml+xml" => "html".into(),
                "image/svg+xml" => "svg".into(),
                "application/xml" | "text/xml" => "xml".into(),
                _ => String::new(),
            };
        }
        let name = if name.is_empty() { source.clone() } else { name };
        (bytes.to_vec(), name, ext, bytes.len() as u64, true)
    } else {
        let path = match resolve_local_source(&source) {
            Ok(p) => p,
            Err(e) => return Ok(client_error(e)),
        };
        if !path.exists() {
            return Ok(client_error(format!("文件不存在：{}", path.display())));
        }
        if !path.is_file() {
            return Ok(client_error(format!("不是文件：{}", path.display())));
        }
        let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if file_size > KB_IMPORT_MAX_BYTES {
            return Ok(client_error(format!(
                "文件超过 5MB 上限（实际 {} KB），无法导入",
                file_size / 1024
            )));
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => return Ok(client_error(format!("读取文件失败：{e}"))),
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| source.clone());
        let ext = guess_ext(&path, None);
        (bytes, name, ext, file_size, false)
    };

    // Extensionless URLs: sniff a leading '<' as HTML.
    if ext.is_empty() {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
        if head.trim_start().starts_with('<') {
            ext = "html".to_string();
        }
    }

    let (content, original_format) = match kb_bytes_to_content(&ext, &bytes) {
        Ok(v) => v,
        Err(e) => return Ok(client_error(e)),
    };
    let content = content.trim().to_string();
    if content.is_empty() {
        return Ok(client_error(format!("未能从 {display_name} 提取到文本")));
    }

    let name = if name_override.is_empty() { display_name.clone() } else { name_override };
    let data_source_type = if is_url { "website_crawl" } else { "upload_file" };
    let mut data_source_info = json!({
        "source": source,
        "file_name": display_name,
        "file_size": file_size,
        "mime_type": kb_mime_for(&original_format),
        "original_format": original_format,
    });
    if is_url {
        data_source_info["url"] = json!(source);
    } else {
        data_source_info["file_path"] = json!(source);
    }

    create_knowledge_document_from_text(&state, kb_id, &name, &content, data_source_type, &data_source_info, &json!({}))
        .await
}

/// POST /pans/api/knowledge/bases/{id}/documents — add a document, split into
/// segments, embed each and mirror into pans_memories.
pub async fn create_knowledge_document(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let Ok(kb_id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid knowledge base id"));
    };
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        return Ok(client_error("name is required"));
    }
    let content = body
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if content.is_empty() {
        return Ok(client_error("content is required"));
    }
    let doc_metadata = body.get("doc_metadata").cloned().unwrap_or_else(|| json!({}));
    let data_source_type = normalize_data_source_type(body.get("data_source_type"));
    let data_source_info = match body.get("data_source_info") {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => json!({}),
    };
    Ok(create_knowledge_document_from_text(
        &state,
        kb_id,
        &name,
        &content,
        data_source_type,
        &data_source_info,
        &doc_metadata,
    )
    .await?)
}

/// DELETE /pans/api/knowledge/documents/{id} — remove document + segments and mirrored memories.
pub async fn delete_knowledge_document(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid document id"));
    };
    let deleted: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM pans_knowledge_documents WHERE id = $1 RETURNING id",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    if deleted.is_none() {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "document not found"}))).into_response());
    }
    delete_knowledge_memories(&state.pool, "document_id", id).await?;
    Ok(Json(json!({"deleted": true, "id": id})).into_response())
}

/// GET /pans/api/knowledge/documents/{id}/segments — list one document's segments.
pub async fn list_knowledge_segments(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let Ok(doc_id) = Uuid::parse_str(&id) else {
        return Ok(Json(Value::Array(vec![])));
    };
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
         SELECT s.id, s.document_id, s.kb_id, s.position, s.content, s.word_count, s.tokens, \
                s.keywords, s.enabled, s.status, s.hit_count, s.created_at \
         FROM pans_knowledge_segments s WHERE s.document_id = $1 ORDER BY s.position) t",
    )
    .bind(doc_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(rows))
}

/// DELETE /pans/api/knowledge/segments/{id} — remove one segment and its mirrored memory.
pub async fn delete_knowledge_segment(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(client_error("invalid segment id"));
    };
    let deleted: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM pans_knowledge_segments WHERE id = $1 RETURNING id",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    if deleted.is_none() {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "segment not found"}))).into_response());
    }
    delete_knowledge_memories(&state.pool, "segment_id", id).await?;
    Ok(Json(json!({"deleted": true, "id": id})).into_response())
}

/// POST /pans/api/knowledge/retrieval — hybrid retrieval over knowledge segments.
/// Semantic leg (pgvector cosine) + keyword leg (ILIKE), fused with RRF like
/// search_memories; degrades to keyword-only when embeddings are unavailable.
pub async fn retrieve_knowledge(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let query = body
        .get("query")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if query.is_empty() {
        return Ok(client_error("query is required"));
    }
    let kb_id = body.get("kb_id").and_then(|v| v.as_str()).and_then(|s| Uuid::parse_str(s).ok());
    let top_k = body.get("top_k").and_then(|v| v.as_i64()).unwrap_or(4).clamp(1, 20) as i64;
    let like = format!("%{}%", query.replace('%', "\\%").replace('_', "\\_"));
    let candidate_limit = top_k * 2;

    // Semantic leg.
    let mut sem_rows: Vec<Value> = Vec::new();
    if let Some(vec) = embed_text(&query).await {
        let vec_val = pgvector::Vector::from(vec);
        let mut sql = String::from(
            "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
             SELECT s.id AS segment_id, s.kb_id, b.name AS kb_name, s.document_id, d.name AS document_name, \
                    s.position, s.content, s.keywords, s.hit_count, \
                    1 - (s.embedding <=> $1::vector) AS score \
             FROM pans_knowledge_segments s \
             JOIN pans_knowledge_documents d ON d.id = s.document_id \
             JOIN pans_knowledge_bases b ON b.id = s.kb_id \
             WHERE s.enabled AND d.enabled AND s.embedding IS NOT NULL",
        );
        if kb_id.is_some() {
            sql.push_str(" AND s.kb_id = $2");
        }
        sql.push_str(&format!(
            " ORDER BY s.embedding <=> $1::vector LIMIT {candidate_limit}) t"
        ));
        let mut q = sqlx::query_scalar::<_, Value>(&sql).bind(vec_val.clone());
        if let Some(kb) = kb_id {
            q = q.bind(kb);
        }
        if let Ok(rows) = q.fetch_one(&state.pool).await {
            sem_rows = rows.as_array().cloned().unwrap_or_default();
        }
    }

    // Keyword leg.
    let mut kw_sql = String::from(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
         SELECT s.id AS segment_id, s.kb_id, b.name AS kb_name, s.document_id, d.name AS document_name, \
                s.position, s.content, s.keywords, s.hit_count, 0.5 AS score \
         FROM pans_knowledge_segments s \
         JOIN pans_knowledge_documents d ON d.id = s.document_id \
         JOIN pans_knowledge_bases b ON b.id = s.kb_id \
         WHERE s.enabled AND d.enabled \
           AND (s.content ILIKE $1 ESCAPE '\\' OR d.name ILIKE $1 ESCAPE '\\')",
    );
    if kb_id.is_some() {
        kw_sql.push_str(" AND s.kb_id = $2");
    }
    kw_sql.push_str(&format!(" ORDER BY s.position LIMIT {candidate_limit}) t"));
    let mut kq = sqlx::query_scalar::<_, Value>(&kw_sql).bind(&like);
    if let Some(kb) = kb_id {
        kq = kq.bind(kb);
    }
    let kw_rows: Vec<Value> = match kq.fetch_one(&state.pool).await {
        Ok(v) => v.as_array().cloned().unwrap_or_default(),
        Err(_) => Vec::new(),
    };

    // RRF fusion, keeping the best semantic score for display.
    use std::collections::HashMap;
    let mut fused: HashMap<Uuid, (Value, f64)> = HashMap::new();
    for (i, v) in sem_rows.iter().enumerate() {
        if let Some(id) = v.get("segment_id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok()) {
            fused.insert(id, (v.clone(), 1.0 / (60.0 + i as f64 + 1.0)));
        }
    }
    for (i, k) in kw_rows.iter().enumerate() {
        let Some(id) = k.get("segment_id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok()) else { continue };
        let rank_score = 1.0 / (60.0 + i as f64 + 1.0);
        match fused.get_mut(&id) {
            Some((_, score)) => *score += rank_score,
            None => {
                fused.insert(id, (k.clone(), rank_score));
            }
        }
    }
    let mut merged: Vec<(f64, Value)> = fused
        .into_values()
        .map(|(v, score)| (score, v))
        .collect();
    merged.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    merged.truncate(top_k as usize);

    let ids: Vec<Uuid> = merged.iter().filter_map(|(_, v)| v.get("segment_id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok())).collect();
    if !ids.is_empty() {
        // Best-effort hit counting for returned segments.
        let _ = sqlx::query(
            "UPDATE pans_knowledge_segments SET hit_count = hit_count + 1 \
             WHERE id = ANY($1::uuid[])",
        )
        .bind(&ids)
        .execute(&state.pool)
        .await;
    }
    Ok(Json(Value::Array(merged.into_iter().map(|(_, v)| v).collect())).into_response())
}

/// GET /pans/api/evolution/report?format=markdown — daily evolution report (JSON default).
pub async fn evolution_report(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Response> {
    let format = q
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("json")
        .to_string();
    let prs = match &state.evolution {
        Some(gh) => gh.pr_source(),
        None => crate::evolution::empty_pr_source(),
    };
    let (json, markdown) = crate::evolution::build_report(&state, prs.as_ref()).await?;
    if format == "markdown" {
        return Ok((
            [(axum::http::header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
            markdown,
        )
            .into_response());
    }
    Ok(Json(json).into_response())
}

/// POST /pans/api/kernel/restart — ask the kernel to restart. Body is an
/// optional JSON object `{"force": bool}` ({} is fine). Without force the
/// shutdown is deferred until no task is running; the kernel must be running
/// under a supervisor (deploy/supervise-kernel-mac.sh) to come back.
pub async fn restart_kernel(
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> ApiResult<Response> {
    let force = body
        .as_ref()
        .and_then(|Json(v)| v.get("force"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // Worker-owned tasks keep running in the worker process; only kernel-owned
    // tasks (worker_id IS NULL) hold up a kernel restart.
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pans_tasks WHERE status = 'running' AND finished_at IS NULL AND worker_id IS NULL",
    )
    .fetch_one(&state.pool)
    .await?;

    crate::lifecycle::request_restart();
    let scheduled = running > 0 && !force;
    if force || running == 0 {
        crate::lifecycle::begin_shutdown();
    }
    let message = if force || running == 0 {
        "restarting now"
    } else {
        "will shut down after running task(s) finish; run the kernel under deploy/supervise-kernel-mac.sh so it comes back"
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "restart_requested": true,
            "scheduled": scheduled,
            "force": force,
            "running_tasks": running,
            "message": message,
        })),
    )
        .into_response())
}

/// Bearer-token gate for the rmcp streamable-HTTP MCP endpoint.
pub async fn mcp_auth(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if !state.cfg.mcp_token.is_empty() {
        let ok = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(|h| h == format!("Bearer {}", state.cfg.mcp_token))
            .unwrap_or(false);
        if !ok {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    }
    next.run(req).await
}

pub fn internal_error(e: impl std::fmt::Display) -> ApiError {
    ApiError(e.to_string())
}

// --- GitBest catalog --------------------------------------------------------

pub async fn gitbest_categories(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::gitbest::categories(&state).await?))
}

pub async fn gitbest_projects(
    State(state): State<AppState>,
    Query(q): Query<Value>,
) -> ApiResult<Json<Value>> {
    let category = q.get("category").and_then(|v| v.as_str());
    let query = q.get("q").and_then(|v| v.as_str());
    let sort = q.get("sort").and_then(|v| v.as_str());
    let order = q.get("order").and_then(|v| v.as_str());
    Ok(Json(crate::gitbest::projects(&state, category, query, sort, order).await?))
}

pub async fn gitbest_refresh(State(state): State<AppState>) -> ApiResult<Response> {
    let fetcher = match crate::gitbest::GitHubStarFetcher::from_env() {
        Some(f) => f,
        None => {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "ok": false,
                    "message": "GITHUB_TOKEN is not set; star refresh disabled",
                })),
            )
                .into_response());
        }
    };
    // Findings #7/#10: the refresh walks every catalog repo over the network
    // (minutes at scale), so it must not run inside the request. Take the
    // in-flight guard up front (409 when a pass is already running — no
    // second pass may interleave and write stale values over fresher ones),
    // then spawn the pass and acknowledge with 202.
    if !crate::gitbest::try_acquire_refresh_guard() {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "message": "a star refresh is already in flight; try again later",
            })),
        )
            .into_response());
    }
    let pool = state.pool.clone();
    let fetcher = std::sync::Arc::new(fetcher);
    tokio::spawn(async move {
        let res = crate::gitbest::refresh_all(&pool, fetcher.as_ref()).await;
        crate::gitbest::release_refresh_guard();
        match res {
            Ok(n) => tracing::info!("gitbest manual refresh: updated stars for {n} projects"),
            Err(e) => tracing::warn!("gitbest manual refresh failed: {e:#}"),
        }
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "ok": true,
            "accepted": true,
            "message": "star refresh started in the background",
        })),
    )
        .into_response())
}

pub async fn create_plugin(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    match crate::plugins::create(&state, &body).await {
        Ok(v) => Ok(Json(v).into_response()),
        // Validation failures are the caller's fault -> 400; anything else
        // (database errors, ...) is a server fault -> 500 via ApiError.
        Err(crate::plugins::CreateError::Validation(e)) => Ok(client_error(e.to_string())),
        Err(crate::plugins::CreateError::Db(e)) => Err(ApiError::from(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_memories_query_rejects_missing_or_blank_query() {
        assert!(parse_memories_query(&json!({})).is_err());
        assert!(parse_memories_query(&json!({"query": "   "})).is_err());
        assert!(parse_memories_query(&json!({"query": 42})).is_err());
    }

    #[test]
    fn parse_memories_query_defaults_and_clamps() {
        let p = parse_memories_query(&json!({"query": "  hello  "})).unwrap();
        assert_eq!(p.query, "hello");
        assert_eq!(p.limit, 5);
        assert!(p.memory_type.is_none() && p.scope.is_none() && p.user_id.is_none());
        assert!(p.tier.is_none());
        assert!(!p.include_expired);

        let p = parse_memories_query(&json!({"query": "q", "limit": 0})).unwrap();
        assert_eq!(p.limit, 1);
        let p = parse_memories_query(&json!({"query": "q", "limit": 99})).unwrap();
        assert_eq!(p.limit, 20);
        let p = parse_memories_query(&json!({"query": "q", "limit": "x"})).unwrap();
        assert_eq!(p.limit, 5);
    }

    #[test]
    fn parse_memories_query_treats_empty_filters_as_absent() {
        let p = parse_memories_query(&json!({
            "query": "q",
            "memory_type": "  knowledge ",
            "scope": "",
            "user_id": "   ",
        }))
        .unwrap();
        assert_eq!(p.memory_type.as_deref(), Some("knowledge"));
        assert!(p.scope.is_none() && p.user_id.is_none());
        assert!(p.tier.is_none());
    }

    #[test]
    fn parse_memories_query_accepts_tier_and_include_expired() {
        let p = parse_memories_query(&json!({"query": "q", "tier": "  core ", "include_expired": true})).unwrap();
        assert_eq!(p.tier.as_deref(), Some("core"));
        assert!(p.include_expired);

        // blank tier is treated as absent; include_expired only via bool
        let p = parse_memories_query(&json!({"query": "q", "tier": "  ", "include_expired": false})).unwrap();
        assert!(p.tier.is_none());
        assert!(!p.include_expired);
        let p = parse_memories_query(&json!({"query": "q", "tier": "global", "include_expired": "true"})).unwrap();
        assert_eq!(p.tier.as_deref(), Some("global"));
        assert!(!p.include_expired);
    }

    #[test]
    fn parse_memory_update_rejects_empty_and_invalid_bodies() {
        assert!(parse_memory_update(&json!({})).is_err());
        assert!(parse_memory_update(&json!({"content": "   "})).is_err());
        assert!(parse_memory_update(&json!({"content": 42})).is_err());
        assert!(parse_memory_update(&json!({"content": null})).is_err());
        assert!(parse_memory_update(&json!({"memory_type": " "})).is_err());
        assert!(parse_memory_update(&json!({"memory_type": true})).is_err());
        assert!(parse_memory_update(&json!({"metadata": []})).is_err());
        assert!(parse_memory_update(&json!({"pinned": "yes"})).is_err());
        // unrelated keys alone don't count as an update
        assert!(parse_memory_update(&json!({"foo": 1})).is_err());
    }

    #[test]
    fn parse_memory_update_trims_and_keeps_absent_fields() {
        let (content, mtype, meta, pinned) =
            parse_memory_update(&json!({"content": "  new text ", "memory_type": " fact "})).unwrap();
        assert_eq!(content.as_deref(), Some("new text"));
        assert_eq!(mtype.as_deref(), Some("fact"));
        assert!(meta.is_none() && pinned.is_none());

        // metadata / pinned alone is a valid update
        let (content, mtype, meta, pinned) =
            parse_memory_update(&json!({"pinned": true})).unwrap();
        assert!(content.is_none() && mtype.is_none());
        assert!(meta.is_none());
        assert_eq!(pinned, Some(true));
    }

    #[test]
    fn merge_memory_metadata_overrides_and_pins() {
        let existing = json!({"scope": "global", "user_id": "u1"});
        let provided = json!({"user_id": "u2", "extra": 1});

        // no pinned provided -> existing pinned untouched, merge only
        let m = merge_memory_metadata(&existing, Some(&provided), None);
        assert_eq!(m, json!({"scope": "global", "user_id": "u2", "extra": 1}));

        // pinned provided -> stored as 'true'/'false' string like list filters
        let m = merge_memory_metadata(&existing, None, Some(true));
        assert_eq!(m["pinned"], json!("true"));
        let m = merge_memory_metadata(&json!({"pinned": "true"}), None, Some(false));
        assert_eq!(m, json!({"pinned": "false"}));

        // non-object existing metadata behaves like {}
        let m = merge_memory_metadata(&Value::Null, Some(&provided), None);
        assert_eq!(m, provided);
    }

    #[test]
    fn normalize_tags_accepts_array() {
        let v = json!(["rust", " 性能 ", "", "rust"]);
        assert_eq!(normalize_tags(Some(&v)), vec!["rust", "性能"]);
    }

    #[test]
    fn normalize_tags_accepts_comma_string() {
        let v = json!("a, b，c\nd ,, ");
        assert_eq!(normalize_tags(Some(&v)), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn normalize_tags_missing_or_wrong_type() {
        assert!(normalize_tags(None).is_empty());
        assert!(normalize_tags(Some(&json!(42))).is_empty());
        assert!(normalize_tags(Some(&json!(["", "  "]))).is_empty());
    }

    #[test]
    fn split_short_content_single_segment() {
        let segs = split_segments("你好，世界", 800, 120);
        assert_eq!(segs, vec!["你好，世界".to_string()]);
    }

    #[test]
    fn split_empty_content_no_segments() {
        assert!(split_segments("", 800, 120).is_empty());
        assert!(split_segments("   \n\n  ", 800, 120).is_empty());
    }

    #[test]
    fn split_paragraphs_merge_into_windows() {
        let paras: Vec<String> = (0..5).map(|i| format!("段落{i}内容。")).collect();
        let content = paras.join("\n\n");
        let segs = split_segments(&content, 40, 5);
        assert!(!segs.is_empty());
        for s in &segs {
            assert!(!s.trim().is_empty());
            assert!(s.chars().count() <= 45, "segment too long: {}", s.chars().count());
        }
        // All original paragraphs are covered across segments.
        let joined = segs.join("");
        for p in &paras {
            assert!(joined.contains(p), "missing paragraph");
        }
    }

    #[test]
    fn split_long_paragraph_hard_cut_with_overlap() {
        let content = "啊".repeat(1000);
        let segs = split_segments(&content, 400, 100);
        assert!(segs.len() >= 2);
        for s in &segs {
            assert!(s.chars().count() <= 401);
        }
        // Overlap: the tail of one segment appears at the head of the next.
        let tail: String = segs[0].chars().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect();
        assert!(segs[1].contains(&tail), "expected overlap carry-over");
    }

    #[test]
    fn split_never_produces_empty_segments() {
        let content = "开头\n\n\n\n结尾";
        let segs = split_segments(content, 800, 120);
        assert_eq!(segs, vec!["开头\n结尾".to_string()]);
    }

    #[test]
    fn html_to_text_extracts_title_body_and_card_names() {
        let html = r#"<!DOCTYPE html>
<html><head><title>Logo 参考 &amp; 预览</title>
<script>var x = 1; console.log("hidden");</script>
<style>.card { color: red; }</style>
<noscript>enable js</noscript>
</head>
<body>
<h1>Gallery</h1>
<div class="card" title="Vercel 图标"><span>Vercel</span></div>
<div class="card" title="Linear"><span>Linear</span><img alt="Linear logo" src="l.svg"></div>
<p>说明文字 &mdash; 支持 &lt;b&gt; 标签</p>
</body></html>"#;
        let text = html_to_text(html);
        // Title first.
        assert!(text.starts_with("Logo 参考 & 预览"), "got: {text}");
        // Scripts/styles/noscript content is dropped.
        assert!(!text.contains("hidden"));
        assert!(!text.contains("color: red"));
        assert!(!text.contains("enable js"));
        // Card title attributes and span text captured as lines.
        assert!(text.contains("Vercel 图标"));
        assert!(text.contains("Vercel"));
        assert!(text.contains("Linear"));
        assert!(text.contains("Linear logo"));
        // Entities decoded, block tags become line breaks.
        assert!(text.contains("说明文字 — 支持 <b> 标签"));
        assert!(text.contains("Gallery"));
    }

    #[test]
    fn html_to_text_handles_self_closing_and_skip_nesting() {
        let html = "<svg><title>图标</title><br/><path d='M0 0'/><script><style>inner</style>still script</script></svg>\
                    <p>a &nbsp; b</p>";
        let text = html_to_text(html);
        assert!(text.starts_with("图标"), "got: {text}");
        assert!(!text.contains("still script"));
        assert!(!text.contains("inner"));
        assert!(text.contains("a b"));
    }

    #[test]
    fn html_to_text_dedups_consecutive_lines() {
        let html = "<div title='同名'>同名</div><div title='同名'>同名</div>";
        let text = html_to_text(html);
        assert_eq!(text.lines().collect::<Vec<_>>(), vec!["同名"]);
    }

    #[test]
    fn find_attr_matches_whole_attribute_names() {
        let attrs = r#" data-title="x" title='hello world' alt=plain other="y" title="second""#;
        assert_eq!(find_attr(attrs, "title").as_deref(), Some("hello world"));
        let attrs2 = "title=\"a\" data-title=\"b\"";
        assert_eq!(find_attr(attrs2, "title").as_deref(), Some("a"));
        assert_eq!(find_attr("disabled", "title"), None);
        assert_eq!(find_attr("title", "alt"), None);
    }

    #[test]
    fn unescape_entities_decodes_named_and_numeric() {
        assert_eq!(unescape_entities("a &amp; b &lt;c&gt;"), "a & b <c>");
        assert_eq!(unescape_entities("&#x4F60;&#22909;"), "你好");
        // `&nbsp;` decodes to a plain space here; run-collapse happens in collapse_lines.
        assert_eq!(unescape_entities("&quot;q&quot; &nbsp;x"), "\"q\"  x");
        assert_eq!(collapse_lines("a &nbsp; b"), "a b");
        assert_eq!(unescape_entities("no entities"), "no entities");
        assert_eq!(unescape_entities("dangling & trailing"), "dangling & trailing");
    }

    #[test]
    fn percent_decode_handles_spaces_and_cjk() {
        assert_eq!(percent_decode("/Users/a/My%20Docs/%E4%B8%AD.html"), "/Users/a/My Docs/中.html");
        assert_eq!(percent_decode("plain/path.md"), "plain/path.md");
    }

    #[test]
    fn resolve_local_source_accepts_file_url_and_paths() {
        let p = resolve_local_source("file:///Users/a/My%20Doc.html").unwrap();
        assert_eq!(p, std::path::PathBuf::from("/Users/a/My Doc.html"));
        let p = resolve_local_source("/tmp/x.md").unwrap();
        assert_eq!(p, std::path::PathBuf::from("/tmp/x.md"));
        let p = resolve_local_source("~/notes.md").unwrap();
        assert!(p.ends_with("notes.md"));
        assert!(p.is_absolute());
        assert!(resolve_local_source("relative/path.md").is_err());
        assert!(resolve_local_source("").is_err());
        assert!(resolve_local_source("http://example.com/x").is_err());
    }

    #[test]
    fn approx_tokens_rounds_up() {
        assert_eq!(approx_tokens(""), 0);
        assert_eq!(approx_tokens("abcd"), 1);
        assert_eq!(approx_tokens("abcde"), 2);
    }

    #[test]
    fn data_source_type_normalizes_to_known_values() {
        assert_eq!(normalize_data_source_type(None), "paste");
        assert_eq!(normalize_data_source_type(Some(&json!("paste"))), "paste");
        assert_eq!(normalize_data_source_type(Some(&json!(" upload_file "))), "upload_file");
        assert_eq!(normalize_data_source_type(Some(&json!("website_crawl"))), "website_crawl");
        assert_eq!(normalize_data_source_type(Some(&json!("bogus"))), "paste");
        assert_eq!(normalize_data_source_type(Some(&json!(42))), "paste");
    }
}
