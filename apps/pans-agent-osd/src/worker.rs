//! P2 worker isolation: task execution lives in a separate OS process
//! (`pans-agent-osd --worker`) coordinated through Postgres leases, so kernel
//! restarts no longer kill in-flight tasks. The kernel becomes control plane
//! only: it queues tasks and reclaims tasks whose worker lease expired.

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::events::{append_event, complete_task};
use crate::state::AppState;

/// How long a claimed task's lease stays valid without a heartbeat refresh.
pub const LEASE_SECS: i64 = 45;
/// Heartbeat interval for both the worker row and in-flight task leases.
pub const HEARTBEAT_SECS: u64 = 10;
/// Session-level advisory lock key ("PANSW" + shape); held for the worker's
/// whole lifetime so only one worker process is active at a time.
const WORKER_ADVISORY_LOCK: i64 = 0x50414e5357;
/// A worker counts as online while its heartbeat is fresher than this.
const WORKER_ONLINE_SECS: i64 = 30;

/// Stable-ish unique worker id: host + pid + a random suffix so pid reuse
/// after a crash can never collide with a live worker's row.
pub fn worker_id() -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "worker".to_string());
    format!(
        "{}-{}-{}",
        host,
        std::process::id(),
        Uuid::new_v4().simple()
    )
}

fn autostart_disabled() -> bool {
    matches!(
        std::env::var("PANS_WORKER_AUTOSTART").ok().as_deref(),
        Some("0") | Some("false") | Some("off")
    )
}

/// Spawn `pans-agent-osd --worker` (same binary, worker mode) in the
/// background. stdout/stderr are inherited so worker logs land in the kernel
/// log. Returns false when autostart is disabled via PANS_WORKER_AUTOSTART=0.
/// A duplicate worker exits immediately on its advisory-lock check, so
/// spawning unconditionally is safe.
pub fn spawn_worker_process(_disabled_env: &str) -> anyhow::Result<bool> {
    if autostart_disabled() {
        return Ok(false);
    }
    let exe = std::env::current_exe()?;
    let child = std::process::Command::new(exe)
        .arg("--worker")
        .stdin(Stdio::null())
        .spawn()?;
    tracing::info!(pid = child.id(), "spawned worker process");
    Ok(true)
}

/// Kernel-side safety net: every 10s, make sure at least one live worker
/// exists; spawn one when none is online (autostart opt-out disables this).
pub async fn ensure_worker_loop(state: AppState) {
    if autostart_disabled() {
        tracing::info!("worker autostart disabled (PANS_WORKER_AUTOSTART); skipping ensure loop");
        return;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut ticker = tokio::time::interval(Duration::from_secs(10));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let live: Result<i64, sqlx::Error> = sqlx::query_scalar(
            "SELECT count(*) FROM pans_workers WHERE status = 'online' AND heartbeat_at > now() - make_interval(secs => $1)",
        )
        .bind(WORKER_ONLINE_SECS)
        .fetch_one(&state.pool)
        .await;
        match live {
            Ok(0) => {
                tracing::info!("no online worker detected; spawning one");
                if let Err(e) = spawn_worker_process("") {
                    tracing::warn!("failed to spawn worker process: {e}");
                }
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("worker liveness check failed: {e}"),
        }
    }
}

/// Pure lease check used by the recovery queries' client-side confirmation.
#[allow(dead_code)] // exercised by unit tests; SQL queries do the runtime check
pub fn is_lease_expired(
    lease_until: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    lease_until.is_none_or(|t| t < now)
}

/// Kernel-side recovery: tasks whose worker lease expired while in flight are
/// classified (running -> interrupted, cancelling -> cancelled) and stale
/// worker rows are marked offline. Queued and waiting_approval tasks are
/// never touched — the worker queue consumes queued tasks and approvals
/// persist independently of any worker.
pub async fn recover_expired_leases(pool: &PgPool) -> anyhow::Result<u64> {
    let mut recovered: u64 = 0;

    let running_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM pans_tasks WHERE status = 'running' AND finished_at IS NULL \
         AND (lease_until IS NULL OR lease_until < now())",
    )
    .fetch_all(pool)
    .await?;
    for id in running_ids {
        let updated = sqlx::query(
            "UPDATE pans_tasks SET status = 'interrupted', \
             error = COALESCE(error, 'worker lease expired while task was in flight; needs manual resume'), \
             updated_at = now(), finished_at = now() \
             WHERE id = $1 AND status = 'running' AND (lease_until IS NULL OR lease_until < now())",
        )
        .bind(id)
        .execute(pool)
        .await?
        .rows_affected();
        if updated == 1 {
            append_event(pool, id, "task.lease_expired", "kernel", json!({})).await?;
            recovered += 1;
        }
    }

    let cancelling_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM pans_tasks WHERE status = 'cancelling' AND finished_at IS NULL \
         AND (lease_until IS NULL OR lease_until < now())",
    )
    .fetch_all(pool)
    .await?;
    for id in cancelling_ids {
        let updated = sqlx::query(
            "UPDATE pans_tasks SET status = 'cancelled', \
             error = COALESCE(error, 'worker lease expired while task was cancelling'), \
             updated_at = now(), finished_at = now() \
             WHERE id = $1 AND status = 'cancelling' AND (lease_until IS NULL OR lease_until < now())",
        )
        .bind(id)
        .execute(pool)
        .await?
        .rows_affected();
        if updated == 1 {
            append_event(pool, id, "task.lease_expired", "kernel", json!({})).await?;
            recovered += 1;
        }
    }

    let offlined = sqlx::query(
        "UPDATE pans_workers SET status = 'offline' WHERE status = 'online' AND heartbeat_at < now() - make_interval(secs => $1)",
    )
    .bind(WORKER_ONLINE_SECS)
    .execute(pool)
    .await?
    .rows_affected();
    if offlined > 0 {
        tracing::info!("worker recovery: marked {offlined} stale worker(s) offline");
    }
    if recovered > 0 {
        tracing::warn!("worker recovery: classified {recovered} task(s) with expired leases");
    }
    Ok(recovered)
}

/// Kernel background loop: run lease recovery every 5s.
pub async fn run_recovery_loop(state: AppState) {
    let mut ticker = tokio::time::interval(Duration::from_secs(5));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(e) = recover_expired_leases(&state.pool).await {
            tracing::warn!("lease recovery loop error: {e:#}");
        }
    }
}

// ---------------------------------------------------------------------------
// Worker mode (`pans-agent-osd --worker`)
// ---------------------------------------------------------------------------

/// Claim one queued task (FIFO) under `FOR UPDATE SKIP LOCKED` when the global
/// active-task cap leaves spare capacity. The cap and the claim run in a single
/// statement, so two workers can never both observe spare capacity.
/// Returns (task_id, agent_id, prompt, session_id).
async fn claim_one(
    pool: &PgPool,
    worker: &str,
    max_active: i64,
) -> anyhow::Result<Option<(Uuid, String, String, Option<String>)>> {
    let claimed: Option<(Uuid, String, String, Option<String>)> = sqlx::query_as(
        "WITH candidate AS ( \
           SELECT t.id FROM pans_tasks t \
           JOIN pans_agent_profiles a ON a.id = t.agent_id AND a.enabled = true AND a.deleted_at IS NULL \
           WHERE t.status = 'queued' AND t.finished_at IS NULL \
             AND (SELECT count(*) FROM pans_tasks x \
                  WHERE x.status IN ('running','waiting_approval','cancelling') AND x.finished_at IS NULL) < $1 \
           ORDER BY t.created_at, t.id LIMIT 1 FOR UPDATE SKIP LOCKED \
         ) \
         UPDATE pans_tasks t SET status = 'running', worker_id = $2, \
           lease_until = now() + make_interval(secs => $3), heartbeat_at = now(), updated_at = now() \
         WHERE t.id = (SELECT id FROM candidate) AND t.status = 'queued' \
         RETURNING t.id, t.agent_id, t.prompt, t.session_id",
    )
    .bind(max_active)
    .bind(worker)
    .bind(LEASE_SECS)
    .fetch_optional(pool)
    .await?;
    Ok(claimed)
}

/// Refresh this worker's task lease; stops (and reports false) once the task
/// is no longer a running task owned by this worker.
async fn refresh_task_lease(pool: &PgPool, task_id: Uuid, worker_id: &str) -> bool {
    let updated = sqlx::query(
        "UPDATE pans_tasks SET lease_until = now() + make_interval(secs => $3), heartbeat_at = now() \
         WHERE id = $1 AND worker_id = $2 AND status IN ('running','waiting_approval','cancelling') AND finished_at IS NULL",
    )
    .bind(task_id)
    .bind(worker_id)
    .bind(LEASE_SECS)
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0);
    updated > 0
}

/// Run a claimed task through the in-process agent stack. The task-lease
/// heartbeat is spawned detached ahead of `start_task` (whose first tick is
/// immediate) and lives on its own: `start_task` returns after spawning the
/// agent loop for root/cli/pi/session kinds, and the heartbeat only exits once
/// the row is no longer this worker's in-flight task.
async fn run_claimed_task(
    state: AppState,
    task_id: Uuid,
    agent_id: String,
    prompt: String,
    session_id: Option<String>,
    worker: String,
) {
    let hb_state = state.clone();
    let hb_id = task_id;
    let hb_worker = worker.clone();
    tokio::spawn(async move {
        loop {
            if !refresh_task_lease(&hb_state.pool, hb_id, &hb_worker).await {
                break;
            }
            tokio::time::sleep(Duration::from_secs(HEARTBEAT_SECS)).await;
        }
    });

    match crate::agent::start_task(&state, task_id, &agent_id, &prompt, session_id.as_deref()).await {
        Ok(_run_id) => {}
        Err(e) => {
            tracing::error!("task {task_id} dispatch failed: {e:#}");
            let _ = complete_task(&state, task_id, "failed", None, Some(&e.to_string())).await;
            let _ = append_event(
                &state.pool,
                task_id,
                "task.failed",
                "worker",
                json!({"error": e.to_string()}),
            )
            .await;
        }
    }
}

/// Worker-mode entrypoint: hold the singleton advisory lock, register in
/// pans_workers, heartbeat, and claim queued tasks until SIGINT/SIGTERM, then
/// drain in-flight tasks (PANS_WORKER_DRAIN_SECS, default 30) and exit.
pub async fn run(state: AppState) -> anyhow::Result<()> {
    // Session-level advisory lock on a dedicated pooled connection held for
    // the whole run: a second worker (or a stale spawn) exits immediately.
    let mut lock_conn = state.pool.acquire().await?;
    let got: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(WORKER_ADVISORY_LOCK).fetch_one(&mut *lock_conn).await?;
    if !got {
        tracing::info!("another pans worker is already active; exiting");
        return Ok(());
    }
    let id = worker_id();
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "local".into());
    tracing::info!(worker_id = %id, pid = std::process::id(), "worker process started");
    let pid = std::process::id() as i32;
    sqlx::query(
        "INSERT INTO pans_workers (id, host, pid, status, heartbeat_at) \
         VALUES ($1, $2, $3, 'online', now()) \
         ON CONFLICT (id) DO UPDATE SET host = EXCLUDED.host, pid = EXCLUDED.pid, \
           status = 'online', heartbeat_at = now()",
    )
    .bind(&id)
    .bind(&host)
    .bind(pid)
    .execute(&state.pool)
    .await?;

    // Worker-row heartbeat; aborts when run() ends.
    let hb_state = state.clone();
    let hb_id = id.clone();
    let heartbeat = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(HEARTBEAT_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let updated = sqlx::query(
                "UPDATE pans_workers SET heartbeat_at = now(), status = 'online' WHERE id = $1",
            )
            .bind(&hb_id)
            .execute(&hb_state.pool)
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);
            if updated == 0 {
                // Row vanished (foreign cleanup); re-register.
                let _ = sqlx::query(
                    "INSERT INTO pans_workers (id, host, pid, status, heartbeat_at) \
                     VALUES ($1, $2, $3, 'online', now()) \
                     ON CONFLICT (id) DO UPDATE SET status = 'online', heartbeat_at = now()",
                )
                .bind(&hb_id)
                .bind(&host)
                .bind(pid)
                .execute(&hb_state.pool)
                .await;
            }
        }
    });

    // Claim loop.
    let stopping = Arc::new(AtomicBool::new(false));
    let claim_stopping = stopping.clone();
    let claim_state = state.clone();
    let claim_id = id.clone();
    let claim_loop = tokio::spawn(async move {
        let max_active = claim_state.cfg.max_active_tasks;
        let mut ticker = tokio::time::interval(Duration::from_millis(400));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if claim_stopping.load(Ordering::Acquire) {
                break;
            }
            match claim_one(&claim_state.pool, &claim_id, max_active).await {
                Ok(Some((task_id, agent_id, prompt, session_id))) => {
                    let _ = append_event(
                        &claim_state.pool,
                        task_id,
                        "task.dispatched",
                        "worker",
                        json!({"worker_id": claim_id}),
                    )
                    .await;
                    tokio::spawn(run_claimed_task(
                        claim_state.clone(),
                        task_id,
                        agent_id,
                        prompt,
                        session_id,
                        claim_id.clone(),
                    ));
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("worker claim error: {e:#}");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    });

    // Wait for ctrl-c / SIGTERM, then stop claiming and drain.
    let reason = wait_worker_signal().await;
    tracing::info!(reason, "worker shutdown requested; draining");
    stopping.store(true, Ordering::Release);
    claim_loop.abort();
    heartbeat.abort();

    let drain_secs: u64 = std::env::var("PANS_WORKER_DRAIN_SECS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(30)
        .min(600);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(drain_secs);
    let owned = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pans_tasks WHERE worker_id = $1 \
             AND status IN ('running','waiting_approval','cancelling') AND finished_at IS NULL",
        )
        .bind(&id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0)
    };
    let mut remaining = owned().await;
    while remaining > 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
        remaining = owned().await;
    }
    if remaining > 0 {
        tracing::warn!(
            remaining,
            "worker drain deadline ({drain_secs}s) expired with tasks still in flight; leases will expire"
        );
    } else {
        tracing::info!("worker drain complete");
    }

    let _ = sqlx::query("UPDATE pans_workers SET status = 'offline', heartbeat_at = now() WHERE id = $1")
        .bind(&id)
        .execute(&state.pool)
        .await;
    tracing::info!("worker process exiting (advisory lock released with pool connection)");
    // Dropping lock_conn releases the advisory lock; the explicit unlock keeps
    // intent obvious even though pool close would do the same.
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(WORKER_ADVISORY_LOCK)
        .fetch_one(&mut *lock_conn)
        .await;
    drop(lock_conn);
    Ok(())
}

async fn wait_worker_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = async {
                match term.as_mut().map(|s| s.recv()) {
                    Some(fut) => { fut.await; }
                    None => std::future::pending::<()>().await,
                }
            } => "SIGTERM received",
            _ = tokio::signal::ctrl_c() => "SIGINT (ctrl-c) received",
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await;
        "SIGINT (ctrl-c) received"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_id_contains_pid_and_suffix() {
        let id = worker_id();
        let pid = std::process::id().to_string();
        assert!(id.contains(&pid), "worker id {id} must contain pid {pid}");
        // host-pid-suffix: three parts, last one a 32-char hex uuid.
        let parts: Vec<&str> = id.split('-').collect();
        assert!(parts.len() >= 3, "worker id {id} should be host-pid-suffix");
        let suffix = parts.last().unwrap();
        assert_eq!(suffix.len(), 32, "suffix should be a hex uuid: {id}");
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()), "suffix not hex: {id}");
    }

    #[test]
    fn lease_expiry_cases() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-31T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(is_lease_expired(None, now), "missing lease is expired");
        let past = now - chrono::Duration::seconds(1);
        assert!(is_lease_expired(Some(past), now), "past lease is expired");
        let future = now + chrono::Duration::seconds(60);
        assert!(!is_lease_expired(Some(future), now), "future lease is live");
        assert!(!is_lease_expired(Some(now), now), "lease equal to now is not yet expired");
    }
}