// ---------------------------------------------------------------------------
// Root agent: the Rust-native top-privilege executor. Tasks run directly in
// the kernel process with the kernel's OS user permissions — no approval, no
// path whitelist, no sandbox. Bounded only by the OS account itself (use sudo
// in a command when elevation is needed).
// ---------------------------------------------------------------------------

use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;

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
    let request = parse_request(&prompt, &config)?;
    tokio::spawn(
        async move {
            if let Err(e) = run_root(st.clone(), task_id, request).await {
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

#[derive(Debug)]
enum RootRequest {
    Exec(ExecRequest),
    Op(String, Value),
}

#[derive(Debug)]
struct ExecRequest {
    command: String,
    cwd: PathBuf,
    /// Requested timeout; capped to [1, cfg.task_timeout_secs] at execution time.
    timeout_secs: u64,
    env: Vec<(String, String)>,
}

enum RootOutcome {
    Done(Value, Option<i64>),
    Cancelled,
    Timeout(String),
}

async fn run_root(state: AppState, task_id: Uuid, request: RootRequest) -> anyhow::Result<()> {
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
            let value = execute_op(&state, &op, &req).await?;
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
// LLM mode: OpenAI-compatible tool-calling loop with full-permission tools
// ---------------------------------------------------------------------------

/// Normalize an OpenAI-compatible base URL to the chat completions endpoint.
fn llm_chat_url(base: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.ends_with("/v1") {
        format!("{b}/chat/completions")
    } else {
        format!("{b}/v1/chat/completions")
    }
}

fn llm_tool(name: &str, description: &str, params: Value, required: Vec<&str>) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": params,
                "required": required,
            },
        },
    })
}

fn llm_tools() -> Vec<Value> {
    vec![
        llm_tool(
            "shell",
            "Run a shell command via /bin/sh -lc with the full host OS user permissions: no sandbox, no approval. Returns JSON with exit_code, stdout and stderr.",
            json!({
                "command": {"type": "string", "description": "Shell command to run"},
                "cwd": {"type": "string", "description": "Working directory; defaults to the task working directory"},
                "timeout_secs": {"type": "integer", "description": "Timeout in seconds (default 120, capped to the task timeout)"},
            }),
            vec!["command"],
        ),
        llm_tool(
            "read",
            "Read a file from any path with full host permissions. Returns JSON with path, bytes, content and truncated flag.",
            json!({
                "path": {"type": "string", "description": "File path (~ is expanded)"},
                "max_bytes": {"type": "integer", "description": "Maximum bytes to read (default 10000000)"},
            }),
            vec!["path"],
        ),
        llm_tool(
            "write",
            "Write a file at any path with full host permissions, creating parent directories as needed. Returns JSON with path, bytes and sha256.",
            json!({
                "path": {"type": "string", "description": "File path (~ is expanded)"},
                "content": {"type": "string", "description": "Full file content to write"},
            }),
            vec!["path", "content"],
        ),
        llm_tool(
            "append",
            "Append content to a file at any path, creating it if missing. Returns JSON with path and bytes_appended.",
            json!({
                "path": {"type": "string", "description": "File path (~ is expanded)"},
                "content": {"type": "string", "description": "Content to append"},
            }),
            vec!["path", "content"],
        ),
        llm_tool(
            "delete",
            "Delete a file or directory (recursively) at any path with full host permissions. Returns JSON with path and deleted flag.",
            json!({
                "path": {"type": "string", "description": "File or directory path (~ is expanded)"},
            }),
            vec!["path"],
        ),
        llm_tool(
            "list",
            "List directory entries (name, path, kind, size), optionally recursive. Returns JSON with entries and truncated flag.",
            json!({
                "path": {"type": "string", "description": "Directory path; defaults to the current directory"},
                "recursive": {"type": "boolean", "description": "Recurse into subdirectories (default false)"},
            }),
            vec![],
        ),
        llm_tool(
            "stat",
            "Get file metadata (exists, kind, size, mode, modified, uid/gid, symlink target). Returns JSON.",
            json!({
                "path": {"type": "string", "description": "File path (~ is expanded)"},
            }),
            vec!["path"],
        ),
        llm_tool(
            "mkdir",
            "Create a directory, recursively by default. Returns JSON with path and created flag.",
            json!({
                "path": {"type": "string", "description": "Directory path (~ is expanded)"},
                "recursive": {"type": "boolean", "description": "Create parents (default true)"},
            }),
            vec!["path"],
        ),
        llm_tool(
            "copy",
            "Copy a file or directory tree. Returns JSON with from, to and copied flag.",
            json!({
                "from": {"type": "string", "description": "Source path (~ is expanded)"},
                "to": {"type": "string", "description": "Destination path (~ is expanded)"},
            }),
            vec!["from", "to"],
        ),
        llm_tool(
            "move",
            "Move (rename) a file or directory. Returns JSON with from, to and moved flag.",
            json!({
                "from": {"type": "string", "description": "Source path (~ is expanded)"},
                "to": {"type": "string", "description": "Destination path (~ is expanded)"},
            }),
            vec!["from", "to"],
        ),
        llm_tool(
            "chmod",
            "Change file permissions with full host permissions. Returns JSON with path, mode and updated flag.",
            json!({
                "path": {"type": "string", "description": "File or directory path (~ is expanded)"},
                "mode": {"description": "Numeric mode or octal string like \"755\""},
                "recursive": {"type": "boolean", "description": "Apply recursively to directories (default false)"},
            }),
            vec!["path", "mode"],
        ),
        llm_tool(
            "http",
            "Send an HTTP request (GET/POST/PUT/PATCH/DELETE/HEAD) from this host. Returns JSON with status, ok, headers, body and body_truncated.",
            json!({
                "method": {"type": "string", "description": "HTTP method (default GET)"},
                "url": {"type": "string", "description": "Request URL"},
                "headers": {"type": "object", "description": "Request headers as string map"},
                "body": {"type": "string", "description": "Request body (string)"},
            }),
            vec!["url"],
        ),
        llm_tool(
            "env",
            "List the kernel process environment variables. Takes no arguments. Returns JSON with a vars array.",
            json!({}),
            vec![],
        ),
    ]
}

/// Run the LLM tool-calling loop against the assigned model endpoint.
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

    let tools = llm_tools();
    let cwd = {
        let from_config = config
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde);
        let dir = from_config
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        dir.to_string_lossy().into_owned()
    };
    let system_prompt = format!(
        "你是 White，Pans Agent OS 的内核原生最高权限 Agent。你以内核进程的宿主 OS 用户身份运行：\
         所有工具直接执行，没有审批、没有沙箱、没有路径白名单，可访问任意路径、执行任意 shell 命令、管理进程与网络。 \
         需要操作时直接调用工具（工具结果均为 JSON）；不要向用户申请批准；完成后用用户的语言简洁回答，不要编造工具结果。 \
         当前工作目录：{cwd}。 \
         尽量合并 shell 命令（用 && 或循环一次完成多项查询），避免重复相同调用；简单概念/知识问题直接回答，不必调用工具；若连续多次调用仍无新信息，直接给出结论。"
    );
    let mut messages = vec![
        json!({"role": "system", "content": system_prompt}),
        json!({"role": "user", "content": prompt}),
    ];
    let url = llm_chat_url(&model.base_url);
    let max_rounds = config
        .get("max_rounds")
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .clamp(1, 500) as usize;
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(state.cfg.task_timeout_secs.max(60));

    for _round in 0..max_rounds {
        if tokio::time::Instant::now() > deadline {
            let msg = format!(
                "task timed out after {}s",
                state.cfg.task_timeout_secs.max(60)
            );
            let _ = append_event(
                &state.pool,
                task_id,
                "text_delta",
                "agent",
                json!({"text": msg}),
            )
            .await;
            complete_task(&state, task_id, "failed", None, Some(&msg)).await?;
            append_event(
                &state.pool,
                task_id,
                "run.failed",
                "agent",
                json!({"status": "failed", "error": msg}),
            )
            .await?;
            return Ok(());
        }

        let task_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM pans_tasks WHERE id = $1")
                .bind(task_id)
                .fetch_optional(&state.pool)
                .await?;
        if matches!(task_status.as_deref(), Some("cancelling") | Some("cancelled")) {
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

        let mut req = state
            .http
            .post(&url)
            .timeout(Duration::from_secs(180))
            .json(&json!({
                "model": model.model,
                "messages": messages,
                "tools": tools,
                "tool_choice": "auto",
                "temperature": 0.2,
                "max_tokens": 4096,
                "stream": false,
            }));
        if !model.api_key.is_empty() {
            req = req.bearer_auth(&model.api_key);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| anyhow!("model endpoint request failed: {e}"))?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let preview: String = body_text.chars().take(500).collect();
            bail!("model endpoint HTTP {}: {preview}", status.as_u16());
        }
        let val: Value = serde_json::from_str(&body_text)
            .map_err(|e| anyhow!("model endpoint returned invalid JSON: {e}"))?;
        let message = val["choices"][0]["message"].clone();
        if message.is_null() {
            bail!("model response missing choices[0].message");
        }
        let content = message["content"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let tool_calls = message["tool_calls"].as_array().cloned().unwrap_or_default();

        if tool_calls.is_empty() {
            let final_text = content;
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
                json!({"status": "completed", "model": model.model, "output": final_text}),
            )
            .await?;
            return Ok(());
        }

        if !content.is_empty() {
            let _ = append_event(
                &state.pool,
                task_id,
                "message",
                "agent",
                json!({"role": "assistant", "text": content}),
            )
            .await;
        }

        messages.push(json!({
            "role": "assistant",
            "content": if content.is_empty() { Value::Null } else { json!(content) },
            "tool_calls": tool_calls,
        }));

        for (idx, call) in tool_calls.iter().enumerate() {
            let id = call["id"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let id = if id.is_empty() {
                format!("call_{idx}")
            } else {
                id
            };
            let name = call["function"]["name"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let args_str = call["function"]["arguments"].as_str().unwrap_or("");
            let args: Value = serde_json::from_str(args_str).unwrap_or_else(|_| json!({"_raw": args_str}));
            let _ = append_event(
                &state.pool,
                task_id,
                "tool.start",
                "agent",
                json!({"tool": name, "args": args}),
            )
            .await;

            let result = if name == "shell" || name == "exec" {
                llm_shell(&state, &args, &config).await
            } else if matches!(
                name.as_str(),
                "read" | "write" | "append" | "delete" | "list" | "stat" | "mkdir" | "copy"
                    | "move" | "chmod" | "http" | "env"
            ) {
                execute_op(&state, &name, &args).await
            } else {
                Err(anyhow!("unknown tool: {name}"))
            };
            let result = match result {
                Ok(v) => v,
                Err(e) => json!({"error": format!("{e:#}")}),
            };
            let compact = serde_json::to_string(&result).unwrap_or_default();
            let preview = match truncate_chars(&compact, 4000) {
                (p, true) => format!("{p}…"),
                (p, false) => p,
            };
            let _ = append_event(
                &state.pool,
                task_id,
                "tool.call",
                "agent",
                json!({"tool": name, "args": args, "result": preview}),
            )
            .await;
            let tool_content = match truncate_chars(&compact, 20_000) {
                (t, true) => format!("{t}\n…(truncated)"),
                (t, false) => t,
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": tool_content,
            }));
        }
    }
    bail!("model exceeded max tool rounds ({max_rounds})")
}

/// Execute the `shell` tool for LLM mode: `/bin/sh -lc` with the full host
/// permissions of the kernel process, bounded by the task timeout.
async fn llm_shell(state: &AppState, args: &Value, config: &Value) -> anyhow::Result<Value> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("shell tool requires \"command\""))?
        .to_string();
    let cwd = {
        let from_request = args
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde);
        let from_config = config
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde);
        let dir = from_request
            .or(from_config)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        anyhow::ensure!(dir.is_dir(), "cwd not a directory: {}", dir.display());
        dir
    };
    let mut timeout_secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(120)
        .clamp(1, 300);
    if state.cfg.task_timeout_secs > 0 {
        timeout_secs = timeout_secs.min(state.cfg.task_timeout_secs.max(1));
    }
    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.arg("-lc")
        .arg(&command)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .map_err(|_| anyhow!("shell command timed out after {timeout_secs}s"))?
        .map_err(|e| anyhow!("shell command failed: {e}"))?;
    const OUT_CAP: usize = 100_000;
    let (stdout, _) = truncate_chars(&String::from_utf8_lossy(&output.stdout), OUT_CAP);
    let (stderr, _) = truncate_chars(&String::from_utf8_lossy(&output.stderr), OUT_CAP);
    Ok(json!({
        "exit_code": output.status.code(),
        "stdout": stdout,
        "stderr": stderr,
    }))
}

// ---------------------------------------------------------------------------
// Request parsing
// ---------------------------------------------------------------------------

fn parse_request(prompt: &str, config: &Value) -> anyhow::Result<RootRequest> {
    let prompt = prompt.trim();
    if prompt.starts_with('{') {
        let value: Value = serde_json::from_str(prompt)?;
        anyhow::ensure!(
            value.is_object(),
            "root request must be a JSON object"
        );
        let op = match value.get("op").and_then(|v| v.as_str()) {
            Some(op) => op.trim().to_ascii_lowercase(),
            None if value.get("command").is_some() => "exec".to_string(),
            None => bail!("root request JSON requires \"op\" (or \"command\" for exec)"),
        };
        if matches!(op.as_str(), "exec" | "shell") {
            return Ok(RootRequest::Exec(parse_exec_request(&value, config)?));
        }
        // Unknown ops are rejected at execution time ("unknown root op: ...").
        Ok(RootRequest::Op(op, value))
    } else {
        Ok(RootRequest::Exec(parse_raw_shell(prompt, config)?))
    }
}

/// Raw prompt: strip an optional `$ `, `! `, or case-insensitive `shell:` prefix
/// and run the remainder as `/bin/sh -lc` with default timeout.
fn parse_raw_shell(prompt: &str, config: &Value) -> anyhow::Result<ExecRequest> {
    let body = prompt
        .strip_prefix("$ ")
        .or_else(|| prompt.strip_prefix("! "))
        .map(str::to_string)
        .unwrap_or_else(|| {
            if prompt.len() > 6 && prompt[..6].eq_ignore_ascii_case("shell:") {
                prompt[6..].to_string()
            } else {
                prompt.to_string()
            }
        });
    let body = body.trim();
    if body.is_empty() {
        bail!("root raw shell prompt is empty");
    }
    Ok(ExecRequest {
        command: body.to_string(),
        cwd: exec_cwd(None, config),
        timeout_secs: 300,
        env: Vec::new(),
    })
}

fn parse_exec_request(value: &Value, config: &Value) -> anyhow::Result<ExecRequest> {
    let command = value
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("root exec requires \"command\""))?;
    let mut env = Vec::new();
    if let Some(obj) = value.get("env").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(v) = v.as_str() {
                env.push((k.clone(), v.to_string()));
            }
        }
    }
    Ok(ExecRequest {
        command: command.to_string(),
        cwd: exec_cwd(value.get("cwd").and_then(|v| v.as_str()), config),
        timeout_secs: value
            .get("timeout_secs")
            .and_then(|v| v.as_i64())
            .unwrap_or(300)
            .max(1) as u64,
        env,
    })
}

/// Request cwd wins; then config.cwd; then the process current dir.
fn exec_cwd(raw: Option<&str>, config: &Value) -> PathBuf {
    let from_request = raw.map(str::trim).filter(|s| !s.is_empty());
    let from_config = config
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match from_request.or(from_config) {
        Some(p) => expand_tilde(p),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}

fn parse_mode(value: &Value) -> anyhow::Result<u64> {
    match value {
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| anyhow!("invalid mode: {n}")),
        Value::String(s) => u32::from_str_radix(s.trim(), 8)
            .map(|m| m as u64)
            .map_err(|_| anyhow!("invalid octal mode string: {s:?}")),
        other => bail!("invalid mode: {other}"),
    }
}

/// Expand a leading `~/` (or bare `~`) against HOME; other paths pass through.
fn expand_tilde(s: &str) -> PathBuf {
    if s == "~" {
        return std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(s));
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(s)
}

fn req_str<'a>(value: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("root {key} op requires \"{key}\""))
}

fn req_path(value: &Value, key: &str) -> anyhow::Result<PathBuf> {
    Ok(expand_tilde(req_str(value, key)?))
}

// ---------------------------------------------------------------------------
// Operation execution
// ---------------------------------------------------------------------------

async fn execute_op(state: &AppState, op: &str, value: &Value) -> anyhow::Result<Value> {
    match op {
        "read" => op_read(value).await,
        "write" => op_write(value),
        "append" => op_append(value),
        "delete" => op_delete(value),
        "list" => op_list(value),
        "stat" => op_stat(value),
        "mkdir" => op_mkdir(value),
        "copy" => op_copy(value),
        "move" => op_move(value),
        "chmod" => op_chmod(value),
        "env" => Ok(op_env()),
        "http" => op_http(state, value).await,
        other => bail!("unknown root op: {other}"),
    }
}

async fn op_read(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let max_bytes = value
        .get("max_bytes")
        .and_then(|v| v.as_u64())
        .unwrap_or(10_000_000) as usize;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| anyhow!("read {}: {e}", path.display()))?;
    let truncated = bytes.len() > max_bytes;
    let slice = if truncated { &bytes[..max_bytes] } else { &bytes[..] };
    Ok(json!({
        "path": path.to_string_lossy(),
        "bytes": bytes.len(),
        "content": String::from_utf8_lossy(slice),
        "truncated": truncated,
    }))
}

fn op_write(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let content = value
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("root write op requires \"content\" (string)"))?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| anyhow!("create dir {}: {e}", parent.display()))?;
        }
    }
    std::fs::write(&path, content)
        .map_err(|e| anyhow!("write {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    Ok(json!({
        "path": path.to_string_lossy(),
        "bytes": content.len(),
        "sha256": hex::encode(hasher.finalize()),
    }))
}

fn op_append(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let content = value
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("root append op requires \"content\" (string)"))?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| anyhow!("create dir {}: {e}", parent.display()))?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .map_err(|e| anyhow!("open {}: {e}", path.display()))?;
    file.write_all(content.as_bytes())
        .map_err(|e| anyhow!("append {}: {e}", path.display()))?;
    Ok(json!({
        "path": path.to_string_lossy(),
        "bytes_appended": content.len(),
    }))
}

fn op_delete(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|_| anyhow!("not found: {}", path.display()))?;
    if meta.is_dir() {
        std::fs::remove_dir_all(&path)
            .map_err(|e| anyhow!("remove dir {}: {e}", path.display()))?;
    } else {
        std::fs::remove_file(&path)
            .map_err(|e| anyhow!("remove {}: {e}", path.display()))?;
    }
    Ok(json!({"path": path.to_string_lossy(), "deleted": true}))
}

fn entry_kind(meta: &std::fs::Metadata, ft: std::fs::FileType) -> &'static str {
    if ft.is_symlink() {
        "symlink"
    } else if meta.is_dir() {
        "dir"
    } else if meta.is_file() {
        "file"
    } else {
        "other"
    }
}

fn op_list(value: &Value) -> anyhow::Result<Value> {
    let root = req_path(value, "path").unwrap_or_else(|_| PathBuf::from("."));
    let recursive = value
        .get("recursive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut entries: Vec<Value> = Vec::new();
    let mut truncated = false;
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            if entries.len() >= 5000 {
                truncated = true;
                break;
            }
            let path = entry.path();
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let ft = meta.file_type();
            entries.push(json!({
                "name": entry.file_name().to_string_lossy(),
                "path": path.to_string_lossy(),
                "kind": entry_kind(&meta, ft),
                "size": meta.len(),
            }));
            if recursive && ft.is_dir() {
                stack.push(path);
            }
        }
        if truncated {
            break;
        }
    }
    entries.sort_by(|a, b| {
        a.get("path")
            .and_then(|v| v.as_str())
            .cmp(&b.get("path").and_then(|v| v.as_str()))
    });
    Ok(json!({
        "path": root.to_string_lossy(),
        "entries": entries,
        "truncated": truncated,
    }))
}

fn op_stat(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(_) => return Ok(json!({"path": path.to_string_lossy(), "exists": false})),
    };
    let ft = meta.file_type();
    let mut out = json!({
        "path": path.to_string_lossy(),
        "exists": true,
        "kind": entry_kind(&meta, ft),
        "size": meta.len(),
        "mode": format!("{:o}", meta.mode() & 0o7777),
        "readonly": meta.permissions().readonly(),
        "modified": meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64),
        "uid": meta.uid(),
        "gid": meta.gid(),
    });
    if ft.is_symlink() {
        let target = std::fs::read_link(&path).ok();
        out["symlink_target"] = json!(target.map(|t| t.to_string_lossy().into_owned()));
    }
    Ok(out)
}

fn op_mkdir(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let recursive = value
        .get("recursive")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if recursive {
        std::fs::create_dir_all(&path)
            .map_err(|e| anyhow!("mkdir {}: {e}", path.display()))?;
    } else {
        std::fs::create_dir(&path)
            .map_err(|e| anyhow!("mkdir {}: {e}", path.display()))?;
    }
    Ok(json!({"path": path.to_string_lossy(), "created": true}))
}

fn op_copy(value: &Value) -> anyhow::Result<Value> {
    let from = req_path(value, "from")?;
    let to = req_path(value, "to")?;
    if from.is_dir() {
        copy_dir_recursive(&from, &to)?;
    } else {
        if let Some(parent) = to.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| anyhow!("create dir {}: {e}", parent.display()))?;
            }
        }
        std::fs::copy(&from, &to)
            .map_err(|e| anyhow!("copy {}: {e}", from.display()))?;
    }
    Ok(json!({
        "from": from.to_string_lossy(),
        "to": to.to_string_lossy(),
        "copied": true,
    }))
}

fn copy_dir_recursive(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)
        .map_err(|e| anyhow!("create dir {}: {e}", to.display()))?;
    for entry in
        std::fs::read_dir(from).map_err(|e| anyhow!("read dir {}: {e}", from.display()))?
    {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)
                .map_err(|e| anyhow!("copy {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

fn op_move(value: &Value) -> anyhow::Result<Value> {
    let from = req_path(value, "from")?;
    let to = req_path(value, "to")?;
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| anyhow!("create dir {}: {e}", parent.display()))?;
        }
    }
    std::fs::rename(&from, &to)
        .map_err(|e| anyhow!("move {} -> {}: {e}", from.display(), to.display()))?;
    Ok(json!({
        "from": from.to_string_lossy(),
        "to": to.to_string_lossy(),
        "moved": true,
    }))
}

fn op_chmod(value: &Value) -> anyhow::Result<Value> {
    let path = req_path(value, "path")?;
    let mode = value
        .get("mode")
        .ok_or_else(|| anyhow!("root chmod op requires \"mode\" (number or octal string like \"755\")"))?;
    let mode = parse_mode(mode)? & 0o7777;
    let mode32 = mode as u32; // mode is masked to 0o7777, so the cast is lossless
    let recursive = value
        .get("recursive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    apply_mode(&path, mode32, recursive)?;
    Ok(json!({
        "path": path.to_string_lossy(),
        "mode": format!("{mode:o}"),
        "updated": true,
    }))
}

fn apply_mode(path: &Path, mode: u32, recursive: bool) -> anyhow::Result<()> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| anyhow!("stat {}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| anyhow!("chmod {}: {e}", path.display()))?;
    if recursive && meta.is_dir() {
        for entry in
            std::fs::read_dir(path).map_err(|e| anyhow!("read dir {}: {e}", path.display()))?
        {
            let entry = entry?;
            if entry.path().is_dir() {
                apply_mode(&entry.path(), mode, true)?;
            } else {
                std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(mode))
                    .map_err(|e| anyhow!("chmod {}: {e}", entry.path().display()))?;
            }
        }
    }
    Ok(())
}

fn op_env() -> Value {
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    json!({"vars": vars.into_iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>()})
}

async fn op_http(state: &AppState, value: &Value) -> anyhow::Result<Value> {
    let method = value
        .get("method")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| "GET".to_string());
    if !matches!(
        method.as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
    ) {
        bail!("unsupported http method: {method}");
    }
    let url = req_str(value, "url")?;
    let mut req = match method.as_str() {
        "GET" => state.http.get(url),
        "POST" => state.http.post(url),
        "PUT" => state.http.put(url),
        "PATCH" => state.http.patch(url),
        "DELETE" => state.http.delete(url),
        "HEAD" => state.http.head(url),
        _ => unreachable!(),
    };
    if let Some(obj) = value.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(v) = v.as_str() {
                req = req.header(k.as_str(), v);
            }
        }
    }
    if let Some(body) = value.get("body").and_then(|v| v.as_str()) {
        req = req.body(body.to_string());
    }
    let resp = req
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| anyhow!("http {method} {url}: {e}"))?;
    let status = resp.status();
    let headers: serde_json::Map<String, Value> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), json!(v.to_str().unwrap_or(""))))
        .collect();
    const CAP: usize = 200_000;
    let mut bytes = resp.bytes().await.unwrap_or_default();
    let body_truncated = bytes.len() > CAP;
    if body_truncated {
        bytes.truncate(CAP);
    }
    Ok(json!({
        "status": status.as_u16(),
        "ok": status.is_success(),
        "headers": headers,
        "body": String::from_utf8_lossy(&bytes),
        "body_truncated": body_truncated,
    }))
}

// ---------------------------------------------------------------------------
// Exec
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
    let (stdout, stdout_truncated) = truncate_chars(&stdout_full, TEXT_CAP);
    let (stderr, stderr_truncated) = truncate_chars(&stderr_full, TEXT_CAP);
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

fn truncate_chars(s: &str, max: usize) -> (String, bool) {
    if s.chars().count() <= max {
        (s.to_string(), false)
    } else {
        (s.chars().take(max).collect(), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_raw_shell_plain() {
        let req = parse_raw_shell("ls -la", &json!({})).unwrap();
        assert_eq!(req.command, "ls -la");
        assert_eq!(req.timeout_secs, 300);
        assert!(req.env.is_empty());
    }

    #[test]
    fn parse_raw_shell_strips_dollar_prefix() {
        let req = parse_raw_shell("$ echo hi", &json!({})).unwrap();
        assert_eq!(req.command, "echo hi");
        let req = parse_raw_shell("! echo hi", &json!({})).unwrap();
        assert_eq!(req.command, "echo hi");
    }

    #[test]
    fn parse_raw_shell_strips_shell_prefix_case_insensitive() {
        let req = parse_raw_shell("shell: pwd", &json!({})).unwrap();
        assert_eq!(req.command, "pwd");
        let req = parse_raw_shell("SHELL: pwd", &json!({})).unwrap();
        assert_eq!(req.command, "pwd");
    }

    #[test]
    fn parse_raw_shell_empty_rejected() {
        assert!(parse_raw_shell("$ ", &json!({})).is_err());
        assert!(parse_raw_shell("   ", &json!({})).is_err());
    }

    #[test]
    fn parse_raw_shell_config_cwd_as_default() {
        let req = parse_raw_shell("pwd", &json!({"cwd": "/tmp"})).unwrap();
        assert_eq!(req.cwd, PathBuf::from("/tmp"));
    }

    #[test]
    fn parse_json_exec() {
        let req = parse_request(
            r#"{"op":"exec","command":"ls -la","cwd":"/tmp","timeout_secs":10,"env":{"A":"1"}}"#,
            &json!({}),
        )
        .unwrap();
        match req {
            RootRequest::Exec(e) => {
                assert_eq!(e.command, "ls -la");
                assert_eq!(e.cwd, PathBuf::from("/tmp"));
                assert_eq!(e.timeout_secs, 10);
                assert_eq!(e.env, vec![("A".to_string(), "1".to_string())]);
            }
            other => panic!("expected exec, got {other:?}"),
        }
    }

    #[test]
    fn parse_json_command_without_op_is_exec() {
        let req = parse_request(r#"{"command":"pwd"}"#, &json!({})).unwrap();
        assert!(matches!(req, RootRequest::Exec(e) if e.command == "pwd"));
    }

    #[test]
    fn parse_json_ops() {
        assert!(matches!(
            parse_request(r#"{"op":"read","path":"/etc/hosts"}"#, &json!({})).unwrap(),
            RootRequest::Op(op, _) if op == "read"
        ));
        assert!(matches!(
            parse_request(r#"{"op":"WRITE","path":"/tmp/x","content":"hi"}"#, &json!({})).unwrap(),
            RootRequest::Op(op, _) if op == "write"
        ));
        assert!(matches!(
            parse_request(r#"{"op":"list","path":"/tmp","recursive":true}"#, &json!({})).unwrap(),
            RootRequest::Op(op, _) if op == "list"
        ));
        assert!(matches!(
            parse_request(r#"{"op":"Env"}"#, &json!({})).unwrap(),
            RootRequest::Op(op, _) if op == "env"
        ));
    }

    #[test]
    fn parse_json_missing_op_without_command_rejected() {
        assert!(parse_request(r#"{"path":"/tmp"}"#, &json!({})).is_err());
    }

    #[test]
    fn parse_json_unknown_op_is_deferred_to_execution() {
        // Unknown ops parse fine; execute_op rejects them with "unknown root op: ...".
        let req = parse_request(r#"{"op":"destroy","path":"/"}"#, &json!({})).unwrap();
        match req {
            RootRequest::Op(op, _) => assert_eq!(op, "destroy"),
            other => panic!("expected op request, got {other:?}"),
        }
    }

    #[test]
    fn chmod_mode_parsing() {
        assert_eq!(parse_mode(&json!("755")).unwrap(), 0o755);
        assert_eq!(parse_mode(&json!("644")).unwrap(), 0o644);
        // Numeric mode is a plain integer: 493 == 0o755.
        assert_eq!(parse_mode(&json!(493)).unwrap(), 493);
        assert!(parse_mode(&json!("abc")).is_err());
        assert!(parse_mode(&json!(true)).is_err());
    }

    #[test]
    fn expand_tilde_uses_home() {
        let home = std::env::var("HOME").unwrap();
        let p = expand_tilde("~/x");
        assert!(p.starts_with(&home));
        assert_eq!(p, PathBuf::from(&home).join("x"));
        assert_eq!(expand_tilde("~"), PathBuf::from(home));
    }

    #[test]
    fn expand_tilde_passes_other_paths_through() {
        assert_eq!(expand_tilde("a/b"), PathBuf::from("a/b"));
        assert_eq!(expand_tilde("/tmp/x"), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn truncate_chars_caps_by_chars() {
        let (s, t) = truncate_chars("héllo", 3);
        assert_eq!(s, "hél");
        assert!(t);
        let (s, t) = truncate_chars("abc", 3);
        assert_eq!(s, "abc");
        assert!(!t);
    }

    #[test]
    fn llm_chat_url_appends_v1_by_default() {
        assert_eq!(
            llm_chat_url("http://127.0.0.1:3425"),
            "http://127.0.0.1:3425/v1/chat/completions"
        );
    }

    #[test]
    fn llm_chat_url_respects_existing_v1_suffix() {
        assert_eq!(llm_chat_url("http://x/v1/"), "http://x/v1/chat/completions");
        assert_eq!(llm_chat_url("http://x/v1"), "http://x/v1/chat/completions");
    }
}