use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use uuid::Uuid;

use crate::events::{append_event, complete_task, set_task_status};
use crate::state::AppState;

/// Start a task on the requested agent. Returns the adapter run id when one exists.
pub async fn start_task(
    state: &AppState,
    task_id: Uuid,
    agent_id: &str,
    prompt: &str,
    session_id: Option<&str>,
) -> anyhow::Result<Option<String>> {
    match agent_id {
        "echo" => {
            let st = state.clone();
            let p = prompt.to_string();
            tokio::spawn(async move {
                if let Err(e) = run_echo(st, task_id, p).await {
                    tracing::error!("echo agent failed: {e:#}");
                }
            });
            Ok(None)
        }
        "hermes" => {
            let run_id = start_hermes(state, task_id, prompt, session_id).await?;
            Ok(Some(run_id))
        }
        "pi" => {
            start_pi(state, task_id, prompt, session_id).await?;
            Ok(None)
        }
        other => bail!("unknown agent: {other}"),
    }
}

async fn run_echo(state: AppState, task_id: Uuid, prompt: String) -> anyhow::Result<()> {
    set_task_status(&state.pool, task_id, "running").await?;
    append_event(
        &state.pool,
        task_id,
        "status",
        "kernel",
        json!({"status": "running", "agent": "echo"}),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let reply = format!("echo: {prompt}");
    append_event(
        &state.pool,
        task_id,
        "text_delta",
        "agent",
        json!({"text": reply}),
    )
    .await?;
    complete_task(&state.pool, task_id, "completed", Some(&reply), None).await?;
    append_event(
        &state.pool,
        task_id,
        "run.completed",
        "agent",
        json!({"status": "completed", "output": reply}),
    )
    .await?;
    Ok(())
}

async fn start_hermes(
    state: &AppState,
    task_id: Uuid,
    prompt: &str,
    session_id: Option<&str>,
) -> anyhow::Result<String> {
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

    sqlx::query("UPDATE pans_tasks SET run_id = $2, status = 'running', updated_at = now() WHERE id = $1")
        .bind(task_id)
        .bind(&run_id)
        .execute(&state.pool)
        .await?;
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
    tokio::spawn(async move {
        if let Err(e) = hermes_watch(st, task_id, rid).await {
            tracing::error!("hermes watcher failed for task {task_id}: {e:#}");
        }
    });
    Ok(run_id)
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
            complete_task(&state.pool, task_id, "failed", None, Some(&msg)).await?;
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
                    complete_task(&state.pool, task_id, final_status, result.as_deref(), err.as_deref())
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
                        &state.pool,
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
                        &state.pool,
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
// Pi coding agent adapter: `pi --mode rpc` speaking JSONL over stdio.
// Pi is restricted to kernel MCP tools (--no-builtin-tools) and runs with an
// isolated --agent-dir whose mcp.json contains only the kernel server.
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

async fn start_pi(
    state: &AppState,
    task_id: Uuid,
    prompt: &str,
    session_id: Option<&str>,
) -> anyhow::Result<()> {
    let workspace = abs_dir(&state.cfg.workspace_dir)?;
    let agent_dir = abs_dir(&state.cfg.pi_agent_dir)?;
    let session_dir = abs_dir(&state.cfg.pi_session_dir)?;

    let mut cmd = Command::new(&state.cfg.pi_bin);
    cmd.arg("--mode")
        .arg("rpc")
        .arg("--agent-dir")
        .arg(&agent_dir)
        .arg("--provider")
        .arg(&state.cfg.pi_provider)
        .arg("--model")
        .arg(&state.cfg.pi_model)
        // NOTE: do NOT pass --no-extensions: it also removes MCP tools.
        .args(["--no-builtin-tools", "--no-skills", "--no-context-files", "--offline"])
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

    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow!("failed to spawn pi ({}): {e}", state.cfg.pi_bin))?;
    let pid = child.id().unwrap_or(0);
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("pi stdin unavailable"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("pi stdout unavailable"))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("pi stderr unavailable"))?;

    sqlx::query("UPDATE pans_tasks SET status = 'running', run_id = $2, updated_at = now() WHERE id = $1")
        .bind(task_id)
        .bind(format!("pi:{pid}"))
        .execute(&state.pool)
        .await?;
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({"agent": "pi", "pid": pid}),
    )
    .await?;

    let st = state.clone();
    let prompt_owned = prompt.to_string();
    tokio::spawn(async move {
        if let Err(e) = pi_watch(st, task_id, prompt_owned, stdin, stdout, stderr, child, pid).await {
            tracing::error!("pi adapter failed for task {task_id}: {e:#}");
        }
    });
    Ok(())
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

    complete_task(&state.pool, task_id, status, result.as_deref(), error.as_deref()).await?;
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
