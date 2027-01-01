use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use uuid::Uuid;

use crate::events::{append_event, complete_task};
use crate::herdr;
use crate::models;
use crate::scheduler;
use crate::state::AppState;

/// Start a task on the requested agent. Returns the handle of the spawned
/// executor/watcher task (errors bubble out of it) so the worker can tie the
/// lease heartbeat and abort-on-lease-loss to the execution's lifetime.
///
/// `claim_token` must be the token this execution's claim stamped on the task
/// row: ownership is validated atomically before anything is launched, so a
/// cancelled/superseded/re-claimed task is never started.
#[tracing::instrument(name = "agent.start_task", skip_all, fields(task_id = %task_id, agent = %agent_id))]
pub async fn start_task(
    state: &AppState,
    task_id: Uuid,
    agent_id: &str,
    prompt: &str,
    session_id: Option<&str>,
    claim_token: Uuid,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    // Ownership fence: the claim must still be current, the task must still be
    // in the claimed running state (not cancelled/terminal), and the agent
    // must still be enabled — checked before any runtime state is written or
    // any process is spawned.
    let owned: (String, Option<Uuid>, Option<bool>, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as(
            "SELECT t.status, t.claim_token, p.enabled, p.deleted_at \
             FROM pans_tasks t LEFT JOIN pans_agent_profiles p ON p.id = t.agent_id \
             WHERE t.id = $1",
        )
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| anyhow!("unknown task: {task_id}"))?;
    let (status, row_token, agent_enabled, agent_deleted_at) = owned;
    if status != "running" || row_token != Some(claim_token) {
        bail!(
            "task {task_id} no longer claimable/owned by this claim (status={status})"
        );
    }
    if agent_enabled != Some(true) || agent_deleted_at.is_some() {
        bail!("agent {agent_id} is disabled or deleted; task cannot be started");
    }
    let row: Option<(
        String,
        Value,
        Option<Uuid>,
        String,
        Option<String>,
        Option<String>,
        Option<Value>,
    )> = sqlx::query_as(
        "SELECT p.kind, p.config, p.model_endpoint_id, p.model_name, e.base_url, e.api_key, e.models \
         FROM pans_agent_profiles p LEFT JOIN pans_model_endpoints e ON e.id = p.model_endpoint_id \
         WHERE p.id = $1 AND p.deleted_at IS NULL",
    )
    .bind(agent_id)
    .fetch_optional(&state.pool)
    .await?;
    let (kind_raw, config, model_ep, model_name, base_url, api_key, ep_models) =
        row.ok_or_else(|| anyhow!("unknown agent: {agent_id}"))?;
    let kind = crate::kind::canonical_kind(&kind_raw).unwrap_or(kind_raw.as_str());
    scheduler::set_agent_runtime(&state.pool, agent_id, "working", Some(task_id)).await;
    match kind {
        "hermes" => start_hermes(state, task_id, prompt, session_id, claim_token).await,
        "pi" => {
            let mut override_model = None;
            let mname = model_name.trim();
            if !mname.is_empty() {
                if let (Some(ep_id), Some(base)) = (model_ep, base_url.as_deref()) {
                    let ctx = ep_models
                        .as_ref()
                        .and_then(|m| models::model_context_length(m, mname));
                    let provider = prepare_pi_provider(
                        &state.cfg.pi_agent_dir,
                        ep_id,
                        base,
                        api_key.as_deref().unwrap_or(""),
                        mname,
                        ctx,
                    )?;
                    override_model = Some((provider, mname.to_string()));
                }
            }
            start_pi(state, task_id, prompt, session_id, override_model, claim_token).await
        }
        "session" => start_herdr_session(state, task_id, prompt, &config, claim_token).await,
        "cli" => start_cli(state, task_id, prompt, &config, claim_token).await,
        "root" => {
            let mut root_model = None;
            let mname = model_name.trim();
            if !mname.is_empty() {
                if let Some(base) = base_url.as_deref() {
                    if !base.trim().is_empty() {
                        root_model = Some(crate::root::RootModel {
                            base_url: base.trim().to_string(),
                            api_key: api_key.clone().unwrap_or_default(),
                            model: mname.to_string(),
                        });
                    }
                }
            }
            crate::root::start_root(state, task_id, prompt.to_string(), &config, root_model, claim_token)
                .await
        }
        other => bail!("unsupported agent kind: {other}"),
    }
}

async fn start_hermes(
    state: &AppState,
    task_id: Uuid,
    prompt: &str,
    session_id: Option<&str>,
    claim_token: Uuid,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    let base = state.cfg.hermes_api_url.trim_end_matches('/').to_string();
    if base.is_empty() {
        bail!("HERMES_API_URL is not configured");
    }
    let mut payload = json!({
        "input": prompt,
        "instructions": "You are executing a task dispatched by the Pans Agent OS kernel. \
Use only the managed kernel MCP tools for file or shell operations. Keep the final answer concise."
    });
    if let Some(sid) = session_id {
        if !sid.is_empty() {
            payload["session_id"] = json!(sid);
        }
    }
    let resp = state
        .http
        .post(format!("{base}/v1/runs"))
        .bearer_auth(&state.cfg.hermes_api_key)
        .header("Idempotency-Key", task_id.to_string())
        .json(&payload)
        .send()
        .await?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        bail!("hermes POST /v1/runs failed: HTTP {status} {body}");
    }
    let run_id = body
        .get("run_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("hermes response missing run_id: {body}"))?
        .to_string();

    // Record the run id only while this claim still owns an in-flight task;
    // never resurrect a task the user cancelled or a newer claim superseded.
    let updated = sqlx::query(
        "UPDATE pans_tasks SET run_id = $2, updated_at = now() \
         WHERE id = $1 AND finished_at IS NULL AND claim_token = $3 \
           AND status IN ('running','waiting_approval','cancelling')",
    )
    .bind(task_id)
    .bind(&run_id)
    .bind(claim_token)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if updated != 1 {
        // The claim is gone (cancelled / superseded / recovered): stop the
        // just-created Hermes run so it does not run untracked.
        let _ = state
            .http
            .post(format!("{base}/v1/runs/{run_id}/stop"))
            .bearer_auth(&state.cfg.hermes_api_key)
            .send()
            .await;
        bail!("task {task_id} is no longer owned by this claim; hermes run {run_id} stopped");
    }
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({"run_id": run_id, "agent": "hermes"}),
    )
    .await?;

    let st = state.clone();
    let rid = run_id.clone();
    Ok(tokio::spawn(async move { hermes_watch(st, task_id, rid).await }))
}

async fn hermes_watch(state: AppState, task_id: Uuid, run_id: String) -> anyhow::Result<()> {
    let base = state.cfg.hermes_api_url.trim_end_matches('/').to_string();
    let mut last_status = String::new();
    let mut handled_approvals: HashSet<String> = HashSet::new();
    let mut failures: u32 = 0;
    let started = tokio::time::Instant::now();
    let timeout = Duration::from_secs(state.cfg.task_timeout_secs);

    loop {
        if started.elapsed() > timeout {
            let base = state.cfg.hermes_api_url.trim_end_matches('/').to_string();
            if !base.is_empty() {
                let _ = state
                    .http
                    .post(format!("{base}/v1/runs/{run_id}/stop"))
                    .bearer_auth(&state.cfg.hermes_api_key)
                    .send()
                    .await;
            }
            let msg = format!("task timed out after {}s", state.cfg.task_timeout_secs);
            complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
            append_event(
                &state.pool,
                task_id,
                "run.terminal",
                "hermes",
                json!({"status": "failed", "error": msg}),
            )
            .await?;
            break;
        }
        let resp = state
            .http
            .get(format!("{base}/v1/runs/{run_id}"))
            .bearer_auth(&state.cfg.hermes_api_key)
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                failures = 0;
                let v: Value = r.json().await.unwrap_or_else(|_| json!({}));
                let status = v
                    .get("status")
                    .and_then(|s| s.as_str())
                    .unwrap_or("unknown")
                    .to_string();

                if status != last_status {
                    append_event(
                        &state.pool,
                        task_id,
                        "status",
                        "hermes",
                        json!({"status": status, "last_event": v.get("last_event")}),
                    )
                    .await?;
                    last_status = status.clone();
                }

                if status == "waiting_for_approval" {
                    if let Some(appr) = v.get("approval") {
                        handle_hermes_approval(&state, task_id, &run_id, appr, &mut handled_approvals)
                            .await;
                    }
                }

                if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "interrupted") {
                    let output = v
                        .get("output")
                        .and_then(|x| x.as_str())
                        .or_else(|| v.get("result").and_then(|x| x.as_str()))
                        .map(|s| s.to_string());
                    let error = v.get("error").and_then(|x| x.as_str()).map(|s| s.to_string());
                    let (final_status, result, err) = if status == "completed" {
                        ("completed", output, error)
                    } else {
                        // Hermes reports some failures only in `output`; keep the message as the error.
                        let err_text = error
                            .or_else(|| output.filter(|s| !s.is_empty()))
                            .or_else(|| Some("run ended without a result".to_string()));
                        (status.as_str(), None, err_text)
                    };
                    complete_task(&state, task_id, final_status, result.as_deref(), err.as_deref())
                        .await?;
                    append_event(
                        &state.pool,
                        task_id,
                        "run.terminal",
                        "hermes",
                        json!({"status": final_status, "output": result, "error": err}),
                    )
                    .await?;
                    break;
                }
            }
            Ok(r) => {
                failures += 1;
                if failures >= 30 {
                    complete_task(
                        &state,
                        task_id,
                        "failed",
                        None,
                        Some(&format!("hermes status poll failed: HTTP {}", r.status())),
                    )
                    .await?;
                    break;
                }
            }
            Err(e) => {
                failures += 1;
                if failures >= 30 {
                    complete_task(
                        &state,
                        task_id,
                        "failed",
                        None,
                        Some(&format!("hermes unreachable: {e}")),
                    )
                    .await?;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    Ok(())
}

async fn handle_hermes_approval(
    state: &AppState,
    task_id: Uuid,
    run_id: &str,
    approval: &Value,
    handled: &mut HashSet<String>,
) {
    let request_id = approval
        .get("request_id")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let key = request_id
        .clone()
        .unwrap_or_else(|| approval.to_string());
    if !handled.insert(key.clone()) {
        return;
    }

    let text = approval.to_string();
    let tool_name = approval
        .get("tool_name")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let managed = tool_name.starts_with(&state.cfg.auto_approve_prefix)
        || text.contains(&state.cfg.auto_approve_prefix);

    let base = state.cfg.hermes_api_url.trim_end_matches('/').to_string();

    if managed {
        // Managed kernel MCP tools are gated inside the kernel itself, so Hermes' own
        // approval prompt is auto-answered; the kernel records the decision.
        let mut body = json!({"choice": "once"});
        if let Some(rid) = &request_id {
            body["request_id"] = json!(rid);
        }
        let _ = state
            .http
            .post(format!("{base}/v1/runs/{run_id}/approval"))
            .bearer_auth(&state.cfg.hermes_api_key)
            .json(&body)
            .send()
            .await;
        let _ = append_event(
            &state.pool,
            task_id,
            "approval.auto",
            "kernel",
            json!({"request_id": request_id, "reason": "managed MCP tool"}),
        )
        .await;
    } else {
        // Unmanaged tool request: surface to the human approval center.
        let _ = sqlx::query(
            "INSERT INTO pans_approval_requests (id, task_id, kind, status, external_id, payload) \
             VALUES ($1,$2,'hermes','pending',$3,$4) ON CONFLICT (external_id) WHERE external_id IS NOT NULL DO NOTHING",
        )
        .bind(Uuid::new_v4())
        .bind(task_id)
        .bind(format!("{run_id}:{key}"))
        .bind(approval)
        .execute(&state.pool)
        .await;
        let _ = append_event(
            &state.pool,
            task_id,
            "approval.requested",
            "hermes",
            approval.clone(),
        )
        .await;
    }
}

// ---------------------------------------------------------------------------
// Herdr adapter: dispatch to a live terminal agent managed by the Herdr core
// (`herdr-core --session <s> agent prompt <target> ...`), poll status, read output.
// ---------------------------------------------------------------------------

async fn start_herdr_session(
    state: &AppState,
    task_id: Uuid,
    prompt: &str,
    cfg: &Value,
    claim_token: Uuid,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    let target = cfg
        .get("agent")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if target.is_empty() {
        bail!("Herdr config requires 'agent' (Herdr target name)");
    }
    let session = cfg
        .get("session")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let bin = state.cfg.herdr_bin.clone();

    let agent = herdr::agent_get(&bin, session.as_deref(), &target).await?;
    let status = agent
        .get("agent_status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    if status == "working" {
        bail!("Herdr '{target}' is busy (status=working)");
    }
    if status == "blocked" {
        bail!("Herdr '{target}' is blocked; resolve its prompt in the Herdr UI first");
    }
    let initial_completion = agent
        .get("completion_seq")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let initial_state_seq = agent
        .get("state_change_seq")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    herdr::prompt(&bin, session.as_deref(), &target, prompt).await?;

    let run_id = format!("herdr:{target}");
    // Record the run id only while this claim still owns an in-flight task.
    let updated = sqlx::query(
        "UPDATE pans_tasks SET run_id = $2, updated_at = now() \
         WHERE id = $1 AND finished_at IS NULL AND claim_token = $3 \
           AND status IN ('running','waiting_approval','cancelling')",
    )
    .bind(task_id)
    .bind(&run_id)
    .bind(claim_token)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if updated != 1 {
        herdr_interrupt(state, session.as_deref(), &target).await;
        bail!("task {task_id} is no longer owned by this claim; herdr prompt interrupted");
    }
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({"agent": "herdr", "target": target, "session": session}),
    )
    .await?;

    let st = state.clone();
    let prompt_owned = prompt.to_string();
    Ok(tokio::spawn(async move {
        herdr_session_watch(
            st,
            task_id,
            target,
            session,
            prompt_owned,
            initial_completion,
            initial_state_seq,
        )
        .await
    }))
}


async fn herdr_interrupt(state: &AppState, session: Option<&str>, target: &str) {
    let bin = &state.cfg.herdr_bin;
    let _ = herdr::send_keys(bin, session, target, &["ctrl+c"]).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    // Some TUI harnesses (e.g. Codex) show a Cancel/Background/Exit menu on Ctrl+C.
    if let Ok(a) = herdr::agent_get(bin, session, target).await {
        let st = a.get("agent_status").and_then(|v| v.as_str()).unwrap_or("");
        if matches!(st, "blocked" | "working") {
            let _ = herdr::send_keys(bin, session, target, &["enter"]).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn herdr_session_watch(
    state: AppState,
    task_id: Uuid,
    target: String,
    session: Option<String>,
    prompt: String,
    initial_completion: i64,
    initial_state_seq: i64,
) -> anyhow::Result<()> {
    let bin = state.cfg.herdr_bin.clone();
    let started = tokio::time::Instant::now();
    let prompt_at = tokio::time::Instant::now();
    let timeout = Duration::from_secs(state.cfg.task_timeout_secs);
    let mut ticker = tokio::time::interval(Duration::from_millis(800));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut seen_working = false;
    let mut last_status = String::new();
    let mut failures: u32 = 0;
    let mut blocked_seq: Option<i64> = None;
    let task_agent: String = sqlx::query_scalar("SELECT agent_id FROM pans_tasks WHERE id = $1")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?
        .unwrap_or_else(|| "herdr".to_string());

    loop {
        if started.elapsed() > timeout {
            herdr_interrupt(&state, session.as_deref(), &target).await;
            let msg = format!("task timed out after {}s", state.cfg.task_timeout_secs);
            complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
            append_event(
                &state.pool,
                task_id,
                "run.terminal",
                "herdr",
                json!({"status": "failed", "error": msg}),
            )
            .await?;
            break;
        }
        let task_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM pans_tasks WHERE id = $1")
                .bind(task_id)
                .fetch_optional(&state.pool)
                .await?;
        if matches!(task_status.as_deref(), Some("cancelling") | Some("cancelled")) {
            herdr_interrupt(&state, session.as_deref(), &target).await;
            complete_task(
                &state,
                task_id,
                "cancelled",
                None,
                Some("cancelled by user"),
            )
            .await?;
            append_event(
                &state.pool,
                task_id,
                "run.terminal",
                "herdr",
                json!({"status": "cancelled", "error": "cancelled by user"}),
            )
            .await?;
            break;
        }

        match herdr::agent_get(&bin, session.as_deref(), &target).await {
            Ok(agent) => {
                failures = 0;
                let status = agent
                    .get("agent_status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let completion_seq =
                    agent.get("completion_seq").and_then(|v| v.as_i64()).unwrap_or(0);
                let state_seq = agent
                    .get("state_change_seq")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                // Heartbeat + blocked/working runtime status on the agent profile.
                let runtime_status = if status == "blocked" { "blocked" } else { "working" };
                scheduler::set_agent_runtime(
                    &state.pool,
                    &task_agent,
                    runtime_status,
                    Some(task_id),
                )
                .await;
                if status != last_status {
                    append_event(
                        &state.pool,
                        task_id,
                        "status",
                        "herdr",
                        json!({
                            "status": status,
                            "completion_seq": completion_seq,
                            "state_change_seq": state_seq,
                        }),
                    )
                    .await?;
                    last_status = status.clone();
                }
                if status == "working" {
                    seen_working = true;
                }
                if status == "blocked" {
                    // Mirror the blocked prompt into the kernel approval center (one per blocked state).
                    if blocked_seq != Some(state_seq) {
                        let ext = format!("herdr:{task_id}:{state_seq}");
                        let existing: Option<(Uuid, String)> = sqlx::query_as(
                            "SELECT id, status FROM pans_approval_requests WHERE external_id = $1",
                        )
                        .bind(&ext)
                        .fetch_optional(&state.pool)
                        .await?;
                        if existing.is_none() {
                            let screen = herdr::read_output(&bin, session.as_deref(), &target, 40)
                                .await
                                .unwrap_or_default();
                            let aid = Uuid::new_v4();
                            let payload = json!({
                                "agent": target,
                                "session": session,
                                "state_change_seq": state_seq,
                                "screen": screen,
                            });
                            let res = sqlx::query(
                                "INSERT INTO pans_approval_requests (id, task_id, kind, status, external_id, payload) \
                                 VALUES ($1,$2,'herdr','pending',$3,$4) \
                                 ON CONFLICT (external_id) WHERE external_id IS NOT NULL DO NOTHING",
                            )
                            .bind(aid)
                            .bind(task_id)
                            .bind(&ext)
                            .bind(&payload)
                            .execute(&state.pool)
                            .await?;
                            if res.rows_affected() > 0 {
                                append_event(
                                    &state.pool,
                                    task_id,
                                    "approval.requested",
                                    "herdr",
                                    payload.clone(),
                                )
                                .await?;
                            }
                        }
                        blocked_seq = Some(state_seq);
                    }
                    let ext = format!("herdr:{task_id}:{state_seq}");
                    let ast: Option<String> = sqlx::query_scalar(
                        "SELECT status FROM pans_approval_requests WHERE external_id = $1",
                    )
                    .bind(&ext)
                    .fetch_optional(&state.pool)
                    .await?;
                    if ast.as_deref() == Some("denied") {
                        complete_task(
                            &state,
                            task_id,
                            "cancelled",
                            None,
                            Some("Herdr blocked prompt denied by user"),
                        )
                        .await?;
                        append_event(
                            &state.pool,
                            task_id,
                            "run.terminal",
                            "herdr",
                            json!({"status": "cancelled", "error": "Herdr blocked prompt denied"}),
                        )
                        .await?;
                        break;
                    }
                }
                if matches!(status.as_str(), "idle" | "done") {
                    let changed = completion_seq > initial_completion
                        || state_seq > initial_state_seq
                        || seen_working;
                    if changed {
                        let raw = herdr::read_output(&bin, session.as_deref(), &target, 140)
                            .await
                            .unwrap_or_default();
                        let cleaned = herdr::extract_after_prompt(&raw, &prompt);
                        complete_task(&state, task_id, "completed", Some(&cleaned), None).await?;
                        append_event(
                            &state.pool,
                            task_id,
                            "run.terminal",
                            "herdr",
                            json!({"status": "completed", "output": cleaned}),
                        )
                        .await?;
                        break;
                    } else if prompt_at.elapsed() > Duration::from_secs(15) && !seen_working {
                        let msg = "Herdr prompt stalled: agent stayed idle without a new completion";
                        complete_task(&state, task_id, "failed", None, Some(msg)).await?;
                        append_event(
                            &state.pool,
                            task_id,
                            "run.terminal",
                            "herdr",
                            json!({"status": "failed", "error": msg}),
                        )
                        .await?;
                        break;
                    }
                }
            }
            Err(e) => {
                failures += 1;
                if failures >= 30 {
                    let msg = format!("Herdr core unreachable: {e:#}");
                    complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
                    append_event(
                        &state.pool,
                        task_id,
                        "run.terminal",
                        "herdr",
                        json!({"status": "failed", "error": msg}),
                    )
                    .await?;
                    break;
                }
            }
        }
        ticker.tick().await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pi coding agent adapter: `pi --mode rpc` speaking JSONL over stdio.
// Pi runs with full permissions (built-in tools, skills, context files,
// project trust via --approve) while still using the isolated agent-dir for
// provider models + kernel MCP.
// ---------------------------------------------------------------------------

fn abs_dir(p: &str) -> anyhow::Result<PathBuf> {
    let pb = PathBuf::from(p);
    let abs = if pb.is_absolute() {
        pb
    } else {
        std::env::current_dir()?.join(pb)
    };
    std::fs::create_dir_all(&abs)?;
    Ok(abs)
}

/// Write/update a PanS provider entry in the Pi agent's models.json so Pi can
/// use a LAN-discovered OpenAI-compatible endpoint for this task.
fn prepare_pi_provider(
    agent_dir: &str,
    endpoint_id: Uuid,
    base_url: &str,
    api_key: &str,
    model: &str,
    context_length: Option<i64>,
) -> anyhow::Result<String> {
    let dir = abs_dir(agent_dir)?;
    let path = dir.join("models.json");
    let mut root: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({ "$schema": "https://pi.dev/schemas/models.schema.json", "providers": {} }));
    if !root.is_object() {
        root = json!({ "providers": {} });
    }
    let short = endpoint_id.simple().to_string();
    let provider_id = format!("pans-{}", &short[..8]);
    let mut base = base_url.trim_end_matches('/').to_string();
    if !base.ends_with("/v1") {
        base.push_str("/v1");
    }
    let api_key_val = if api_key.trim().is_empty() {
        "none".to_string()
    } else {
        api_key.trim().to_string()
    };
    let ctx = context_length.unwrap_or(131072).clamp(8192, 2_000_000);
    let provider = json!({
        "api": "openai-completions",
        "apiKey": api_key_val,
        "baseUrl": base,
        "models": [{
            "id": model,
            "name": format!("{model} · {provider_id}"),
            "reasoning": true,
            "input": ["text"],
            "contextWindow": ctx,
            "maxTokens": 32768,
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}
        }]
    });
    let obj = root.as_object_mut().unwrap();
    let providers = obj
        .entry("providers")
        .or_insert_with(|| json!({}));
    if !providers.is_object() {
        *providers = json!({});
    }
    providers.as_object_mut().unwrap().insert(provider_id.clone(), provider);
    let tmp = dir.join("models.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "\n")?;
    std::fs::rename(&tmp, &path)?;
    Ok(provider_id)
}

async fn start_pi(
    state: &AppState,
    task_id: Uuid,
    prompt: &str,
    session_id: Option<&str>,
    model_override: Option<(String, String)>,
    claim_token: Uuid,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    let workspace = abs_dir(&state.cfg.workspace_dir)?;
    let agent_dir = abs_dir(&state.cfg.pi_agent_dir)?;
    let session_dir = abs_dir(&state.cfg.pi_session_dir)?;

    let (provider, model) = model_override.unwrap_or_else(|| {
        (state.cfg.pi_provider.clone(), state.cfg.pi_model.clone())
    });
    let mut cmd = Command::new(&state.cfg.pi_bin);
    cmd.arg("--mode")
        .arg("rpc")
        .arg("--agent-dir")
        .arg(&agent_dir)
        .arg("--provider")
        .arg(&provider)
        .arg("--model")
        .arg(&model)
        // Full permissions: keep extensions/MCP, trust project-local files.
        .arg("--approve")
        .current_dir(&workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match session_id {
        Some(sid) if !sid.is_empty() => {
            cmd.arg("--session-id").arg(sid);
            cmd.arg("--session-dir").arg(&session_dir);
        }
        _ => {
            cmd.arg("--no-session");
        }
    }

    let group = processkit::ProcessGroup::new()
        .map_err(|e| anyhow!("create process group for pi: {e}"))?;
    let mut child = group
        .spawn(cmd)
        .map_err(|e| anyhow!("failed to spawn pi ({}): {e}", state.cfg.pi_bin))?;
    let pid = child.id().unwrap_or(0);
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("pi stdin unavailable"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("pi stdout unavailable"))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("pi stderr unavailable"))?;

    // Record the run id only while this claim still owns an in-flight task.
    let updated = sqlx::query(
        "UPDATE pans_tasks SET run_id = $2, updated_at = now() \
         WHERE id = $1 AND finished_at IS NULL AND claim_token = $3 \
           AND status IN ('running','waiting_approval','cancelling')",
    )
    .bind(task_id)
    .bind(format!("pi:{pid}"))
    .bind(claim_token)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if updated != 1 {
        // The claim is gone (cancelled / superseded / recovered): kill the
        // child we just spawned (kill_on_drop covers the process group).
        let _ = child.kill().await;
        bail!("task {task_id} is no longer owned by this claim; pi child killed");
    }
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({"agent": "pi", "pid": pid, "provider": provider, "model": model}),
    )
    .await?;

    let st = state.clone();
    let prompt_owned = prompt.to_string();
    use tracing::Instrument as _;
    Ok(tokio::spawn(async move {
        let _proc_group = group; // keep process-tree containment alive; drop kills all descendants
        pi_watch(st, task_id, prompt_owned, stdin, stdout, stderr, child, pid).await
    }.instrument(tracing::info_span!("agent.pi.run", task_id = %task_id))))
}

fn extract_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                if b.get("type").and_then(|t| t.as_str()) == Some("text") {
                    b.get("text").and_then(|t| t.as_str()).map(|s| s.to_string())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn pi_watch(
    state: AppState,
    task_id: Uuid,
    prompt: String,
    mut stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
    mut child: Child,
    pid: u32,
) -> anyhow::Result<()> {
    // Collect stderr tail for diagnostics (never parsed as protocol data).
    let stderr_buf = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let sb = stderr_buf.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut g = sb.lock().await;
            if g.len() >= 30 {
                g.remove(0);
            }
            g.push(line);
        }
    });

    let prompt_cmd = json!({"id": "prompt-1", "type": "prompt", "message": prompt});
    stdin.write_all(format!("{}\n", prompt_cmd).as_bytes()).await?;
    stdin.flush().await?;

    let mut lines = BufReader::new(stdout).lines();
    let mut text_acc = String::new();
    let mut final_text = String::new();
    let mut cancel_sent = false;
    let mut cancel_deadline: Option<tokio::time::Instant> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(state.cfg.task_timeout_secs);
    let mut terminal: Option<(&'static str, Option<String>, Option<String>)> = None;
    // A persistent interval (not a fresh sleep per loop) so cancellation is checked
    // even while stdout keeps streaming without gaps.
    let mut ticker = tokio::time::interval(Duration::from_millis(400));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            line_res = lines.next_line() => {
                match line_res {
                    Ok(Some(line)) => {
                        let rec: Value = match serde_json::from_str(&line) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        match rec.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                            "response" => {
                                let success = rec.get("success").and_then(|v| v.as_bool()).unwrap_or(true);
                                let command = rec.get("command").and_then(|v| v.as_str()).unwrap_or("");
                                if !success && command == "prompt" {
                                    let err = rec
                                        .get("error")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("pi rejected the prompt")
                                        .to_string();
                                    terminal = Some(("failed", None, Some(err)));
                                    break;
                                }
                            }
                            "message_update" => {
                                if let Some(ev) = rec.get("assistantMessageEvent") {
                                    if ev.get("type").and_then(|v| v.as_str()) == Some("text_delta") {
                                        if let Some(d) = ev.get("delta").and_then(|v| v.as_str()) {
                                            text_acc.push_str(d);
                                        }
                                    }
                                }
                            }
                            "message_end" => {
                                let msg = rec.get("message").cloned().unwrap_or_else(|| json!({}));
                                if msg.get("role").and_then(|v| v.as_str()) == Some("assistant") {
                                    let t = extract_text(&msg);
                                    if !t.is_empty() {
                                        final_text = t.clone();
                                        append_event(
                                            &state.pool,
                                            task_id,
                                            "message",
                                            "pi",
                                            json!({"role": "assistant", "text": t}),
                                        )
                                        .await?;
                                    }
                                }
                            }
                            "tool_execution_start" => {
                                let _ = append_event(
                                    &state.pool,
                                    task_id,
                                    "tool.start",
                                    "pi",
                                    json!({"tool": rec.get("toolName"), "args": rec.get("args")}),
                                )
                                .await;
                            }
                            "tool_execution_end" => {
                                let res = rec.get("result").cloned().unwrap_or(Value::Null);
                                let res_s = serde_json::to_string(&res).unwrap_or_default();
                                let truncated: String = if res_s.chars().count() > 4000 {
                                    format!("{}…", res_s.chars().take(4000).collect::<String>())
                                } else {
                                    res_s
                                };
                                let _ = append_event(
                                    &state.pool,
                                    task_id,
                                    "tool.call",
                                    "pi",
                                    json!({
                                        "tool": rec.get("toolName"),
                                        "is_error": rec.get("isError"),
                                        "result": truncated
                                    }),
                                )
                                .await;
                            }
                            "agent_settled" => {
                                let aborted = rec.get("aborted").and_then(|v| v.as_bool()).unwrap_or(false);
                                if aborted || cancel_sent {
                                    terminal = Some(("cancelled", None, Some("cancelled by user".to_string())));
                                } else {
                                    let text = if final_text.is_empty() { text_acc.clone() } else { final_text.clone() };
                                    terminal = Some(("completed", Some(text), None));
                                }
                                break;
                            }
                            _ => {}
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!("pi stdout read error: {e}");
                        break;
                    }
                }
            }
            _ = ticker.tick() => {
                let now = tokio::time::Instant::now();
                if !cancel_sent {
                    let st: Option<String> = sqlx::query_scalar("SELECT status FROM pans_tasks WHERE id = $1")
                        .bind(task_id)
                        .fetch_optional(&state.pool)
                        .await?;
                    if matches!(st.as_deref(), Some("cancelling") | Some("cancelled")) {
                        let _ = stdin.write_all(b"{\"id\":\"abort-1\",\"type\":\"abort\"}\n").await;
                        let _ = stdin.flush().await;
                        cancel_sent = true;
                        cancel_deadline = Some(now + Duration::from_secs(5));
                    }
                } else if let Some(cd) = cancel_deadline {
                    if now > cd {
                        terminal = Some(("cancelled", None, Some("cancelled by user".to_string())));
                        break;
                    }
                }
                if now > deadline {
                    terminal = Some((
                        "failed",
                        None,
                        Some(format!("task timed out after {}s", state.cfg.task_timeout_secs)),
                    ));
                    break;
                }
            }
        }
    }

    // Orderly shutdown: close stdin, then wait briefly before killing.
    drop(stdin);
    match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    let (status, result, error) = match terminal {
        Some((status, result, error)) => (status, result, error),
        None => {
            let tail = {
                let g = stderr_buf.lock().await;
                g.join("\n")
            };
            let status = if cancel_sent { "cancelled" } else { "failed" };
            let truncated: String = tail.chars().rev().take(800).collect::<Vec<_>>().into_iter().rev().collect();
            let msg = if truncated.trim().is_empty() {
                format!("pi (pid {pid}) exited before agent_settled")
            } else {
                format!("pi (pid {pid}) exited before agent_settled: {truncated}")
            };
            (status, None, Some(msg))
        }
    };

    complete_task(&state, task_id, status, result.as_deref(), error.as_deref()).await?;
    append_event(
        &state.pool,
        task_id,
        "run.terminal",
        "pi",
        json!({"status": status, "output": result, "error": error}),
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// CLI adapter: run a locally installed CLI agent (claude, codex, cline, ...)
// non-interactively: `cmd <args from template> <prompt>`, capture stdout as the
// reply. One-shot, no session continuity.
// ---------------------------------------------------------------------------

/// Resolve a command name or path to an executable file path.
/// Accepts a path containing '/', or searches PATH plus common fallback dirs.
pub fn resolve_command(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if command.contains('/') {
        candidates.push(PathBuf::from(command));
    } else {
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                candidates.push(dir.join(command));
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let home = PathBuf::from(home);
            candidates.push(home.join(".local/bin").join(command));
            candidates.push(home.join(".npm-global/bin").join(command));
        }
        candidates.push(PathBuf::from("/opt/homebrew/bin").join(command));
        candidates.push(PathBuf::from("/usr/local/bin").join(command));
    }
    candidates
        .into_iter()
        .find(|p| p.is_file() && is_executable(p))
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(unix)]
fn is_executable(p: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &std::path::Path) -> bool {
    p.is_file()
}

/// Expand an args template into CLI argv. `{prompt}` inside a token is replaced
/// (that token becomes a single argv entry); without a placeholder the prompt is
/// appended as the final argument.
fn parse_args_template(template: &str, prompt: &str) -> Vec<String> {
    let tokens: Vec<String> = template.split_whitespace().map(str::to_string).collect();
    if tokens.is_empty() {
        return vec![prompt.to_string()];
    }
    if tokens.iter().any(|t| t.contains("{prompt}")) {
        tokens
            .iter()
            .map(|t| t.replace("{prompt}", prompt))
            .collect()
    } else {
        let mut out = tokens;
        out.push(prompt.to_string());
        out
    }
}

/// Parse `KEY=VAL` pairs separated by newlines and/or commas. Blank lines and
/// `#` comments are ignored; entries without `=` or with an empty key are skipped.
fn parse_env(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.split(['\n', ',']) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if k.is_empty() {
                continue;
            }
            out.push((k.to_string(), v.trim().to_string()));
        }
    }
    out
}

/// Strip ANSI CSI/OSC escape sequences so colored CLI output stays clean.
pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match it.next() {
            // CSI: ESC [ params intermediates final(0x40..=0x7E)
            Some('[') => loop {
                match it.next() {
                    Some(f) if ('\x40'..='\x7E').contains(&f) => break,
                    Some(_) => {}
                    None => break,
                }
            },
            // OSC / DCS / SOS / PM / APC: payload runs until ST — BEL, ESC \,
            // or a lone 0x9C. Everything else (':' ';' letters, e.g. a URL)
            // is string data and must be ignored.
            Some(']') | Some('P') | Some('X') | Some('^') | Some('_') => loop {
                match it.next() {
                    Some('\x07') => break,
                    Some('\u{9C}') => break,
                    Some('\x1b') if it.peek() == Some(&'\\') => {
                        it.next();
                        break;
                    }
                    Some(_) => {}
                    None => break,
                }
            },
            // Other ESC sequences: ESC <intermediates 0x20-0x2F>* <final
            // 0x30-0x7E> (e.g. ESC ( B charset designator). The first byte
            // after ESC decides: if it is an intermediate, keep consuming
            // intermediates then exactly one final; if it is a final (or
            // junk), the sequence is done. The old parse ("next char plus an
            // optional third if 0x20-0x2F") ate the first text char after
            // the sequence - e.g. ESC ( B "hi" lost its quote, ESC Mabc lost
            // the "a".
            Some(c) => {
                if ('\x20'..='\x2F').contains(&c) {
                    while it
                        .peek()
                        .map(|x| ('\x20'..='\x2F').contains(x))
                        .unwrap_or(false)
                    {
                        it.next();
                    }
                    if it
                        .peek()
                        .map(|x| ('\x30'..='\x7E').contains(x))
                        .unwrap_or(false)
                    {
                        it.next();
                    }
                }
            }
            None => break,
        }
    }
    out
}

async fn start_cli(
    state: &AppState,
    task_id: Uuid,
    prompt: &str,
    config: &Value,
    claim_token: Uuid,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    let command = config
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if command.is_empty() {
        bail!("cli config requires 'command'");
    }
    let Some(path) = resolve_command(&command) else {
        bail!("command not found: {command} (check PATH or install it first)");
    };
    let args_template = config
        .get("args_template")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("{prompt}")
        .to_string();
    let envs = parse_env(
        config
            .get("env")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let cwd = config
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from(&state.cfg.workspace_dir));

    let args = parse_args_template(&args_template, prompt);
    let mut cmd = Command::new(&path);
    cmd.args(&args)
        .envs(envs)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let group = processkit::ProcessGroup::new()
        .map_err(|e| anyhow!("create process group for cli: {e}"))?;
    let mut child = group
        .spawn(cmd)
        .map_err(|e| anyhow!("failed to spawn cli ({path}): {e}"))?;
    let pid = child.id().unwrap_or(0);
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("cli stdout unavailable"))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("cli stderr unavailable"))?;

    // Record the run id only while this claim still owns an in-flight task.
    let updated = sqlx::query(
        "UPDATE pans_tasks SET run_id = $2, updated_at = now() \
         WHERE id = $1 AND finished_at IS NULL AND claim_token = $3 \
           AND status IN ('running','waiting_approval','cancelling')",
    )
    .bind(task_id)
    .bind(format!("cli:{pid}"))
    .bind(claim_token)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if updated != 1 {
        // The claim is gone (cancelled / superseded / recovered): kill the
        // child we just spawned (kill_on_drop covers the process group).
        let _ = child.kill().await;
        bail!("task {task_id} is no longer owned by this claim; cli child killed");
    }
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({"agent": "cli", "command": command, "path": path, "pid": pid}),
    )
    .await?;

    let st = state.clone();
    let prompt_owned = prompt.to_string();
    use tracing::Instrument as _;
    Ok(tokio::spawn(async move {
        let _proc_group = group; // keep process-tree containment alive; drop kills all descendants
        cli_watch(st, task_id, prompt_owned, stdout, stderr, child, pid).await
    }
    .instrument(tracing::info_span!("agent.cli.run", task_id = %task_id))))
}

async fn cli_watch(
    state: AppState,
    task_id: Uuid,
    _prompt: String,
    stdout: ChildStdout,
    stderr: ChildStderr,
    mut child: Child,
    pid: u32,
) -> anyhow::Result<()> {
    // Concurrent capped readers so a chatty CLI can't block the child via full pipes.
    const CAP: u64 = 4 * 1024 * 1024;
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stdout.take(CAP).read_to_end(&mut buf).await;
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stderr.take(CAP).read_to_end(&mut buf).await;
        buf
    });

    let started = tokio::time::Instant::now();
    let timeout = Duration::from_secs(state.cfg.task_timeout_secs);
    let exit_status;
    loop {
        let task_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM pans_tasks WHERE id = $1")
                .bind(task_id)
                .fetch_optional(&state.pool)
                .await?;
        if matches!(task_status.as_deref(), Some("cancelling") | Some("cancelled")) {
            let _ = child.kill().await;
            complete_task(&state, task_id, "cancelled", None, Some("cancelled by user")).await?;
            append_event(
                &state.pool,
                task_id,
                "run.cancelled",
                "agent",
                json!({"status": "cancelled"}),
            )
            .await?;
            return Ok(());
        }
        if started.elapsed() > timeout {
            let _ = child.kill().await;
            let msg = format!("task timed out after {}s", state.cfg.task_timeout_secs);
            complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
            append_event(
                &state.pool,
                task_id,
                "run.failed",
                "agent",
                json!({"status": "failed", "exit_code": Value::Null, "error": msg}),
            )
            .await?;
            return Ok(());
        }
        if let Ok(Some(st)) = child.try_wait() {
            exit_status = Some(st);
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let stdout_bytes = out_task.await.unwrap_or_default();
    let stderr_bytes = err_task.await.unwrap_or_default();
    let exit_code = exit_status.and_then(|s| s.code());
    let stdout_text = strip_ansi(&String::from_utf8_lossy(&stdout_bytes)).trim().to_string();
    let stderr_tail: String = {
        let t = strip_ansi(&String::from_utf8_lossy(&stderr_bytes));
        let t = t.trim();
        let chars: Vec<char> = t.chars().collect();
        if chars.len() > 2000 {
            chars[chars.len() - 2000..].iter().collect()
        } else {
            t.to_string()
        }
    };

    if exit_status.map(|s| s.success()).unwrap_or(false) {
        let reply = if stdout_text.is_empty() {
            "(空输出)".to_string()
        } else {
            stdout_text.clone()
        };
        append_event(
            &state.pool,
            task_id,
            "text_delta",
            "agent",
            json!({"text": reply}),
        )
        .await?;
        complete_task(&state, task_id, "completed", Some(&reply), None).await?;
        append_event(
            &state.pool,
            task_id,
            "run.completed",
            "agent",
            json!({"status": "completed", "exit_code": exit_code}),
        )
        .await?;
    } else {
        let detail = if !stderr_tail.is_empty() {
            stderr_tail.clone()
        } else {
            let chars: Vec<char> = stdout_text.chars().collect();
            if chars.len() > 500 {
                chars[..500].iter().collect()
            } else {
                stdout_text.clone()
            }
        };
        let error = match exit_status {
            Some(s) => format!("cli exited with {s}{}", if detail.is_empty() { String::new() } else { format!(": {detail}") }),
            None => format!("cli (pid {pid}) exited without status{}", if detail.is_empty() { String::new() } else { format!(": {detail}") }),
        };
        complete_task(&state, task_id, "failed", None, Some(&error)).await?;
        append_event(
            &state.pool,
            task_id,
            "run.failed",
            "agent",
            json!({"status": "failed", "exit_code": exit_code}),
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_template_placeholder_inside_token() {
        let args = parse_args_template("-p {prompt} --json", "hi");
        assert_eq!(args, vec!["-p", "hi", "--json"]);
    }

    #[test]
    fn args_template_missing_placeholder_appends_prompt() {
        let args = parse_args_template("run --non-interactive", "do the thing");
        assert_eq!(args, vec!["run", "--non-interactive", "do the thing"]);
    }

    #[test]
    fn args_template_prompt_with_spaces_stays_single_arg() {
        let args = parse_args_template("-p {prompt}", "hello world && rm -rf /");
        assert_eq!(args, vec!["-p", "hello world && rm -rf /"]);
    }

    #[test]
    fn args_template_empty_is_just_prompt() {
        assert_eq!(parse_args_template("", "p"), vec!["p"]);
        assert_eq!(parse_args_template("   ", "p"), vec!["p"]);
    }

    #[test]
    fn strip_ansi_removes_csi_and_osc() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(strip_ansi("\x1b[1;32mgreen\x1b[m plain"), "green plain");
        // OSC payload (including ';' and URLs) is consumed until ST (BEL or ESC \).
        assert_eq!(strip_ansi("\x1b]0;title\x07body"), "body");
        assert_eq!(strip_ansi("\x1b]8;;http://x\x07link\x1b]8;;\x07done"), "linkdone");
        assert_eq!(strip_ansi("\x1b]0;title\x1b\\body"), "body");
        // A lone ESC (not ST) ends the OSC scan; the rest is treated as escape-free text.
        assert_eq!(strip_ansi("\x1b]0;t\x1bxbody"), "");
        // Two-char escapes (ESC ( B) consume one more char.
        assert_eq!(strip_ansi("\x1b(Bplain"), "plain");
        // Generic-ESC parser must not eat text after the sequence:
        assert_eq!(strip_ansi("\x1b(B\"hi\""), "\"hi\"");   // quote right after final byte
        assert_eq!(strip_ansi("\x1b(B \"hi\""), " \"hi\"");  // space after final byte
        assert_eq!(strip_ansi("\x1bMabc"), "abc");            // single-byte final
        assert_eq!(strip_ansi("no escapes"), "no escapes");
    }

    #[test]
    fn parse_env_splits_pairs() {
        let envs = parse_env("A=1\nB=two\n\n# comment\nC = three , D=4\n=nokey\n");
        assert_eq!(
            envs,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two".to_string()),
                ("C".to_string(), "three".to_string()),
                ("D".to_string(), "4".to_string()),
            ]
        );
    }
}
