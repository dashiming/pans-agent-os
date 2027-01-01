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
    let mut conn = pool.acquire().await?;
    append_event_conn(&mut conn, task_id, kind, actor, payload).await
}

/// Connection-scoped `append_event` so producers can append atomically inside
/// a transaction (e.g. task creation + `task.created` in one commit).
pub async fn append_event_conn(
    conn: &mut sqlx::PgConnection,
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
        .fetch_one(&mut *conn)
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
        .execute(&mut *conn)
        .await?;
        if r.rows_affected() == 1 {
            return Ok(seq);
        }
    }
    Err(anyhow!("could not allocate event seq for task {task_id}"))
}

/// Recompute an agent profile's runtime status from its active tasks:
/// `working` + `current_task_id` pointing at the oldest active task, or `idle`
/// with no current task when none remain. Used by completion and recovery so
/// the profile never disagrees with task state.
pub async fn reconcile_agent_profile(pool: &PgPool, agent_id: &str) -> anyhow::Result<()> {
    let next: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM pans_tasks WHERE agent_id = $1 AND finished_at IS NULL \
         AND status IN ('queued','running','waiting_approval','cancelling') \
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(agent_id)
    .fetch_optional(pool)
    .await?;
    if let Some(next_id) = next {
        sqlx::query(
            "UPDATE pans_agent_profiles SET status = 'working', current_task_id = $2, \
             last_heartbeat = now() WHERE id = $1",
        )
        .bind(agent_id)
        .bind(next_id)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            "UPDATE pans_agent_profiles SET status = 'idle', current_task_id = NULL, \
             last_heartbeat = now() WHERE id = $1",
        )
        .bind(agent_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Set-based variant of `reconcile_agent_profile` for every profile at once
/// (startup + recovery loop): profiles with active tasks become `working`
/// pointing at their oldest active task; all others go `idle` with no current task.
pub async fn reconcile_all_agent_profiles(pool: &PgPool) -> anyhow::Result<()> {
    // Profiles with active tasks are working and point at their oldest task.
    sqlx::query(
        "UPDATE pans_agent_profiles p SET \
           status = 'working', current_task_id = n.next_task_id, last_heartbeat = now() \
         FROM ( \
           SELECT DISTINCT ON (agent_id) agent_id, id AS next_task_id \
           FROM pans_tasks \
           WHERE finished_at IS NULL AND status IN ('queued','running','waiting_approval','cancelling') \
           ORDER BY agent_id, created_at, id \
         ) n WHERE p.id = n.agent_id",
    )
    .execute(pool)
    .await?;
    // Profiles without any active task go idle (never touch working profiles
    // whose active task was just set above).
    sqlx::query(
        "UPDATE pans_agent_profiles p SET status = 'idle', current_task_id = NULL, last_heartbeat = now() \
         WHERE (p.current_task_id IS NOT NULL OR p.status IN ('working','blocked')) \
           AND NOT EXISTS ( \
             SELECT 1 FROM pans_tasks t WHERE t.agent_id = p.id AND t.finished_at IS NULL \
               AND t.status IN ('queued','running','waiting_approval','cancelling') \
           )",
    )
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
) -> anyhow::Result<bool> {
    // Fence: a worker execution must present the claim token it was given; a
    // superseded execution (lease lost, task resumed and re-claimed with a
    // newer token) then cannot complete or overwrite the new execution's task.
    // Kernel/control-plane callers have no active claim, so the guard is a
    // no-op for them (NULL token matches unconditionally).
    let token = crate::worker::active_claim_token(task_id);
    let row: Option<(String, Option<String>, Option<String>, i32, String)> = sqlx::query_as(
        "UPDATE pans_tasks SET status = $2, result = COALESCE($3, result), error = $4, \
         updated_at = now(), finished_at = now() \
         WHERE id = $1 AND finished_at IS NULL \
           AND (CAST($5 AS uuid) IS NULL OR claim_token = CAST($5 AS uuid)) \
         RETURNING agent_id, result, session_id, chain_depth, prompt",
    )
    .bind(task_id)
    .bind(status)
    .bind(result)
    .bind(error)
    .bind(token)
    .fetch_optional(&state.pool)
    .await?;
    // Already terminal (or the claim token is stale): leave checkpoint,
    // resource usage and agent runtime state untouched.
    let Some((agent_id, final_result, session_id, depth, prompt)) = row else {
        return Ok(false);
    };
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
    // Refresh the agent runtime state from its remaining active tasks.
    reconcile_agent_profile(&state.pool, &agent_id).await?;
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
    Ok(true)
}
