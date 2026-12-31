use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::agent;
use crate::events::{append_event, complete_task};
use crate::state::AppState;

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

fn chain_prompt(from: &str, upstream_prompt: &str, result: &str, label: &str, depth: i32) -> String {
    let label_line = if label.trim().is_empty() {
        String::new()
    } else {
        format!("环节说明: {}\n", label.trim())
    };
    format!(
        "[Agent 串联 · 深度 {depth} · 上游 {from}]\n\
         上游任务: {}\n{label_line}上游结果:\n{}\n\n\
         请基于上游结果完成你这一环节的任务，直接给出简洁结论（不要调用 shell_exec）。",
        truncate(upstream_prompt, 600),
        truncate(result.trim(), 6000)
    )
}

/// After a task completes successfully, enqueue downstream tasks along outgoing
/// `pans_agent_links` edges (bounded by MAX_CHAIN_DEPTH). Each hop is a normal task
/// with parent_task_id / chain_depth / source_link_id for audit.
pub async fn enqueue_downstream(
    state: &AppState,
    source_task: Uuid,
    from_agent: &str,
    result: &str,
    depth: i32,
    session_id: Option<&str>,
    upstream_prompt: &str,
) -> anyhow::Result<()> {
    if depth >= state.cfg.max_chain_depth {
        tracing::info!(
            "chain depth limit {} reached for task {} (depth {})",
            state.cfg.max_chain_depth,
            source_task,
            depth
        );
        return Ok(());
    }
    let links: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT l.id, l.to_agent, l.label FROM pans_agent_links l \
         JOIN pans_agent_profiles a ON a.id = l.to_agent \
         WHERE l.from_agent = $1 AND a.enabled = true \
         ORDER BY l.created_at, l.id",
    )
    .bind(from_agent)
    .fetch_all(&state.pool)
    .await?;
    if links.is_empty() {
        return Ok(());
    }
    for (link_id, to_agent, label) in links {
        let exists: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pans_tasks WHERE parent_task_id = $1 AND source_link_id = $2",
        )
        .bind(source_task)
        .bind(link_id)
        .fetch_one(&state.pool)
        .await?;
        if exists > 0 {
            continue;
        }
        let id = Uuid::new_v4();
        let child_depth = depth + 1;
        let input = chain_prompt(from_agent, upstream_prompt, result, &label, child_depth);
        sqlx::query(
            "INSERT INTO pans_tasks \
             (id, agent_id, prompt, session_id, status, parent_task_id, chain_depth, source_link_id) \
             VALUES ($1,$2,$3,$4,'queued',$5,$6,$7)",
        )
        .bind(id)
        .bind(&to_agent)
        .bind(&input)
        .bind(session_id)
        .bind(source_task)
        .bind(child_depth)
        .bind(link_id)
        .execute(&state.pool)
        .await?;
        append_event(
            &state.pool,
            id,
            "task.created",
            "scheduler",
            json!({
                "agent": to_agent,
                "parent_task_id": source_task,
                "chain_depth": child_depth,
                "label": label,
                "input": truncate(&input, 600),
            }),
        )
        .await?;
        append_event(
            &state.pool,
            source_task,
            "chain.spawned",
            "scheduler",
            json!({
                "task_id": id,
                "to_agent": to_agent,
                "label": label,
                "depth": child_depth,
                "link_id": link_id,
            }),
        )
        .await?;
        tracing::info!(
            "chain: task {} ({}) completed -> spawned {} for {}",
            source_task,
            from_agent,
            id,
            to_agent
        );
    }
    Ok(())
}

/// Claim at most one queued chain task and dispatch it when capacity allows.
/// The capacity check and the claim run in one transaction with the tasks table
/// locked, so two osd instances can never both observe spare capacity and claim
/// different tasks past MAX_ACTIVE_TASKS.
#[tracing::instrument(name = "scheduler.dispatch", skip_all)]
pub async fn dispatch_queued_chains(state: &AppState) -> anyhow::Result<()> {
    if crate::lifecycle::shutting_down() {
        return Ok(());
    }
    let mut tx = state.pool.begin().await?;
    // Serializes concurrent dispatchers on the active-task rows themselves.
    sqlx::query("LOCK TABLE pans_tasks IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pans_tasks WHERE finished_at IS NULL \
         AND status IN ('queued','running','waiting_approval','cancelling') \
         AND NOT (status = 'queued' AND parent_task_id IS NOT NULL)",
    )
    .fetch_one(&mut *tx)
    .await?;
    if active >= state.cfg.max_active_tasks {
        tx.commit().await?;
        return Ok(());
    }
    let claimed: Option<(Uuid, String, String, Option<String>)> = sqlx::query_as(
        "UPDATE pans_tasks SET status = 'running', updated_at = now() \
         WHERE id = ( \
             SELECT t.id FROM pans_tasks t \
             JOIN pans_agent_profiles a ON a.id = t.agent_id AND a.enabled = true \
             WHERE t.status = 'queued' AND t.parent_task_id IS NOT NULL \
             ORDER BY t.created_at, t.id LIMIT 1 \
         ) AND status = 'queued' \
         RETURNING id, agent_id, prompt, session_id",
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Some((id, agent_id, prompt, session_id)) = claimed {
        match agent::start_task(state, id, &agent_id, &prompt, session_id.as_deref()).await {
            Ok(run_id) => {
                append_event(
                    &state.pool,
                    id,
                    "task.dispatched",
                    "scheduler",
                    json!({"run_id": run_id, "chain": true}),
                )
                .await?;
            }
            Err(e) => {
                complete_task(state, id, "failed", None, Some(&e.to_string())).await?;
                append_event(
                    &state.pool,
                    id,
                    "task.failed",
                    "scheduler",
                    json!({"error": e.to_string()}),
                )
                .await?;
            }
        }
    }
    Ok(())
}

/// Background loop: dispatch queued chain tasks (and refresh Herdr runtime status).
pub async fn run_chain_dispatcher(state: AppState) {
    let mut ticker = tokio::time::interval(Duration::from_millis(800));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if crate::lifecycle::shutting_down() {
            tracing::info!("chain dispatcher stopping: kernel is shutting down");
            return;
        }
        if let Err(e) = dispatch_queued_chains(&state).await {
            tracing::warn!("chain dispatcher error: {e:#}");
        }
    }
}

/// Refresh runtime status of Herdr-backed agents that are idle/not running a task
/// (reflects external working/blocked state from the Herdr core).
pub async fn refresh_herdr_agents(state: &AppState) {
    let rows: Vec<(String, serde_json::Value)> = match sqlx::query_as(
        "SELECT id, config FROM pans_agent_profiles \
         WHERE kind IN ('herdr','session') AND enabled = true AND status <> 'working'",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return,
    };
    for (id, cfg) in rows {
        let target = cfg.get("agent").and_then(|v| v.as_str()).unwrap_or("");
        if target.is_empty() {
            continue;
        }
        let session = cfg.get("session").and_then(|v| v.as_str());
        match crate::herdr::agent_get(&state.cfg.herdr_bin, session, target).await {
            Ok(agent) => {
                let hs = agent
                    .get("agent_status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let status = match hs {
                    "working" => "working",
                    "blocked" => "blocked",
                    _ => "idle",
                };
                let _ = sqlx::query(
                    "UPDATE pans_agent_profiles SET status = $2, last_heartbeat = now(), \
                     current_task_id = NULL WHERE id = $1 AND status <> 'working'",
                )
                .bind(&id)
                .bind(status)
                .execute(&state.pool)
                .await;
            }
            Err(_) => {
                let _ = sqlx::query(
                    "UPDATE pans_agent_profiles SET status = 'error', last_heartbeat = now() \
                     WHERE id = $1 AND status <> 'working'",
                )
                .bind(&id)
                .execute(&state.pool)
                .await;
            }
        }
    }
}

/// Helper for adapters to update an agent's live status and heartbeat.
pub async fn set_agent_runtime(
    pool: &PgPool,
    agent_id: &str,
    status: &str,
    current_task: Option<Uuid>,
) {
    let _ = sqlx::query(
        "UPDATE pans_agent_profiles SET status = $2, current_task_id = $3, \
         last_heartbeat = now() WHERE id = $1",
    )
    .bind(agent_id)
    .bind(status)
    .bind(current_task)
    .execute(pool)
    .await;
}
