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
use pans_agent_runtime::memory::MemoryConfig;
use pans_agent_runtime::ops::{self, ExecRequest, RootRequest};

use crate::events::{append_event, complete_task};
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
/// requests fail fast and execution continues on a spawned tokio task. The
/// caller owns failure recording (the worker converts errors into task.failed),
/// so the spawned closures just bubble `Err` upward.
pub async fn start_root(
    state: &AppState,
    task_id: Uuid,
    prompt: String,
    config: &Value,
    model: Option<RootModel>,
    claim_token: Uuid,
) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
    let st = state.clone();
    let config = config.clone();
    use tracing::Instrument as _;
    if let Some(model) = model {
        return Ok(tokio::spawn(
            async move { run_root_llm(st, task_id, prompt, model, config, claim_token).await }
                .instrument(tracing::info_span!("agent.root.llm", task_id = %task_id)),
        ));
    }
    let request = ops::parse_request(&prompt, &default_cwd(&config))?;
    Ok(tokio::spawn(
        async move { run_deterministic(st, task_id, request, claim_token).await }
            .instrument(tracing::info_span!("agent.root.run", task_id = %task_id)),
    ))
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

/// Record a terminal outcome: the completion is fenced by the execution's claim
/// token via `complete_task`; only when that completion changed the row do we
/// append the matching run.* event (an old execution must not write events onto
/// a resumed task's newer generation).
async fn complete_with_event(
    state: &AppState,
    task_id: Uuid,
    status: &str,
    result: Option<&str>,
    error: Option<&str>,
    event_kind: &str,
    event_payload: Value,
) -> anyhow::Result<()> {
    let changed = complete_task(state, task_id, status, result, error).await?;
    if changed {
        let mut conn = state.pool.acquire().await?;
        crate::events::append_event_conn(&mut conn, task_id, event_kind, "agent", event_payload).await?;
    }
    Ok(())
}

async fn run_deterministic(
    state: AppState,
    task_id: Uuid,
    request: RootRequest,
    claim_token: Uuid,
) -> anyhow::Result<()> {
    let outcome = match request {
        RootRequest::Exec(req) => run_exec(&state, task_id, req, claim_token).await?,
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
            complete_with_event(
                &state,
                task_id,
                "cancelled",
                None,
                Some("cancelled by user"),
                "run.cancelled",
                json!({"status": "cancelled"}),
            )
            .await?;
        }
        RootOutcome::Timeout(msg) => {
            let _ = append_event(&state.pool, task_id, "text_delta", "agent", json!({"text": msg})).await;
            complete_with_event(
                &state,
                task_id,
                "failed",
                None,
                Some(&msg),
                "run.failed",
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
                    complete_with_event(
                        &state,
                        task_id,
                        "failed",
                        Some(&text),
                        Some(&err),
                        "run.failed",
                        json!({"status": "failed", "exit_code": code, "output": text}),
                    )
                    .await?;
                }
                _ => {
                    complete_with_event(
                        &state,
                        task_id,
                        "completed",
                        Some(&text),
                        None,
                        "run.completed",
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
    claim_token: Uuid,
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

    // Record the run id and announce the exec only while this claim still owns
    // an in-flight task; otherwise kill the child we just spawned (the
    // drop-guarded process group dies with `child`).
    let updated = {
        let mut conn = state.pool.acquire().await?;
        let updated = sqlx::query(
            "UPDATE pans_tasks SET run_id = $2, updated_at = now() \
             WHERE id = $1 AND finished_at IS NULL AND claim_token = $3 \
               AND status IN ('running','waiting_approval','cancelling')",
        )
        .bind(task_id)
        .bind(format!("root:{pid}"))
        .bind(claim_token)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        if updated == 1 {
            crate::events::append_event_conn(
                &mut conn,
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
        }
        updated
    };
    if updated != 1 {
        let _ = child.kill().await;
        drop(group);
        bail!("task {task_id} is no longer owned by this claim; root exec child killed");
    }

    let mut timeout_secs = req.timeout_secs.max(1);
    if state.cfg.task_timeout_secs > 0 {
        timeout_secs = timeout_secs.min(state.cfg.task_timeout_secs);
    }
    wait_and_collect(state, task_id, &mut child, stdout, stderr, timeout_secs, group).await
}

async fn wait_and_collect(
    state: &AppState,
    task_id: Uuid,
    child: &mut tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    timeout_secs: u64,
    group: processkit::ProcessGroup,
) -> anyhow::Result<RootOutcome> {
    // Keep the process group alive for the normal path; dropping it kills
    // all descendants (e.g. a shell's running `sleep`), so cancellation and
    // timeout must release it BEFORE awaiting the stdout/stderr readers —
    // otherwise a surviving grandchild keeps the pipe open and the wait hangs.
    let mut group = Some(group);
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
            drop(group.take());
            let _ = out_task.await;
            let _ = err_task.await;
            return Ok(RootOutcome::Cancelled);
        }
        if started.elapsed() > timeout {
            let _ = child.kill().await;
            drop(group.take());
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

/// Per-tool-result character cap in the checkpoint transcript.
const CHECKPOINT_TOOL_RESULT_CAP: usize = 16_000;

/// Appended as a user message when resuming from a checkpoint after a kernel
/// restart, telling the model to continue from the recorded progress.
const CONTINUE_PROMPT: &str = "[系统提示] 上一次运行因内核重启被中断。请基于上面的进度从断点继续完成用户最初的任务；不要重复已经完成的只读操作；对有副作用的操作（写文件、删除、命令执行、HTTP 请求等）先检查当前状态再决定是否继续。";

/// Synthetic tool result for a checkpoint tool_call whose result never landed.
const INTERRUPTED_TOOL_RESULT: &str = r#"{"error":"previous run was interrupted before this tool returned a result; inspect current state before retrying side effects"}"#;

/// Checkpoint transcript state guarded by the observer's mutex. `messages`
/// mirrors the OpenAI message list; `pending_call` is the call id of an
/// assistant tool_call whose result has not been recorded yet (a crash between
/// ToolStart and ToolCall leaves exactly this dangling); `next_call` seeds
/// synthetic call ids so they never collide with model-provided ones.
struct CheckpointState {
    messages: Vec<Value>,
    pending_call: Option<String>,
    next_call: usize,
}

/// Copy valid JSON objects from a checkpoint transcript, drop any leading
/// system message (the runtime prepends a fresh one on resume), and repair
/// dangling tool calls: every assistant `tool_calls` entry must have a
/// matching later `role:"tool"` message with the same `tool_call_id`, or a
/// synthetic interrupted-result tool message is inserted so the transcript
/// stays a valid OpenAI tool-call sequence.
fn normalize_checkpoint_messages(messages: &[Value]) -> Vec<Value> {
    let filtered: Vec<Value> = messages
        .iter()
        .filter(|m| {
            m.as_object().is_some_and(|obj| {
                obj.get("role").and_then(|v| v.as_str()) != Some("system")
            })
        })
        .cloned()
        .collect();
    let mut out: Vec<Value> = Vec::with_capacity(filtered.len());
    let mut i = 0;
    while i < filtered.len() {
        let msg = &filtered[i];
        out.push(msg.clone());
        if msg.get("role").and_then(|v| v.as_str()) == Some("assistant") {
            if let Some(calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                // Emit the assistant's existing tool results first, then append
                // synthetic interrupted results for any unanswered call.
                let start = i + 1;
                let mut j = start;
                while j < filtered.len()
                    && filtered[j].get("role").and_then(|v| v.as_str()) == Some("tool")
                {
                    out.push(filtered[j].clone());
                    j += 1;
                }
                let answered: Vec<&str> = filtered[start..j]
                    .iter()
                    .filter_map(|m| m.get("tool_call_id").and_then(|v| v.as_str()))
                    .collect();
                for call in calls {
                    let Some(id) = call.get("id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if !answered.contains(&id) {
                        out.push(json!({
                            "role": "tool",
                            "tool_call_id": id,
                            "content": INTERRUPTED_TOOL_RESULT,
                        }));
                    }
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Record the start of a tool call: unless a call is already pending, push an
/// assistant message carrying a synthetic tool_calls array and mark its id
/// pending. Returns the call id the matching tool result must use.
fn append_tool_start(
    messages: &mut Vec<Value>,
    pending: &mut Option<String>,
    next_call: &mut usize,
    tool: &str,
    args: &Value,
) -> String {
    if let Some(id) = pending.take() {
        return id;
    }
    let id = format!("ckpt_call_{next_call}");
    *next_call += 1;
    messages.push(json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": id,
            "type": "function",
            "function": {"name": tool, "arguments": serde_json::to_string(args).unwrap_or_default()},
        }],
    }));
    *pending = Some(id.clone());
    id
}

/// Record a tool result, pairing it with the pending call id (or synthesizing
/// the assistant message first when a ToolCall arrives without ToolStart).
fn append_tool_result(
    messages: &mut Vec<Value>,
    pending: &mut Option<String>,
    next_call: &mut usize,
    tool: &str,
    args: &Value,
    result: &Value,
) {
    let id = match pending.take() {
        Some(id) => id,
        None => {
            let id = append_tool_start(messages, pending, next_call, tool, args);
            *pending = None;
            id
        }
    };
    let compact = serde_json::to_string(result).unwrap_or_default();
    let (truncated, was_truncated) = ops::truncate_chars(&compact, CHECKPOINT_TOOL_RESULT_CAP);
    let content = if was_truncated {
        format!("{truncated}\n…(truncated)")
    } else {
        truncated
    };
    messages.push(json!({"role": "tool", "tool_call_id": id, "content": content}));
}

/// Persist the checkpoint transcript for a task (upsert). Checkpoint writes
/// are best-effort: a failure is logged but never fails the task.
async fn save_checkpoint(pool: &sqlx::PgPool, task_id: Uuid, messages: &[Value]) -> anyhow::Result<()> {
    let value = serde_json::to_value(messages)?;
    sqlx::query(
        "INSERT INTO pans_task_checkpoints (task_id, messages, updated_at) VALUES ($1, $2, now()) \
         ON CONFLICT (task_id) DO UPDATE SET messages = EXCLUDED.messages, updated_at = now()",
    )
    .bind(task_id)
    .bind(&value)
    .execute(pool)
    .await?;
    Ok(())
}

struct RootObserver<'a> {
    state: &'a AppState,
    task_id: Uuid,
    deadline: tokio::time::Instant,
    checkpoint: tokio::sync::Mutex<CheckpointState>,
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
                    let snapshot = {
                        let mut guard = self.checkpoint.lock().await;
                        guard.messages.push(json!({"role": "assistant", "content": text}));
                        guard.messages.clone()
                    };
                    if let Err(e) = save_checkpoint(&self.state.pool, self.task_id, &snapshot).await {
                        tracing::warn!("checkpoint save failed for task {}: {e:#}", self.task_id);
                    }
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
                let snapshot = {
                    let mut guard = self.checkpoint.lock().await;
                    let CheckpointState {
                        messages,
                        pending_call,
                        next_call,
                    } = &mut *guard;
                    append_tool_start(messages, pending_call, next_call, tool, args);
                    messages.clone()
                };
                if let Err(e) = save_checkpoint(&self.state.pool, self.task_id, &snapshot).await {
                    tracing::warn!("checkpoint save failed for task {}: {e:#}", self.task_id);
                }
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
                let snapshot = {
                    let mut guard = self.checkpoint.lock().await;
                    let CheckpointState {
                        messages,
                        pending_call,
                        next_call,
                    } = &mut *guard;
                    append_tool_result(messages, pending_call, next_call, tool, args, result);
                    messages.clone()
                };
                if let Err(e) = save_checkpoint(&self.state.pool, self.task_id, &snapshot).await {
                    tracing::warn!("checkpoint save failed for task {}: {e:#}", self.task_id);
                }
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

// ---------------------------------------------------------------------------
// Session context: tasks in the same UI conversation share pans_tasks.session_id,
// so follow-up prompts ("这几个的相关性在哪里") can see earlier answers. The
// last completed turns of the same session+agent are replayed as user/assistant
// message pairs under a total character budget, newest turns preferred.
// ---------------------------------------------------------------------------

const HISTORY_BUDGET: usize = 24_000;
const HISTORY_PROMPT_CAP: usize = 2_000;
const HISTORY_RESULT_CAP: usize = 6_000;

/// Build alternating user/assistant history messages from `(prompt, result)`
/// rows in newest-first order (as the history query returns them), within a
/// total character budget. Each prompt/result is capped first; a pair is
/// included only while it fits the remaining budget, and walking stops once a
/// pair doesn't fit, so the history stays a contiguous newest-first prefix.
/// The returned messages are oldest-first, starting with a user message.
fn build_history_messages(rows: &[(String, String)], budget: usize) -> Vec<Value> {
    let mut remaining = budget;
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (prompt, result) in rows {
        let (p, _) = ops::truncate_chars(prompt, HISTORY_PROMPT_CAP);
        let (r, _) = ops::truncate_chars(result, HISTORY_RESULT_CAP);
        let cost = p.len() + r.len();
        if cost > remaining {
            break;
        }
        remaining -= cost;
        pairs.push((p, r));
    }
    pairs.reverse();
    let mut messages = Vec::with_capacity(pairs.len() * 2);
    for (p, r) in pairs {
        messages.push(json!({"role": "user", "content": p}));
        messages.push(json!({"role": "assistant", "content": r}));
    }
    messages
}

/// Load session history for a task: the last 8 completed turns of the same
/// session and agent (excluding the current task), as OpenAI user/assistant
/// messages oldest-first, plus the number of history pairs. Returns empty
/// history when the task has no session, preserving single-shot behavior.
async fn load_session_context(
    pool: &sqlx::PgPool,
    task_id: Uuid,
) -> anyhow::Result<(Vec<Value>, usize)> {
    let row: Option<(Option<String>, String)> =
        sqlx::query_as("SELECT session_id, agent_id FROM pans_tasks WHERE id = $1")
            .bind(task_id)
            .fetch_optional(pool)
            .await?;
    let Some((session_id, agent_id)) = row else {
        return Ok((Vec::new(), 0));
    };
    let session_id = session_id.as_deref().unwrap_or("").trim();
    if session_id.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT prompt, result FROM pans_tasks \
         WHERE session_id = $1 AND agent_id = $2 AND id <> $3 \
           AND status = 'completed' AND result IS NOT NULL AND result <> '' \
         ORDER BY created_at DESC LIMIT 8",
    )
    .bind(session_id)
    .bind(&agent_id)
    .bind(task_id)
    .fetch_all(pool)
    .await?;
    let pairs: Vec<(String, String)> = rows
        .into_iter()
        .map(|(prompt, result)| (prompt, result.unwrap_or_default()))
        .collect();
    let messages = build_history_messages(&pairs, HISTORY_BUDGET);
    let context_tasks = messages.len() / 2;
    Ok((messages, context_tasks))
}

/// Loopback base URL for the kernel's own REST API, derived from the bind
/// address (port after the last ':', default 8790). Non-numeric or missing
/// ports fall back to 8790.
fn bind_api_base(bind: &str) -> String {
    let port = bind
        .rsplit_once(':')
        .map(|(_, p)| p)
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(8790);
    format!("http://127.0.0.1:{port}")
}

/// Pans API base for the runtime memory client: PANS_API_BASE when set and
/// non-empty, otherwise derived from the bind address.
fn memory_api_base() -> String {
    std::env::var("PANS_API_BASE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| bind_api_base(&std::env::var("PANS_AGENT_OS_BIND").unwrap_or_else(|_| "127.0.0.1:8790".to_string())))
}

/// Memory identity for root tasks: WHITE_MEMORY_USER, else the OS user, else
/// "default".
fn memory_user_id() -> String {
    std::env::var("WHITE_MEMORY_USER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("USER").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "default".to_string())
}

/// Build the runtime memory config for a root LLM run: memory tools plus
/// per-turn prefetch against the kernel's own /pans/api memory endpoints.
/// The session id is the task's pans_tasks.session_id, falling back to the
/// task id when no session is set.
async fn build_memory_config(state: &AppState, task_id: Uuid) -> Option<MemoryConfig> {
    let session_row: Result<Option<String>, sqlx::Error> =
        sqlx::query_scalar("SELECT session_id FROM pans_tasks WHERE id = $1")
            .bind(task_id)
            .fetch_optional(&state.pool)
            .await;
    let session_id = session_row
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| task_id.to_string());
    Some(MemoryConfig {
        base_url: memory_api_base(),
        api_token: state.cfg.api_token.clone(),
        user_id: memory_user_id(),
        session_id,
        source: "white".to_string(),
        prefetch: true,
    })
}

/// Run the LLM tool-calling loop against the assigned model endpoint via the
/// shared runtime.
async fn run_root_llm(
    state: AppState,
    task_id: Uuid,
    prompt: String,
    model: RootModel,
    config: Value,
    claim_token: Uuid,
) -> anyhow::Result<()> {
    // Resume path: an interrupted root task keeps its checkpoint transcript
    // (startup recovery never touches it), so replay it and tell the model to
    // continue instead of rebuilding the conversation from session history.
    let existing: Option<Value> =
        sqlx::query_scalar("SELECT messages FROM pans_task_checkpoints WHERE task_id = $1")
            .bind(task_id)
            .fetch_optional(&state.pool)
            .await?;
    let existing = existing.filter(|v| v.as_array().is_some_and(|a| !a.is_empty()));
    let resumed = existing.is_some();
    let (mut messages, context_tasks) = match existing {
        Some(arr) => {
            let mut msgs = normalize_checkpoint_messages(arr.as_array().unwrap_or(&Vec::new()));
            msgs.push(json!({"role": "user", "content": CONTINUE_PROMPT}));
            (msgs, 0)
        }
        None => {
            let (history, context_tasks) = load_session_context(&state.pool, task_id).await?;
            let mut msgs = history;
            // Session history (oldest-first) precedes the current prompt; run_turn
            // prepends the system message, so messages[0] stays a user message.
            msgs.push(json!({"role": "user", "content": prompt}));
            (msgs, context_tasks)
        }
    };
    append_event(
        &state.pool,
        task_id,
        "run.started",
        "kernel",
        json!({
            "agent": "root",
            "mode": "llm",
            "model": model.model,
            "endpoint": model.base_url,
            "context_tasks": context_tasks,
            "resumed": resumed,
            "checkpoint_messages": messages.len(),
        }),
    )
    .await?;

    let cwd = default_cwd(&config);
    let max_rounds = config
        .get("max_rounds")
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .clamp(1, 500) as usize;
    let memory = build_memory_config(&state, task_id).await;
    let cfg = LlmConfig {
        base_url: model.base_url,
        api_key: model.api_key,
        model: model.model,
        max_rounds,
        memory,
    };
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(state.cfg.task_timeout_secs.max(60));
    let observer = RootObserver {
        state: &state,
        task_id,
        deadline,
        checkpoint: tokio::sync::Mutex::new(CheckpointState {
            messages: messages.clone(),
            pending_call: None,
            next_call: messages.len(),
        }),
    };
    // Seed the checkpoint before the first model call so even a crash before
    // any response is resumable.
    if let Err(e) = save_checkpoint(&state.pool, task_id, &messages).await {
        tracing::warn!("checkpoint seed failed for task {task_id}: {e:#}");
    }
    let result = llm::run_turn(&state.http, &mut messages, &cfg, &cwd, &observer).await?;

    // The claim token travels through start_root/run_root_llm so a future
    // per-operation fence can present it; the completion fence itself reads the
    // process-wide active-claim registry via complete_task.
    let _ = claim_token;
    match result.aborted {
        Some(RunAbort::Cancelled) => {
            complete_with_event(
                &state,
                task_id,
                "cancelled",
                None,
                Some("cancelled by user"),
                "run.cancelled",
                json!({"status": "cancelled"}),
            )
            .await?;
        }
        Some(RunAbort::Timeout(msg)) => {
            let _ = append_event(&state.pool, task_id, "text_delta", "agent", json!({"text": msg})).await;
            complete_with_event(
                &state,
                task_id,
                "failed",
                None,
                Some(&msg),
                "run.failed",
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
            complete_with_event(
                &state,
                task_id,
                "completed",
                Some(&final_text),
                None,
                "run.completed",
                json!({"status": "completed", "model": cfg.model, "output": final_text}),
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(prompt: &str, result: &str) -> (String, String) {
        (prompt.to_string(), result.to_string())
    }

    #[test]
    fn bind_api_base_extracts_port() {
        assert_eq!(bind_api_base("127.0.0.1:8790"), "http://127.0.0.1:8790");
        assert_eq!(bind_api_base("0.0.0.0:9000"), "http://127.0.0.1:9000");
        assert_eq!(bind_api_base("[::1]:8790"), "http://127.0.0.1:8790");
    }

    #[test]
    fn bind_api_base_falls_back_to_default_port() {
        assert_eq!(bind_api_base("no-port"), "http://127.0.0.1:8790");
        assert_eq!(bind_api_base("127.0.0.1:abc"), "http://127.0.0.1:8790");
        assert_eq!(bind_api_base(""), "http://127.0.0.1:8790");
    }

    #[test]
    fn history_empty_rows_give_empty_messages() {
        assert!(build_history_messages(&[], HISTORY_BUDGET).is_empty());
    }

    #[test]
    fn history_is_chronological_from_newest_first_rows() {
        // The history query returns newest-first; messages must be oldest-first.
        let rows = vec![row("p2", "r2"), row("p1", "r1")];
        let msgs = build_history_messages(&rows, 1_000);
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0], json!({"role": "user", "content": "p1"}));
        assert_eq!(msgs[1], json!({"role": "assistant", "content": "r1"}));
        assert_eq!(msgs[2], json!({"role": "user", "content": "p2"}));
        assert_eq!(msgs[3], json!({"role": "assistant", "content": "r2"}));
    }

    #[test]
    fn history_budget_keeps_newest_pairs() {
        // Newest-first rows n3, n2, n1; each pair costs 4 bytes; budget fits two.
        let rows = vec![row("p3", "r3"), row("p2", "r2"), row("p1", "r1")];
        let msgs = build_history_messages(&rows, 8);
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0]["content"], json!("p2"));
        assert_eq!(msgs[2]["content"], json!("p3"));
        // Zero budget includes nothing.
        assert!(build_history_messages(&rows, 0).is_empty());
    }

    #[test]
    fn history_caps_prompt_and_result() {
        let long_prompt = "x".repeat(5_000);
        let long_result = "y".repeat(20_000);
        let rows = vec![(long_prompt, long_result)];
        let msgs = build_history_messages(&rows, HISTORY_BUDGET);
        let p = msgs[0]["content"].as_str().unwrap();
        let r = msgs[1]["content"].as_str().unwrap();
        assert_eq!(p.chars().count(), HISTORY_PROMPT_CAP);
        assert_eq!(r.chars().count(), HISTORY_RESULT_CAP);
        assert!(p.starts_with('x') && r.starts_with('y'));
    }

    fn assistant_tool_call(id: &str) -> Value {
        json!({
            "role": "assistant",
            "content": "working",
            "tool_calls": [{"id": id, "type": "function", "function": {"name": "shell", "arguments": "{}"}}],
        })
    }

    fn tool_result(id: &str, content: &str) -> Value {
        json!({"role": "tool", "tool_call_id": id, "content": content})
    }

    #[test]
    fn normalize_injects_synthetic_result_for_dangling_call() {
        let msgs = normalize_checkpoint_messages(&[
            json!({"role": "user", "content": "do it"}),
            assistant_tool_call("call_1"),
        ]);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["role"], json!("tool"));
        assert_eq!(msgs[2]["tool_call_id"], json!("call_1"));
        assert_eq!(msgs[2]["content"], json!(INTERRUPTED_TOOL_RESULT));
    }

    #[test]
    fn normalize_keeps_valid_assistant_tool_pair_unchanged() {
        let input = vec![
            json!({"role": "user", "content": "do it"}),
            assistant_tool_call("call_1"),
            tool_result("call_1", "ok"),
        ];
        let msgs = normalize_checkpoint_messages(&input);
        assert_eq!(msgs, input);
    }

    #[test]
    fn normalize_strips_leading_system_message() {
        let input = vec![
            json!({"role": "system", "content": "old system prompt"}),
            json!({"role": "user", "content": "hi"}),
        ];
        let msgs = normalize_checkpoint_messages(&input);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], json!("user"));
    }

    #[test]
    fn normalize_injects_only_for_unanswered_calls() {
        // Two calls in one assistant message: first answered, second dangling.
        let msgs = normalize_checkpoint_messages(&[
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {"id": "a", "type": "function", "function": {"name": "shell", "arguments": "{}"}},
                    {"id": "b", "type": "function", "function": {"name": "shell", "arguments": "{}"}},
                ],
            }),
            tool_result("a", "ok"),
        ]);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[1]["tool_call_id"], json!("a"));
        assert_eq!(msgs[2]["role"], json!("tool"));
        assert_eq!(msgs[2]["tool_call_id"], json!("b"));
        assert_eq!(msgs[2]["content"], json!(INTERRUPTED_TOOL_RESULT));
    }

    #[test]
    fn append_start_and_result_form_valid_pair() {
        let mut messages = vec![json!({"role": "user", "content": "go"})];
        let mut pending = None;
        let mut next_call = 1;
        let id = append_tool_start(
            &mut messages,
            &mut pending,
            &mut next_call,
            "shell",
            &json!({"command": "ls"}),
        );
        assert_eq!(id, "ckpt_call_1");
        assert_eq!(pending.as_deref(), Some("ckpt_call_1"));
        append_tool_result(
            &mut messages,
            &mut pending,
            &mut next_call,
            "shell",
            &json!({"command": "ls"}),
            &json!({"stdout": "file.txt"}),
        );
        assert!(pending.is_none());
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(messages[1]["tool_calls"][0]["id"], json!(id));
        assert_eq!(messages[2]["role"], json!("tool"));
        assert_eq!(messages[2]["tool_call_id"], json!(id));
        assert_eq!(messages[2]["content"], json!(r#"{"stdout":"file.txt"}"#));
        // The pair survives normalization untouched.
        assert_eq!(normalize_checkpoint_messages(&messages), messages);
    }

    #[test]
    fn append_result_without_start_synthesizes_call() {
        let mut messages = Vec::new();
        let mut pending = None;
        let mut next_call = 0;
        append_tool_result(
            &mut messages,
            &mut pending,
            &mut next_call,
            "shell",
            &json!({}),
            &json!({"ok": true}),
        );
        assert!(pending.is_none());
        assert_eq!(messages[1]["role"], json!("tool"));
        assert_eq!(messages[1]["tool_call_id"], json!("ckpt_call_0"));
    }

    #[test]
    fn append_result_honors_truncation_cap() {
        let mut messages = Vec::new();
        let mut pending = None;
        let mut next_call = 0;
        let big = "x".repeat(CHECKPOINT_TOOL_RESULT_CAP + 500);
        append_tool_result(
            &mut messages,
            &mut pending,
            &mut next_call,
            "shell",
            &json!({}),
            &json!({"data": big}),
        );
        let content = messages[1]["content"].as_str().unwrap();
        assert!(content.ends_with("\n…(truncated)"));
        // Cap + suffix; JSON escaping/wrapper costs a few chars of the cap.
        assert!(content.len() > CHECKPOINT_TOOL_RESULT_CAP);
        assert!(content.contains(&"x".repeat(CHECKPOINT_TOOL_RESULT_CAP - 32)));
        assert!(!content.contains(&"x".repeat(CHECKPOINT_TOOL_RESULT_CAP + 1)));
    }
}