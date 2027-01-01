//! P2 worker isolation: task execution lives in a separate OS process
//! (`pans-agent-osd --worker`) coordinated through Postgres leases, so kernel
//! restarts no longer kill in-flight tasks. The kernel becomes control plane
//! only: it queues tasks and reclaims tasks whose worker lease expired.
//!
//! Claim fencing: only rows explicitly marked `claimable = true` by current
//! producers are claimable, and every claim stamps a fresh `claim_token`
//! (fencing token) that the execution must present on lease refreshes and
//! completion — superseded executions can no longer act on a task.

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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

// ---------------------------------------------------------------------------
// Active execution registry (process-wide)
// ---------------------------------------------------------------------------

/// One in-flight execution owned by this worker process.
struct ActiveExecution {
    token: Uuid,
    aborted: AtomicBool,
    notify: tokio::sync::Notify,
}

/// Executions currently running in this process, keyed by task id. Lets
/// `complete_task` fence superseded executions and lets the lease heartbeat
/// signal lease loss to the execution.
static ACTIVE: OnceLock<Mutex<std::collections::HashMap<Uuid, std::sync::Arc<ActiveExecution>>>> =
    OnceLock::new();

fn active_map() -> &'static Mutex<std::collections::HashMap<Uuid, std::sync::Arc<ActiveExecution>>> {
    ACTIVE.get_or_init(Default::default)
}

/// Register an active execution for `task_id` under a fresh claim token.
/// Returns the execution handle (abort flag + notify) for the caller.
fn register_active(task_id: Uuid, token: Uuid) -> std::sync::Arc<ActiveExecution> {
    let exec = std::sync::Arc::new(ActiveExecution {
        token,
        aborted: AtomicBool::new(false),
        notify: tokio::sync::Notify::new(),
    });
    active_map()
        .lock()
        .expect("active registry poisoned")
        .insert(task_id, exec.clone());
    exec
}

/// Remove the execution for `task_id`, but only when the registry still holds
/// the given token (a later claim for the same task must never be dropped by
/// an older execution's cleanup).
fn unregister_active(task_id: Uuid, token: Uuid) {
    let mut map = active_map().lock().expect("active registry poisoned");
    if let Some(exec) = map.get(&task_id) {
        if exec.token == token {
            map.remove(&task_id);
        }
    }
}

/// The claim token of the execution this process is running for `task_id`,
/// or `None` when the task is not executing here (kernel control plane, or
/// already finished). Consumed by `events::complete_task` to fence stale
/// executions from completing a superseded/resumed task.
pub fn active_claim_token(task_id: Uuid) -> Option<Uuid> {
    active_map()
        .lock()
        .expect("active registry poisoned")
        .get(&task_id)
        .map(|e| e.token)
}

/// True once the lease heartbeat has marked this execution's lease lost.
/// Query surface for adapter-side cooperative cancellation (not yet wired in).
#[allow(dead_code)]
pub fn is_task_aborted(task_id: Uuid) -> bool {
    active_map()
        .lock()
        .expect("active registry poisoned")
        .get(&task_id)
        .is_some_and(|e| e.aborted.load(Ordering::Acquire))
}

/// Snapshot of the task ids this process is currently executing.
fn active_ids() -> Vec<Uuid> {
    active_map()
        .lock()
        .expect("active registry poisoned")
        .keys()
        .copied()
        .collect()
}

impl ActiveExecution {
    fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    fn mark_aborted(&self) {
        self.aborted.store(true, Ordering::Release);
        self.notify.notify_one();
    }
}

/// Wait until the execution is marked aborted (lease lost).
async fn wait_until_aborted(exec: std::sync::Arc<ActiveExecution>) {
    loop {
        exec.notify.notified().await;
        if exec.is_aborted() {
            return;
        }
    }
}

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
    let mut child = std::process::Command::new(exe)
        .arg("--worker")
        .stdin(Stdio::null())
        .spawn()?;
    tracing::info!(pid = child.id(), "spawned worker process");
    // Reap the child on a blocking thread so exited workers never linger as
    // zombies while the kernel parent stays alive.
    std::thread::spawn(move || match child.wait() {
        Ok(status) => tracing::info!("worker process exited: {status}"),
        Err(e) => tracing::warn!("worker process wait failed: {e}"),
    });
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

/// Which task state an expired in-flight task is classified into, plus the
/// matching UPDATE guard. Pure so the classification logic is unit-testable.
fn expired_recovery_query(status: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match status {
        "running" => Some((
            "interrupted",
            "worker lease expired while task was in flight; needs manual resume",
            "WHERE id = $1 AND status = 'running' AND (lease_until IS NULL OR lease_until < now())",
        )),
        "cancelling" => Some((
            "cancelled",
            "worker lease expired while task was cancelling",
            "WHERE id = $1 AND status = 'cancelling' AND (lease_until IS NULL OR lease_until < now())",
        )),
        _ => None,
    }
}

/// Recover expired in-flight tasks per task in one transaction each: the
/// status transition and its `task.lease_expired` event commit together, so
/// the event history can never diverge from task state. Afterwards the
/// affected agent profiles are reconciled with their remaining active tasks.
pub async fn recover_expired_leases(pool: &PgPool) -> anyhow::Result<u64> {
    let mut recovered: u64 = 0;
    for source in ["running", "cancelling"] {
        let Some((final_status, default_error, where_clause)) = expired_recovery_query(source) else {
            continue;
        };
        let ids: Vec<Uuid> = sqlx::query_scalar(&format!(
            "SELECT id FROM pans_tasks WHERE status = '{source}' AND finished_at IS NULL \
             AND (lease_until IS NULL OR lease_until < now())"
        ))
        .fetch_all(pool)
        .await?;
        for id in ids {
            let mut tx = pool.begin().await?;
            let agent: Option<String> = sqlx::query_scalar(&format!(
                "UPDATE pans_tasks SET status = '{final_status}', \
                 error = COALESCE(error, '{default_error}'), \
                 updated_at = now(), finished_at = now() \
                 {where_clause} RETURNING agent_id"
            ))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(agent) = agent {
                crate::events::append_event_conn(&mut tx, id, "task.lease_expired", "kernel", json!({}))
                    .await?;
                tx.commit().await?;
                recovered += 1;
                if let Err(e) = crate::events::reconcile_agent_profile(pool, &agent).await {
                    tracing::warn!("profile reconcile failed for agent {agent}: {e:#}");
                }
            } else {
                tx.rollback().await?;
            }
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

/// Fail queued tasks whose agent is missing, disabled or deleted: the claim
/// query can never pick them up, so without this they would stay queued
/// forever and keep consuming the API's active-task allowance. The status
/// transition and its `task.failed` event commit in one transaction.
pub async fn fail_tasks_for_unavailable_agents(pool: &PgPool) -> anyhow::Result<u64> {
    const REASON: &str = "agent is disabled or deleted; task cannot be claimed";
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT t.id FROM pans_tasks t \
         WHERE t.status = 'queued' AND t.finished_at IS NULL \
           AND NOT EXISTS (SELECT 1 FROM pans_agent_profiles a \
                           WHERE a.id = t.agent_id AND a.enabled = true AND a.deleted_at IS NULL)",
    )
    .fetch_all(pool)
    .await?;
    let mut failed: u64 = 0;
    for id in ids {
        let mut tx = pool.begin().await?;
        let agent: Option<String> = sqlx::query_scalar(
            "UPDATE pans_tasks SET status = 'failed', error = $2, finished_at = now(), \
             updated_at = now(), claimable = false \
             WHERE id = $1 AND status = 'queued' RETURNING agent_id",
        )
        .bind(id)
        .bind(REASON)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(agent) = agent {
            crate::events::append_event_conn(
                &mut tx,
                id,
                "task.failed",
                "kernel",
                json!({"error": REASON, "agent_id": agent}),
            )
            .await?;
            tx.commit().await?;
            failed += 1;
            if let Err(e) = crate::events::reconcile_agent_profile(pool, &agent).await {
                tracing::warn!("profile reconcile failed for agent {agent}: {e:#}");
            }
        } else {
            tx.rollback().await?;
        }
    }
    if failed > 0 {
        tracing::warn!("worker recovery: failed {failed} queued task(s) for unavailable agent(s)");
    }
    Ok(failed)
}

/// Kernel background loop: run lease recovery, the unavailable-agent sweep and
/// the profile reconciliation every 5s.
pub async fn run_recovery_loop(state: AppState) {
    let mut ticker = tokio::time::interval(Duration::from_secs(5));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(e) = recover_expired_leases(&state.pool).await {
            tracing::warn!("lease recovery loop error: {e:#}");
        }
        if let Err(e) = fail_tasks_for_unavailable_agents(&state.pool).await {
            tracing::warn!("unavailable-agent sweep error: {e:#}");
        }
        if let Err(e) = crate::events::reconcile_all_agent_profiles(&state.pool).await {
            tracing::warn!("agent profile reconcile error: {e:#}");
        }
    }
}

// ---------------------------------------------------------------------------
// Worker mode (`pans-agent-osd --worker`)
// ---------------------------------------------------------------------------

/// A task claimed by this worker: the row data plus the fencing token the
/// execution must present on lease refreshes and completion.
#[derive(Clone, Debug)]
struct ClaimedTask {
    id: Uuid,
    agent_id: String,
    prompt: String,
    session_id: Option<String>,
    token: Uuid,
}

/// Claim one queued task (FIFO) when the global active-task cap leaves spare
/// capacity, stamping a fresh claim token. The cap check and the claim run in
/// one statement, and only rows explicitly marked `claimable` are visible —
/// so two workers can never both observe spare capacity, and tasks an old
/// kernel might still execute in-process (claimable default false) are
/// invisible to this worker. Tasks this process is already executing are
/// excluded via `exclude_ids`. Claiming and the `task.dispatched` event share
/// one transaction: a failed event write rolls the claim back, and the
/// creation event (committed by the producer before the row became claimable)
/// always precedes dispatch.
async fn claim_one(
    pool: &PgPool,
    worker: &str,
    max_active: i64,
    exclude_ids: &[Uuid],
) -> anyhow::Result<Option<ClaimedTask>> {
    let token = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let claimed: Option<ClaimedTask> = sqlx::query_as::<
        _,
        (Uuid, String, String, Option<String>, Uuid),
    >(
        "WITH candidate AS ( \
           SELECT t.id FROM pans_tasks t \
           JOIN pans_agent_profiles a ON a.id = t.agent_id AND a.enabled = true AND a.deleted_at IS NULL \
           WHERE t.status = 'queued' AND t.finished_at IS NULL AND t.claimable = true \
             AND NOT (t.id = ANY($4::uuid[])) \
             AND (SELECT count(*) FROM pans_tasks x \
                  WHERE x.status IN ('running','waiting_approval','cancelling') AND x.finished_at IS NULL) < $1 \
           ORDER BY t.created_at, t.id LIMIT 1 FOR UPDATE SKIP LOCKED \
         ) \
         UPDATE pans_tasks t SET status = 'running', worker_id = $2, \
           lease_until = now() + make_interval(secs => $3), heartbeat_at = now(), \
           claim_token = $5, claimable = false, run_id = NULL, updated_at = now() \
         WHERE t.id = (SELECT id FROM candidate) AND t.status = 'queued' AND t.claimable = true \
         RETURNING t.id, t.agent_id, t.prompt, t.session_id, t.claim_token",
    )
    .bind(max_active)
    .bind(worker)
    .bind(LEASE_SECS as i32)
    .bind(exclude_ids)
    .bind(token)
    .fetch_optional(&mut *tx)
    .await?
    .map(|(id, agent_id, prompt, session_id, token)| ClaimedTask {
        id,
        agent_id,
        prompt,
        session_id,
        token,
    });
    if let Some(task) = &claimed {
        crate::events::append_event_conn(
            &mut tx,
            task.id,
            "task.dispatched",
            "worker",
            json!({"worker_id": worker}),
        )
        .await?;
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(claimed)
}

/// Refresh this worker's task lease. Returns `Ok(true)` while the lease was
/// renewed, `Ok(false)` once the task is no longer an in-flight task owned by
/// this worker under this claim token, and `Err` on transient DB errors (the
/// caller retries instead of treating a DB blip as lease loss).
async fn refresh_task_lease(
    pool: &PgPool,
    task_id: Uuid,
    worker: &str,
    token: Uuid,
) -> anyhow::Result<bool> {
    let r = sqlx::query(
        "UPDATE pans_tasks SET lease_until = now() + make_interval(secs => $4), heartbeat_at = now() \
         WHERE id = $1 AND worker_id = $2 AND claim_token = $3 \
           AND status IN ('running','waiting_approval','cancelling') AND finished_at IS NULL",
    )
    .bind(task_id)
    .bind(worker)
    .bind(token)
    .bind(LEASE_SECS)
    .execute(pool)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Task-lease heartbeat tied to the execution: every HEARTBEAT_SECS, refresh
/// the lease; a confirmed lease loss marks the execution aborted (the claim
/// loop's task watcher then aborts the child), and transient DB errors are
/// retried every 2s until they persist for a full lease window (after which
/// the lease is treated as expired and the execution is aborted).
async fn heartbeat_task_lease(
    pool: PgPool,
    task_id: Uuid,
    worker: String,
    token: Uuid,
    active: std::sync::Arc<ActiveExecution>,
) {
    let mut error_since: Option<tokio::time::Instant> = None;
    let mut delay = Duration::from_secs(HEARTBEAT_SECS);
    loop {
        tokio::time::sleep(delay).await;
        match refresh_task_lease(&pool, task_id, &worker, token).await {
            Ok(true) => {
                // Back to a clean state: the next failure restarts the
                // continuous-error window from scratch.
                error_since = None;
                delay = Duration::from_secs(HEARTBEAT_SECS);
            }
            Ok(false) => {
                tracing::warn!("worker lost lease for task {task_id}; aborting execution");
                active.mark_aborted();
                return;
            }
            Err(e) => {
                let since = *error_since.get_or_insert_with(tokio::time::Instant::now);
                tracing::warn!("lease refresh failed for task {task_id}: {e:#}; retrying");
                if since.elapsed() >= Duration::from_secs(LEASE_SECS as u64) {
                    tracing::warn!(
                        "lease refresh failed continuously for over {LEASE_SECS}s for task {task_id}; treating lease as expired"
                    );
                    active.mark_aborted();
                    return;
                }
                delay = Duration::from_secs(2);
            }
        }
    }
}

/// Run a claimed task through the in-process agent stack: register the active
/// claim token (fencing completions and lease refreshes), spawn the lease
/// heartbeat, start the agent, and watch the execution handle so its lifetime
/// is tied to both the lease heartbeat and lease loss.
async fn run_claimed_task(
    state: AppState,
    claimed: ClaimedTask,
    worker: String,
) {
    let ClaimedTask {
        id: task_id,
        agent_id,
        prompt,
        session_id,
        token,
    } = claimed;
    let active = register_active(task_id, token);

    let hb_state = state.clone();
    let hb_id = task_id;
    let hb_worker = worker.clone();
    let hb_token = token;
    let hb_active = active.clone();
    let heartbeat = tokio::spawn(async move {
        heartbeat_task_lease(hb_state.pool, hb_id, hb_worker, hb_token, hb_active).await;
    });
    let stop_heartbeat = || heartbeat.abort();

    match crate::agent::start_task(&state, task_id, &agent_id, &prompt, session_id.as_deref(), token).await
    {
        Err(e) => {
            tracing::error!("task {task_id} dispatch failed: {e:#}");
            match complete_task(&state, task_id, "failed", None, Some(&e.to_string())).await {
                Ok(true) => {
                    if let Err(ee) = append_event(
                        &state.pool,
                        task_id,
                        "task.failed",
                        "worker",
                        json!({"error": e.to_string()}),
                    )
                    .await
                    {
                        tracing::error!("task {task_id} failed-event write failed: {ee:#}");
                    }
                }
                Ok(false) => {} // already terminal or superseded by a newer claim
                Err(ce) => tracing::error!("task {task_id} failed-completion write failed: {ce:#}"),
            }
            stop_heartbeat();
            unregister_active(task_id, token);
        }
        Ok(mut exec_handle) => {
            if active.is_aborted() {
                // Lease was already lost while start_task was running.
                exec_handle.abort();
                let _ = exec_handle.await;
                stop_heartbeat();
                unregister_active(task_id, token);
                return;
            }
            tokio::select! {
                res = &mut exec_handle => {
                    stop_heartbeat();
                    // Keep the active token registered until every terminal
                    // write below is authorized by it (unregistering first
                    // would let finish_unfinished bypass the claim fence).
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            tracing::error!("task {task_id} execution ended with an error: {e:#}");
                            finish_unfinished(&state, task_id, &e.to_string()).await;
                        }
                        Err(join_err) => {
                            tracing::error!("task {task_id} execution task failed: {join_err}");
                            finish_unfinished(
                                &state,
                                task_id,
                                "worker execution task failed before recording a terminal status",
                            )
                            .await;
                        }
                    }
                    // The watcher returned without recording a terminal status
                    // (panic swallowed upstream, or abandoned row): fail it so
                    // recovery never leaves it stuck as running.
                    finish_unfinished(
                        &state,
                        task_id,
                        "worker execution ended without a terminal status",
                    )
                    .await;
                    unregister_active(task_id, token);
                }
                _ = wait_until_aborted(active.clone()) => {
                    tracing::warn!("task {task_id} lease lost; aborting worker execution");
                    exec_handle.abort();
                    let _ = exec_handle.await;
                    stop_heartbeat();
                    unregister_active(task_id, token);
                    // Do NOT complete: recovery or the next claim owns the task.
                }
            }
        }
    }
}

/// If the task row is still in-flight (non-terminal), fail it with the given
/// message and record a `task.failed` event. Best-effort: the caller logs.
async fn finish_unfinished(state: &AppState, task_id: Uuid, message: &str) {
    // Only the currently registered claim may finish the row; once a resumed
    // task is re-claimed under a new token, an old execution's cleanup must
    // not complete or append events to the new generation.
    let Some(token) = active_claim_token(task_id) else {
        return;
    };
    let in_flight: bool = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM pans_tasks WHERE id = $1 AND finished_at IS NULL \
         AND status IN ('running','waiting_approval','cancelling') AND claim_token = $2",
    )
    .bind(task_id)
    .bind(token)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .is_some();
    if !in_flight {
        return;
    }
    match complete_task(state, task_id, "failed", None, Some(message)).await {
        Ok(true) => {
            if let Err(e) = append_event(
                &state.pool,
                task_id,
                "task.failed",
                "worker",
                json!({"error": message}),
            )
            .await
            {
                tracing::error!("task {task_id} failed-event write failed: {e:#}");
            }
        }
        Ok(false) => {}
        Err(e) => tracing::error!("task {task_id} completion write failed: {e:#}"),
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

    // Worker-row heartbeat; aborts only after the drain so committed claims
    // keep a live worker row while their tasks drain.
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

    // Claim loop. A committed claim is never abandoned: the loop only stops
    // between iterations (stop is checked before and after the sleep), so a
    // claimed task is always dispatched + spawned by this loop before it ends.
    let stopping = Arc::new(AtomicBool::new(false));
    let stop_notify = Arc::new(tokio::sync::Notify::new());
    let claim_stopping = stopping.clone();
    let claim_notify = stop_notify.clone();
    let claim_state = state.clone();
    let claim_id = id.clone();
    let mut claim_loop = tokio::spawn(async move {
        let max_active = claim_state.cfg.max_active_tasks;
        loop {
            if claim_stopping.load(Ordering::Acquire) {
                break;
            }
            tokio::select! {
                _ = claim_notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(400)) => {}
            }
            if claim_stopping.load(Ordering::Acquire) {
                break;
            }
            match claim_one(&claim_state.pool, &claim_id, max_active, &active_ids()).await {
                Ok(Some(claimed)) => {
                    tokio::spawn(run_claimed_task(
                        claim_state.clone(),
                        claimed,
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
    stop_notify.notify_one();
    // Await (do NOT abort) the claim loop so its current iteration — including
    // any committed claim — finishes before the drain begins. `timeout` needs
    // `&mut`, which leaves the handle available for the abort-on-stuck path.
    let claim_grace = tokio::time::timeout(Duration::from_secs(5), &mut claim_loop).await;
    if claim_grace.is_err() {
        tracing::warn!("claim loop did not finish within 5s of shutdown; aborting");
        claim_loop.abort();
    }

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

    // Only after the drain: retire the worker row and release the lock.
    heartbeat.abort();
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

    /// The active registry is process-global; serialize the registry tests so
    /// one test's entries never leak into another's assertions.
    static REGISTRY_TEST_LOCK: Mutex<()> = Mutex::new(());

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

    #[test]
    fn expired_recovery_classifies_running_and_cancelling() {
        let (status, err, guard) = expired_recovery_query("running").unwrap();
        assert_eq!(status, "interrupted");
        assert!(guard.contains("status = 'running'"));
        assert!(err.contains("needs manual resume"));
        let (status, _, guard) = expired_recovery_query("cancelling").unwrap();
        assert_eq!(status, "cancelled");
        assert!(guard.contains("status = 'cancelling'"));
        // Queued/waiting_approval/terminal tasks are never lease-recovered.
        assert!(expired_recovery_query("queued").is_none());
        assert!(expired_recovery_query("waiting_approval").is_none());
        assert!(expired_recovery_query("completed").is_none());
    }

    #[test]
    fn active_registry_token_fencing() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let task_id = Uuid::new_v4();
        let token_a = Uuid::new_v4();
        let token_b = Uuid::new_v4();

        // Unregistered tasks have no active claim.
        assert_eq!(active_claim_token(task_id), None);
        assert!(!is_task_aborted(task_id));

        let exec_a = register_active(task_id, token_a);
        assert_eq!(active_claim_token(task_id), Some(token_a));
        assert_eq!(active_ids(), vec![task_id]);

        // A stale execution (token mismatch) must not unregister the current one.
        unregister_active(task_id, token_b);
        assert_eq!(active_claim_token(task_id), Some(token_a));

        // Aborting marks the shared handle and the registry lookup.
        exec_a.mark_aborted();
        assert!(exec_a.is_aborted());
        assert!(is_task_aborted(task_id));

        // The current token unregisters cleanly.
        unregister_active(task_id, token_a);
        assert_eq!(active_claim_token(task_id), None);
        assert!(!is_task_aborted(task_id));
        assert!(active_ids().is_empty());

        // Unregistering an unknown task is a no-op.
        unregister_active(Uuid::new_v4(), token_b);
    }

    #[tokio::test]
    async fn wait_until_aborted_returns_after_mark() {
        // TryLock loop: the registry mutex is only ever held briefly, and
        // std::sync::Mutex has no async/blocking lock.
        while REGISTRY_TEST_LOCK.try_lock().is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let task_id = Uuid::new_v4();
        let token = Uuid::new_v4();
        let exec = register_active(task_id, token);
        let waiter = {
            let exec = exec.clone();
            tokio::spawn(async move { wait_until_aborted(exec).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        exec.mark_aborted();
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("waiter should complete after mark_aborted")
            .unwrap();
        unregister_active(task_id, token);
    }
}