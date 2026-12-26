// ---------------------------------------------------------------------------
// Root agent: the Rust-native top-privilege executor. Thin host wrapper over
// the shared `pans-agent-runtime` crate (request parser, 13 ops, OpenAI
// tool loop): this module only supplies OS-specific event recording, run_id /
// cancellation / timeout handling, and task completion semantics. Tasks run
// directly in the kernel process with the kernel's OS user permissions — no
// approval, no path whitelist, no sandbox.
// ---------------------------------------------------------------------------

use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;

use pans_agent_runtime::events::{RunAbort, RunObserver, RuntimeEvent};
use pans_agent_runtime::llm::{self, LlmConfig};
use pans_agent_runtime::ops::{self, ExecRequest, RootRequest};

use crate::events::{append_event, complete_task, set_task_status};
use crate::state::AppState;

/// OpenAI-compatible model endpoint used for the root agent's LLM mode.
#[derive(Clone, Debug)]
pub struct RootModel {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

/// Start a root task. With a model, the LLM tool-calling loop runs on a spawned
/// tokio task; without one, the parse happens synchronously so malformed
/// requests fail fast and execution continues on a spawned tokio task.
pub async fn start_root(
    state: &AppState,
    task_id: Uuid,
    prompt: String,
    config: &Value,
    model: Option<RootModel>,
) -> anyhow::Result<()> {
    set_task_status(&state.pool, task_id, "running").await?;
    let st = state.clone();
    let config = config.clone();
    use tracing::Instrument as _;
    if let Some(model) = model {
        tokio::spawn(
            async move {
                if let Err(e) = run_root_llm(st.clone(), task_id, prompt, model, config).await
                {
                    tracing::error!("root agent failed for task {task_id}: {e:#}");
                    let msg = format!("{e:#}");
                    let _ = complete_task(&st, task_id, "failed", None, Some(&msg)).await;
                    let _ = append_event(
                        &st.pool,
                        task_id,
                        "run.failed",
                        "agent",
                        json!({"status": "failed", "error": msg}),
                    )
                    .await;
                }
            }
            .instrument(tracing::info_span!("agent.root.llm", task_id = %task_id)),
        );
        return Ok(());
    }
    let request = ops::parse_request(&prompt, &default_cwd(&config))?;
    tokio::spawn(
        async move {
            if let Err(e) = run_deterministic(st.clone(), task_id, request).await {
                tracing::error!("root agent failed for task {task_id}: {e:#}");
                let msg = format!("{e:#}");
                let _ = complete_task(&st, task_id, "failed", None, Some(&msg)).await;
                let _ = append_event(
                    &st.pool,
                    task_id,
                    "run.failed",
                    "agent",
                    json!({"status": "failed", "error": msg}),
                )
                .await;
            }
        }
        .instrument(tracing::info_span!("agent.root.run", task_id = %task_id)),
    );
    Ok(())
}

/// Default working directory for a task: config.cwd (tilde-expanded) when
/// non-empty, otherwise the process current dir.
fn default_cwd(config: &Value) -> std::path::PathBuf {
    let from_config = config
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ops::expand_tilde);
    from_config.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")))
}

enum RootOutcome {
    Done(Value, Option<i64>),
    Cancelled,
    Timeout(String),
}

async fn run_deterministic(
    state: AppState,
    task_id: Uuid,
    request: RootRequest,
) -> anyhow::Result<()> {
    let outcome = match request {
        RootRequest::Exec(req) => run_exec(&state, task_id, req).await?,
        RootRequest::Op(op, req) => {
            append_event(
                &state.pool,
                task_id,
                "run.started",
                "kernel",
                json!({"agent": "root", "op": op}),
            )
            .await?;
            let value = ops::execute_op(&op, &req).await?;
            RootOutcome::Done(value, None)
        }
    };
    match outcome {
        RootOutcome::Cancelled => {
            complete_task(&state, task_id, "cancelled", None, Some("cancelled by user")).await?;
            append_event(
                &state.pool,
                task_id,
                "run.cancelled",
                "agent",
                json!({"status": "cancelled"}),
            )
            .await?;
        }
        RootOutcome::Timeout(msg) => {
            let _ = append_event(&state.pool, task_id, "text_delta", "agent", json!({"text": msg})).await;
            complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
            append_event(
                &state.pool,
                task_id,
                "run.failed",
                "agent",
                json!({"status": "failed", "error": msg}),
            )
            .await?;
        }
        RootOutcome::Done(value, exit_code) => {
            let text = serde_json::to_string_pretty(&value)?;
            let _ = append_event(&state.pool, task_id, "text_delta", "agent", json!({"text": text})).await;
            match exit_code {
                Some(code) if code != 0 => {
                    let err = format!("root command exited with code {code}");
                    complete_task(&state, task_id, "failed", Some(&text), Some(&err)).await?;
                    append_event(
                        &state.pool,
                        task_id,
                        "run.failed",
                        "agent",
                        json!({"status": "failed", "exit_code": code, "output": text}),
                    )
                    .await?;
                }
                _ => {
                    complete_task(&state, task_id, "completed", Some(&text), None).await?;
                    append_event(
                        &state.pool,
                        task_id,
                        "run.completed",
                        "agent",
                        json!({"status": "completed", "output": text}),
                    )
                    .await?;
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exec: process-group spawn with DB cancellation/timeout watching. Stays
// OS-specific because it integrates run_id persistence, events and the
// processkit process group with the kernel DB.
// ---------------------------------------------------------------------------

async fn run_exec(
    state: &AppState,
    task_id: Uuid,
    req: ExecRequest,
) -> anyhow::Result<RootOutcome> {
    if !req.cwd.is_dir() {
        bail!("cwd not a directory: {}", req.cwd.display());
    }
    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.arg("-lc")
        .arg(&req.command)
        .current_dir(&req.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    let group = processkit::ProcessGroup::new()
        .map_err(|e| anyhow!("create process group for root exec: {e}"))?;
    let mut child = group
        .spawn(cmd)
        .map_err(|e| anyhow!("failed to spawn root exec ({}): {e}", req.command))?;
    let pid = child.id().unwrap_or(0);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("root exec stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("root exec stderr unavailable"))?;

    sqlx::query("UPDATE pans_tasks SET status = 'running', run_id = $2, updated_at = now() WHERE id = $1")
        .bind(task_id)
        .bind(format!("root:{pid}"))
        .execute(&state.pool)
        .await?;
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({
            "agent": "root",
            "op": "exec",
            "command": req.command,
            "pid": pid,
            "cwd": req.cwd.to_string_lossy(),
        }),
    )
    .await?;

    let _proc_group = group; // keep the process group alive; drop kills all descendants
    let mut timeout_secs = req.timeout_secs.max(1);
    if state.cfg.task_timeout_secs > 0 {
        timeout_secs = timeout_secs.min(state.cfg.task_timeout_secs);
    }
    wait_and_collect(state, task_id, &mut child, stdout, stderr, timeout_secs).await
}

async fn wait_and_collect(
    state: &AppState,
    task_id: Uuid,
    child: &mut tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    timeout_secs: u64,
) -> anyhow::Result<RootOutcome> {
    // Concurrent capped readers so a chatty command can't block via full pipes.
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
    let timeout = Duration::from_secs(timeout_secs);
    let exit_code = loop {
        let task_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM pans_tasks WHERE id = $1")
                .bind(task_id)
                .fetch_optional(&state.pool)
                .await?;
        if matches!(task_status.as_deref(), Some("cancelling") | Some("cancelled")) {
            let _ = child.kill().await;
            let _ = out_task.await;
            let _ = err_task.await;
            return Ok(RootOutcome::Cancelled);
        }
        if started.elapsed() > timeout {
            let _ = child.kill().await;
            let _ = out_task.await;
            let _ = err_task.await;
            return Ok(RootOutcome::Timeout(format!(
                "command timed out after {timeout_secs}s"
            )));
        }
        if let Some(status) = child.try_wait()? {
            break status.code().map(i64::from);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    let stdout_bytes = out_task.await.unwrap_or_default();
    let stderr_bytes = err_task.await.unwrap_or_default();
    const TEXT_CAP: usize = 200_000;
    let stdout_full = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr_full = String::from_utf8_lossy(&stderr_bytes).into_owned();
    let (stdout, stdout_truncated) = ops::truncate_chars(&stdout_full, TEXT_CAP);
    let (stderr, stderr_truncated) = ops::truncate_chars(&stderr_full, TEXT_CAP);
    Ok(RootOutcome::Done(
        json!({
            "exit_code": exit_code,
            "stdout": stdout,
            "stdout_truncated": stdout_truncated,
            "stderr": stderr,
            "stderr_truncated": stderr_truncated,
        }),
        exit_code,
    ))
}

// ---------------------------------------------------------------------------
// LLM mode: the runtime's OpenAI-compatible tool loop, with an OS observer
// that records tool events to the DB and watches cancellation/timeout.
// ---------------------------------------------------------------------------

struct RootObserver<'a> {
    state: &'a AppState,
    task_id: Uuid,
    deadline: tokio::time::Instant,
}

#[async_trait::async_trait]
impl RunObserver for RootObserver<'_> {
    async fn on_event(&self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::AssistantMessage { text } => {
                if !text.is_empty() {
                    let _ = append_event(
                        &self.state.pool,
                        self.task_id,
                        "message",
                        "agent",
                        json!({"role": "assistant", "text": text}),
                    )
                    .await;
                }
            }
            RuntimeEvent::ToolStart { tool, args } => {
                let _ = append_event(
                    &self.state.pool,
                    self.task_id,
                    "tool.start",
                    "agent",
                    json!({"tool": tool, "args": args}),
                )
                .await;
            }
            RuntimeEvent::ToolCall { tool, args, result } => {
                let compact = serde_json::to_string(result).unwrap_or_default();
                let preview = match ops::truncate_chars(&compact, 4000) {
                    (p, true) => format!("{p}…"),
                    (p, false) => p,
                };
                let _ = append_event(
                    &self.state.pool,
                    self.task_id,
                    "tool.call",
                    "agent",
                    json!({"tool": tool, "args": args, "result": preview}),
                )
                .await;
            }
        }
    }

    async fn check_abort(&self) -> Option<RunAbort> {
        if tokio::time::Instant::now() > self.deadline {
            return Some(RunAbort::Timeout(format!(
                "task timed out after {}s",
                self.state.cfg.task_timeout_secs
            )));
        }
        let st: Option<String> = sqlx::query_scalar("SELECT status FROM pans_tasks WHERE id = $1")
            .bind(self.task_id)
            .fetch_optional(&self.state.pool)
            .await
            .ok()
            .flatten();
        if matches!(st.as_deref(), Some("cancelling") | Some("cancelled")) {
            Some(RunAbort::Cancelled)
        } else {
            None
        }
    }
}

/// Run the LLM tool-calling loop against the assigned model endpoint via the
/// shared runtime.
async fn run_root_llm(
    state: AppState,
    task_id: Uuid,
    prompt: String,
    model: RootModel,
    config: Value,
) -> anyhow::Result<()> {
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({"agent": "root", "mode": "llm", "model": model.model, "endpoint": model.base_url}),
    )
    .await?;

    let cwd = default_cwd(&config);
    let max_rounds = config
        .get("max_rounds")
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .clamp(1, 500) as usize;
    let cfg = LlmConfig {
        base_url: model.base_url,
        api_key: model.api_key,
        model: model.model,
        max_rounds,
    };
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(state.cfg.task_timeout_secs.max(60));
    let observer = RootObserver {
        state: &state,
        task_id,
        deadline,
    };

    let mut messages = vec![json!({"role": "user", "content": prompt})];
    let result = llm::run_turn(&state.http, &mut messages, &cfg, &cwd, &observer).await?;

    match result.aborted {
        Some(RunAbort::Cancelled) => {
            complete_task(&state, task_id, "cancelled", None, Some("cancelled by user")).await?;
            append_event(
                &state.pool,
                task_id,
                "run.cancelled",
                "agent",
                json!({"status": "cancelled"}),
            )
            .await?;
        }
        Some(RunAbort::Timeout(msg)) => {
            let _ = append_event(&state.pool, task_id, "text_delta", "agent", json!({"text": msg})).await;
            complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
            append_event(
                &state.pool,
                task_id,
                "run.failed",
                "agent",
                json!({"status": "failed", "error": msg}),
            )
            .await?;
        }
        None => {
            let final_text = result.final_text;
            let _ = append_event(
                &state.pool,
                task_id,
                "text_delta",
                "agent",
                json!({"text": final_text}),
            )
            .await;
            complete_task(&state, task_id, "completed", Some(&final_text), None).await?;
            append_event(
                &state.pool,
                task_id,
                "run.completed",
                "agent",
                json!({"status": "completed", "model": cfg.model, "output": final_text}),
            )
            .await?;
        }
    }
    Ok(())
}