use anyhow::anyhow;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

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
    pool: &PgPool,
    task_id: Uuid,
    status: &str,
    result: Option<&str>,
    error: Option<&str>,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE pans_tasks SET status = $2, result = COALESCE($3, result), error = $4, \
         updated_at = now(), finished_at = now() WHERE id = $1",
    )
    .bind(task_id)
    .bind(status)
    .bind(result)
    .bind(error)
    .execute(pool)
    .await?;
    // Record task duration (ms) once, as a coarse resource-usage trace.
    let _ = sqlx::query(
        "INSERT INTO pans_resource_usage (task_id, kind, amount) \
         SELECT id, 'duration_ms', GREATEST(0, (EXTRACT(EPOCH FROM (now() - created_at)) * 1000)::bigint) \
         FROM pans_tasks WHERE id = $1",
    )
    .bind(task_id)
    .execute(pool)
    .await;
    Ok(())
}
