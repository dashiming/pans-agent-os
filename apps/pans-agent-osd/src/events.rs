use anyhow::anyhow;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::state::AppState;

/// Append one event to a task's append-only event log with a per-task monotonic seq.
pub async fn append_event(
    pool: &PgPool,
    task_id: Uuid,
    kind: &str,
    actor: &str,
    payload: Value,
) -> anyhow::Result<i64> {
    for _ in 0..8 {
        let seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM pans_task_events WHERE task_id = $1",
        )
        .bind(task_id)
        .fetch_one(pool)
        .await?;
        let r = sqlx::query(
            "INSERT INTO pans_task_events (task_id, seq, actor, kind, payload) VALUES ($1,$2,$3,$4,$5) \
             ON CONFLICT (task_id, seq) DO NOTHING",
        )
        .bind(task_id)
        .bind(seq)
        .bind(actor)
        .bind(kind)
        .bind(&payload)
        .execute(pool)
        .await?;
        if r.rows_affected() == 1 {
            return Ok(seq);
        }
    }
    Err(anyhow!("could not allocate event seq for task {task_id}"))
}

pub async fn set_task_status(pool: &PgPool, task_id: Uuid, status: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE pans_tasks SET status = $2, updated_at = now() WHERE id = $1")
        .bind(task_id)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn complete_task(
    state: &AppState,
    task_id: Uuid,
    status: &str,
    result: Option<&str>,
    error: Option<&str>,
) -> anyhow::Result<()> {
    let row: Option<(String, Option<String>, Option<String>, i32, String)> = sqlx::query_as(
        "UPDATE pans_tasks SET status = $2, result = COALESCE($3, result), error = $4, \
         updated_at = now(), finished_at = now() \
         WHERE id = $1 AND finished_at IS NULL \
         RETURNING agent_id, result, session_id, chain_depth, prompt",
    )
    .bind(task_id)
    .bind(status)
    .bind(result)
    .bind(error)
    .fetch_optional(&state.pool)
    .await?;
    // Terminal completion drops the LLM checkpoint: only tasks left 'running'
    // by startup recovery (interrupted) keep theirs for manual resume.
    let _ = sqlx::query("DELETE FROM pans_task_checkpoints WHERE task_id = $1")
        .bind(task_id)
        .execute(&state.pool)
        .await;
    // Record task duration (ms) once, as a coarse resource-usage trace.
    let _ = sqlx::query(
        "INSERT INTO pans_resource_usage (task_id, kind, amount) \
         SELECT id, 'duration_ms', GREATEST(0, (EXTRACT(EPOCH FROM (now() - created_at)) * 1000)::bigint) \
         FROM pans_tasks WHERE id = $1",
    )
    .bind(task_id)
    .execute(&state.pool)
    .await;
    if let Some((agent_id, final_result, session_id, depth, prompt)) = row {
        // Refresh the agent runtime state from its remaining active tasks.
        let next: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM pans_tasks WHERE agent_id = $1 AND finished_at IS NULL \
             AND status IN ('queued','running','waiting_approval','cancelling') \
             ORDER BY created_at, id LIMIT 1",
        )
        .bind(&agent_id)
        .fetch_optional(&state.pool)
        .await?;
        if let Some(next_id) = next {
            let _ = sqlx::query(
                "UPDATE pans_agent_profiles SET status = 'working', current_task_id = $2, \
                 last_heartbeat = now() WHERE id = $1",
            )
            .bind(&agent_id)
            .bind(next_id)
            .execute(&state.pool)
            .await;
        } else {
            let _ = sqlx::query(
                "UPDATE pans_agent_profiles SET status = 'idle', current_task_id = NULL, \
                 last_heartbeat = now() WHERE id = $1",
            )
            .bind(&agent_id)
            .execute(&state.pool)
            .await;
        }
        // Chain scheduler: completed tasks fan out along outgoing links.
        if status == "completed" {
            if let Err(e) = crate::scheduler::enqueue_downstream(
                state,
                task_id,
                &agent_id,
                final_result.as_deref().unwrap_or(""),
                depth,
                session_id.as_deref(),
                &prompt,
            )
            .await
            {
                tracing::error!("chain enqueue failed for task {task_id}: {e:#}");
            }
        }
        // Memories v2: context-overflow failure → auto-retry once with recalled digest.
        if status == "failed" {
            if let Err(e) = crate::ingest::maybe_recover_overflow(
                state,
                task_id,
                &agent_id,
                session_id.as_deref(),
                depth,
                &prompt,
                error,
            )
            .await
            {
                tracing::warn!("overflow recovery check failed for task {task_id}: {e:#}");
            }
        }
    }
    Ok(())
}
