// Memories v2 — auto-ingest: every completed task's conversation is poured into
// pans_memories as a `conversation` chunk (embedded when the embedding service is
// configured, FTS otherwise). Runs as a background loop + startup backfill.
use crate::state::AppState;
use serde_json::json;
use uuid::Uuid;

pub const OVERFLOW_RE: &str =
    "context (length|window|size)|too many tokens|prompt is too long|maximum context|token limit|上下文";

/// Background loop: ingest new completed conversations every 10s.
pub async fn run_ingest(state: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(10));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match ingest_batch(&state).await {
            Ok(n) if n > 0 => tracing::info!("memory ingest: {n} conversation chunks"),
            Ok(_) => {}
            Err(e) => tracing::warn!("memory ingest failed: {e:#}"),
        }
    }
}

/// Ingest up to `limit` completed tasks that have no conversation chunk yet.
pub async fn ingest_batch(state: &AppState) -> anyhow::Result<usize> {
    let rows: Vec<(Uuid, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT t.id, t.prompt, COALESCE(t.result, t.error, ''), t.agent_id, t.session_id \
         FROM pans_tasks t \
         WHERE t.status = 'completed' \
           AND NOT EXISTS (SELECT 1 FROM pans_memories m WHERE m.source_task_id = t.id) \
         ORDER BY t.created_at, t.id LIMIT 20",
    )
    .fetch_all(&state.pool)
    .await?;
    let mut n = 0;
    for (id, prompt, answer, agent_id, session_id) in rows {
        let mut content = format!("Q: {}\n\nA: {}", prompt.trim(), answer.trim());
        if content.chars().count() > 6000 {
            content = content.chars().take(6000).collect();
        }
        let metadata = json!({
            "task_id": id.to_string(),
            "agent_id": agent_id,
            "session_id": session_id,
        });
        match insert_memory_src(state, &content, "conversation", &metadata, Some(id), Some(&agent_id), session_id.as_deref(), 0, false).await {
            Ok(_) => n += 1,
            Err(e) => tracing::warn!("ingest task {id} failed: {e:#}"),
        }
    }
    Ok(n)
}

/// Insert a memory with source provenance columns.
pub(crate) async fn insert_memory_src(
    state: &AppState,
    content: &str,
    memory_type: &str,
    metadata: &serde_json::Value,
    source_task_id: Option<Uuid>,
    source_agent_id: Option<&str>,
    source_session_id: Option<&str>,
    chunk_idx: i32,
    mined: bool,
) -> anyhow::Result<(Uuid, bool)> {
    let embedding = crate::api::embed_text(content).await;
    let embedded = embedding.is_some();
    let id = Uuid::new_v4();
    match embedding {
        Some(vec) => {
            let vec_lit = format!(
                "[{}]",
                vec.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",")
            );
            sqlx::query(
                "INSERT INTO pans_memories (id, content, memory_type, metadata, embedding, embedding_model, embedding_dim, embedding_profile_id, \
                 source_task_id, source_agent_id, source_session_id, chunk_idx, mined) \
                 VALUES ($1,$2,$3,$4,$5::vector,$6,$7,'default',$8,$9,$10,$11,$12)",
            )
            .bind(id)
            .bind(content)
            .bind(memory_type)
            .bind(metadata)
            .bind(&vec_lit)
            .bind(std::env::var("EMBEDDING_MODEL").unwrap_or_default())
            .bind(vec.len() as i32)
            .bind(source_task_id)
            .bind(source_agent_id)
            .bind(source_session_id)
            .bind(chunk_idx)
            .bind(mined)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO pans_memories (id, content, memory_type, metadata, source_task_id, source_agent_id, source_session_id, chunk_idx, mined) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(id)
            .bind(content)
            .bind(memory_type)
            .bind(metadata)
            .bind(source_task_id)
            .bind(source_agent_id)
            .bind(source_session_id)
            .bind(chunk_idx)
            .bind(mined)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok((id, embedded))
}

/// Context-overflow recovery: when a task fails with a context-limit error and has a
/// session, retry once with a recalled digest prepended (chain-style queued task).
pub async fn maybe_recover_overflow(
    state: &AppState,
    task_id: Uuid,
    agent_id: &str,
    session_id: Option<&str>,
    depth: i32,
    prompt: &str,
    error: Option<&str>,
) -> anyhow::Result<()> {
    let Some(err) = error else { return Ok(()) };
    let Some(session) = session_id else { return Ok(()) };
    if depth + 1 > state.cfg.max_chain_depth {
        return Ok(());
    }
    let matched: bool = sqlx::query_scalar("SELECT ($1::text ~* $2::text)")
        .bind(err)
        .bind(OVERFLOW_RE)
        .fetch_one(&state.pool)
        .await?;
    if !matched {
        return Ok(());
    }
    let cnt: i32 = sqlx::query_scalar("SELECT recover_retry_count FROM pans_tasks WHERE id = $1")
        .bind(task_id)
        .fetch_one(&state.pool)
        .await?;
    if cnt > 0 {
        return Ok(());
    }
    sqlx::query("UPDATE pans_tasks SET recover_retry_count = 1 WHERE id = $1")
        .bind(task_id)
        .execute(&state.pool)
        .await?;
    let digest = build_recall_digest(state, session, prompt, 8000).await.unwrap_or_default();
    let new_id = Uuid::new_v4();
    let new_prompt = format!(
        "[上下文超限自动恢复：以下为记忆库回捞的历史摘要]\n{}\n\n[继续原任务]\n{}",
        digest, prompt
    );
    sqlx::query(
        "INSERT INTO pans_tasks (id, agent_id, prompt, session_id, status, claimable, parent_task_id, chain_depth) \
         VALUES ($1,$2,$3,$4,'queued',true,$5,$6)",
    )
    .bind(new_id)
    .bind(agent_id)
    .bind(&new_prompt)
    .bind(session)
    .bind(task_id)
    .bind(depth + 1)
    .execute(&state.pool)
    .await?;
    crate::events::append_event(
        &state.pool,
        new_id,
        "memory.recovery_retry",
        "kernel",
        json!({
            "recovered_from": task_id.to_string(),
            "digest_chars": digest.chars().count(),
        }),
    )
    .await?;
    tracing::info!("context overflow recovery: task {task_id} → {new_id}");
    Ok(())
}

/// Build a recovery digest for a session: most recent conversation chunks (chronological,
/// total capped) plus top semantic memories for `query`. Shared by the overflow-recovery
/// retry and the `memory_recall` MCP/REST surface.
pub async fn build_recall_digest(
    state: &AppState,
    session_id: &str,
    query: &str,
    max_chars: usize,
) -> anyhow::Result<String> {
    let chunks: Vec<(String,)> = sqlx::query_as(
        "SELECT content FROM pans_memories \
         WHERE source_session_id = $1 \
         ORDER BY created_at DESC LIMIT 12",
    )
    .bind(session_id)
    .fetch_all(&state.pool)
    .await?;
    let mut parts: Vec<String> = chunks.iter().rev().map(|(c,)| c.clone()).collect();
    let mut total: usize = parts.iter().map(|p| p.chars().count()).sum();
    while total > max_chars && parts.len() > 1 {
        let drop = parts.remove(0);
        total -= drop.chars().count();
    }
    let mut out = parts.join("\n\n---\n\n");
    if !query.trim().is_empty() {
        let sem = crate::api::search_memories_value(state, query).await.ok();
        if let Some(arr) = sem.as_ref().and_then(|v| v.as_array()) {
            let mut top = Vec::new();
            for m in arr.iter().take(3) {
                if let Some(c) = m.get("content").and_then(|v| v.as_str()) {
                    top.push(c.to_string());
                }
            }
            if !top.is_empty() {
                out.push_str("\n\n[语义相关记忆]\n");
                out.push_str(&top.join("\n- "));
            }
        }
    }
    Ok(out)
}