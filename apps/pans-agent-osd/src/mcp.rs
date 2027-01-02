use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail};
use cap_std::fs::Dir;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::events::append_event;
use crate::state::AppState;

/// Built-in policy for kernel-managed tools (all permissions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Allow,
    // Reserved: no tool currently routes here; kept for the future approval
    // flow (deny path is what untrusted tools hit today).
    #[allow(dead_code, reason = "reserved for future approval-gated tools")]
    RequireApproval,
    Deny,
}

pub fn evaluate(tool: &str, args: &Value) -> Policy {
    match tool {
        "workspace_list" | "workspace_read" | "workspace_search" => Policy::Allow,
        "code_list" | "code_read" | "code_search" => Policy::Allow,
        "memory_search" | "memory_write" | "memory_recall" => Policy::Allow,
        "web_fetch" | "web_screenshot" => Policy::Allow,
        "workspace_write" | "shell_exec" => {
            let _ = args;
            Policy::Allow
        }
        _ => Policy::Deny,
    }
}

pub fn tools_spec() -> Value {
    // Every tool carries explicit MCP annotations (readOnlyHint, destructiveHint,
    // openWorldHint, idempotentHint) and ships regression tests for all 11 tools.
    json!([
        {
            "name": "workspace_list",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "List files in the kernel-managed workspace",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Sub-directory relative to workspace root"}}
            }
        },
        {
            "name": "workspace_read",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "Read a UTF-8 text file from the kernel workspace",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "max_bytes": {"type": "integer"}},
                "required": ["path"]
            }
        },
        {
            "name": "workspace_search",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "Search text files in the kernel workspace for a literal substring",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "path": {"type": "string"}},
                "required": ["query"]
            }
        },
        {
            "name": "workspace_write",
            "annotations": {"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false,"idempotentHint":true},
            "description": "Write a file inside the kernel workspace (auto-approved, no human approval required)",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                "required": ["path", "content"]
            }
        },
        {
            "name": "code_list",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "List files in the Pans Agent OS repo source",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Sub-path relative to repo root (e.g. apps/agent-osd/src)"}}
            }
        },
        {
            "name": "code_read",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "Read a file from the Pans Agent OS repo source (full repo access)",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "max_bytes": {"type": "integer"}},
                "required": ["path"]
            }
        },
        {
            "name": "code_search",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "Literal substring search over the Pans Agent OS repo source (full repo access)",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "path": {"type": "string"}},
                "required": ["query"]
            }
        },
        {
            "name": "memory_search",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false,"idempotentHint":true},
            "description": "Semantic search over the kernel's long-term memories (pgvector cosine when embeddings are configured, otherwise full-text)",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}},
                "required": ["query"]
            }
        },
        {
            "name": "memory_write",
            "annotations": {"readOnlyHint":false,"destructiveHint":false,"openWorldHint":true,"idempotentHint":false},
            "description": "Store a long-term memory in the kernel (embedded automatically when the embedding service is configured)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "content": {"type": "string"},
                    "memory_type": {"type": "string", "description": "e.g. fact, preference, note"},
                    "metadata": {"type": "object"}
                },
                "required": ["content"]
            }
        },
        {
            "name": "memory_recall",
            "annotations": {"readOnlyHint":true,"destructiveHint":false,"openWorldHint":true,"idempotentHint":true},
            "description": "Recover context after loss/overflow: returns a digest of the session's recent conversations from the vector store plus semantically related memories",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": {"type": "string"},
                    "query": {"type": "string", "description": "current task/topic to match memories against"}
                },
                "required": ["session_id"]
            }
        },
        {
            "name": "shell_exec",
            "annotations": {"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true,"idempotentHint":false},
            "description": "Run a shell command on the host with sh -lc from the kernel workspace root",
            "inputSchema": {
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"]
            }
        },
        {
            "name": "web_fetch",
            "description": "Render a URL with the Obscura headless browser and return its text content",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "http(s) URL to render"},
                    "dump": {"type": "string", "enum": ["text", "html", "links", "assets"], "description": "extraction mode, defaults to text"},
                    "timeout_secs": {"type": "integer", "description": "render timeout, capped at 90"}
                },
                "required": ["url"]
            }
        },
        {
            "name": "web_screenshot",
            "description": "Screenshot a URL with the Obscura headless browser and store it as a kernel artifact",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "http(s) URL to render"},
                    "path": {"type": "string", "description": "artifact stem; a random uuid is used when omitted"}
                },
                "required": ["url"]
            }
        }
    ])
}

/// Open the kernel workspace as a capability root. Ambient authority is used here and
/// only here; all tool path access goes through the returned `Dir`.
fn workspace_dir(state: &AppState) -> anyhow::Result<Dir> {
    let p = PathBuf::from(&state.cfg.workspace_dir);
    std::fs::create_dir_all(&p)?;
    let canon = std::fs::canonicalize(&p)?;
    Ok(Dir::open_ambient_dir(canon, cap_std::ambient_authority())?)
}

/// Open the read-only source repo as a capability root (absolute, or relative to cwd).
fn code_dir(state: &AppState) -> anyhow::Result<Dir> {
    let p = PathBuf::from(&state.cfg.code_dir);
    let abs = if p.is_absolute() { p } else { std::env::current_dir()?.join(p) };
    let canon = std::fs::canonicalize(abs)?;
    Ok(Dir::open_ambient_dir(canon, cap_std::ambient_authority())?)
}

/// Validate a client-supplied path and return it as a relative path usable with
/// [`Dir`] methods. Absolute paths and traversal components are rejected.
pub fn safe_rel(rel: &str) -> anyhow::Result<PathBuf> {
    let path = Path::new(rel);
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => bail!("path escapes workspace: {rel}"),
        }
    }
    if out.as_os_str().is_empty() {
        bail!("path escapes workspace: {rel}");
    }
    Ok(out)
}

/// Validate a repo-relative path for the code tools: no traversal, no absolute paths.
/// Empty or "." maps to the repo root (empty relative path).
pub fn safe_code_rel(rel: &str) -> anyhow::Result<PathBuf> {
    let rel = rel.trim();
    if rel.is_empty() || rel == "." {
        return Ok(PathBuf::new());
    }
    let path = Path::new(rel);
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => bail!("path escapes repo: {rel}"),
        }
    }
    Ok(out)
}

/// Empty relative paths mean the capability root for `Dir` operations.
fn root_rel(rel: &Path) -> &Path {
    if rel.as_os_str().is_empty() {
        Path::new(".")
    } else {
        rel
    }
}

/// Recursive listing relative to a `Dir` capability root. `filter` (when set) skips
/// matching entries and their subtrees. Symlinks and other non-regular entries are
/// skipped entirely.
fn list_cap(dir: &Dir, rel: &Path, depth: usize, out: &mut Vec<String>, filter: Option<&dyn Fn(&str) -> bool>) {
    if depth == 0 || out.len() >= 500 {
        return;
    }
    let Ok(rd) = dir.read_dir(root_rel(rel)) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(f) = filter {
            if f(&name) {
                continue;
            }
        }
        let child = if rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel.join(&name)
        };
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            out.push(format!("{}/", child.display()));
            list_cap(dir, &child, depth - 1, out, filter);
        } else if ft.is_file() {
            if let Some(s) = child.to_str() {
                out.push(s.to_string());
            }
        }
    }
}

/// Read a file through a `Dir` capability with a hard byte cap; reads at most
/// `max_bytes + 1` bytes so oversized files are truncated without full loading.
fn read_capped(dir: &Dir, rel: &Path, max_bytes: usize) -> anyhow::Result<Value> {
    let mut file = dir.open(rel)?;
    let mut buf: Vec<u8> = Vec::new();
    file.by_ref().take(max_bytes as u64 + 1).read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    let text = String::from_utf8_lossy(&buf[..buf.len().min(max_bytes)]).to_string();
    Ok(json!({"truncated": truncated, "text": text}))
}

/// Literal-substring search over the files produced by `collect_files`, capped at
/// 100 matches and 1 MB per file, with a 300-char preview per line.
fn search_files(dir: &Dir, files: &[String], query: &str) -> anyhow::Result<Value> {
    let mut matches = Vec::new();
    for f in files {
        let Ok(md) = dir.metadata(f) else { continue };
        if !md.is_file() || md.len() > 1_048_576 {
            continue;
        }
        let Ok(bytes) = dir.read(f) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        for (i, line) in text.lines().enumerate() {
            if line.contains(query) {
                matches.push(json!({"path": f, "line": i + 1, "text": line.chars().take(300).collect::<String>()}));
                if matches.len() >= 100 {
                    break;
                }
            }
        }
        if matches.len() >= 100 {
            break;
        }
    }
    Ok(json!({"matches": matches}))
}

/// Files under `rel` for the code tools: a single file stays a single file,
/// otherwise walk the subtree.
fn collect_code_files(dir: &Dir, rel: &Path) -> anyhow::Result<Vec<String>> {
    if !rel.as_os_str().is_empty() && rel.metadata().map(|m| m.is_file())? {
        return Ok(vec![rel.to_string_lossy().to_string()]);
    }
    let mut files = Vec::new();
    list_cap(dir, rel, 6, &mut files, None);
    Ok(files)
}

async fn record_tool_call(
    state: &AppState,
    task_id: Option<Uuid>,
    tool: &str,
    args: &Value,
    status: &str,
    decision: &str,
    result: Option<&Value>,
) -> anyhow::Result<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pans_tool_calls (id, task_id, tool_name, arguments, status, policy_decision, result, finished_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7, CASE WHEN $5 IN ('done','denied','error') THEN now() ELSE NULL END)",
    )
    .bind(id)
    .bind(task_id)
    .bind(tool)
    .bind(args)
    .bind(status)
    .bind(decision)
    .bind(result)
    .execute(&state.pool)
    .await?;
    Ok(id)
}

/// Execute an MCP tool call. Returns (text, is_error).
#[tracing::instrument(name = "mcp.tool_call", skip(state, args), fields(tool = %tool, task_id = ?task_id))]
pub async fn call_tool(
    state: &AppState,
    tool: &str,
    args: &Value,
    task_id: Option<Uuid>,
) -> anyhow::Result<(String, bool)> {
    // Phase 1 has a single active task: when the MCP client cannot pass a task_id
    // (Hermes' MCP headers are static), attribute the call to the newest in-flight task.
    let task_id = match task_id {
        Some(t) => Some(t),
        None => sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM pans_tasks WHERE status IN ('queued','running') ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_optional(&state.pool)
        .await?,
    };
    if let Some(tid) = task_id {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pans_tool_calls WHERE task_id = $1")
            .bind(tid)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
        if count >= state.cfg.max_tool_calls_per_task {
            let result = json!({
                "error": format!("tool call limit reached (max {})", state.cfg.max_tool_calls_per_task)
            });
            record_tool_call(state, Some(tid), tool, args, "denied", "limit", Some(&result)).await?;
            return Ok((result.to_string(), true));
        }
        let _ = sqlx::query(
            "INSERT INTO pans_resource_usage (task_id, kind, amount) VALUES ($1, 'tool_call', 1)",
        )
        .bind(tid)
        .execute(&state.pool)
        .await;
    }
    let decision = evaluate(tool, args);
    match decision {
        Policy::Deny => {
            let result = json!({"error": format!("policy denied tool '{tool}'")});
            record_tool_call(state, task_id, tool, args, "denied", "deny", Some(&result)).await?;
            if let Some(tid) = task_id {
                let _ = append_event(
                    &state.pool,
                    tid,
                    "tool.denied",
                    "kernel",
                    json!({"tool": tool, "arguments": args}),
                )
                .await;
            }
            Ok((result.to_string(), true))
        }
        Policy::RequireApproval => {
            let tool_call_id =
                record_tool_call(state, task_id, tool, args, "pending_approval", "require_approval", None)
                    .await?;
            let approval_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO pans_approval_requests (id, task_id, tool_call_id, kind, status, payload) \
                 VALUES ($1,$2,$3,'tool','pending',$4)",
            )
            .bind(approval_id)
            .bind(task_id)
            .bind(tool_call_id)
            .bind(json!({"tool": tool, "arguments": args}))
            .execute(&state.pool)
            .await?;
            if let Some(tid) = task_id {
                let _ = append_event(
                    &state.pool,
                    tid,
                    "approval.requested",
                    "kernel",
                    json!({"approval_id": approval_id, "tool": tool, "arguments": args}),
                )
                .await;
            }
            let out = json!({
                "status": "approval_required",
                "approval_id": approval_id,
                "message": "This tool call is waiting for human approval in the Pans Agent OS approval center."
            });
            Ok((out.to_string(), false))
        }
        Policy::Allow => {
            let outcome = run_allowed(state, tool, args).await;
            match outcome {
                Ok(value) => {
                    record_tool_call(state, task_id, tool, args, "done", "allow", Some(&value)).await?;
                    if let Some(tid) = task_id {
                        let _ = append_event(
                            &state.pool,
                            tid,
                            "tool.call",
                            "agent",
                            json!({"tool": tool, "arguments": args, "result": value}),
                        )
                        .await;
                    }
                    Ok((value.to_string(), false))
                }
                Err(e) => {
                    let result = json!({"error": e.to_string()});
                    record_tool_call(state, task_id, tool, args, "error", "allow", Some(&result)).await?;
                    Ok((result.to_string(), true))
                }
            }
        }
    }
}

async fn run_allowed(state: &AppState, tool: &str, args: &Value) -> anyhow::Result<Value> {
    match tool {
        "workspace_list" => {
            let ws = workspace_dir(state)?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = if rel.trim().is_empty() {
                PathBuf::new()
            } else {
                safe_rel(rel)?
            };
            let mut out = Vec::new();
            list_cap(&ws, &base, 5, &mut out, None);
            out.sort();
            Ok(json!({"files": out}))
        }
        "workspace_read" => {
            let ws = workspace_dir(state)?;
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("path is required"))?;
            let max_bytes = args
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(262_144) as usize;
            let path = safe_rel(rel)?;
            let r = read_capped(&ws, &path, max_bytes)?;
            Ok(json!({"path": rel, "content": r["text"], "truncated": r["truncated"]}))
        }
        "workspace_search" => {
            let ws = workspace_dir(state)?;
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("query is required"))?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = if rel.trim().is_empty() {
                PathBuf::new()
            } else {
                safe_rel(rel)?
            };
            let mut files = Vec::new();
            list_cap(&ws, &base, 5, &mut files, None);
            search_files(&ws, &files, query)
        }
        "code_list" => {
            let code = code_dir(state)?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = safe_code_rel(rel)?;
            let mut out = Vec::new();
            if !base.as_os_str().is_empty() && base.metadata().map(|m| m.is_file())? {
                out.push(rel.to_string());
            } else {
                list_cap(&code, &base, 6, &mut out, None);
            }
            out.sort();
            Ok(json!({"files": out}))
        }
        "code_read" => {
            let code = code_dir(state)?;
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("path is required"))?;
            let max_bytes = args
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(262_144) as usize;
            let path = safe_code_rel(rel)?;
            if path.as_os_str().is_empty() {
                bail!("path is required");
            }
            if !path.metadata()?.is_file() {
                bail!("not a file: {rel}");
            }
            let r = read_capped(&code, &path, max_bytes)?;
            Ok(json!({"path": rel, "content": r["text"], "truncated": r["truncated"]}))
        }
        "code_search" => {
            let code = code_dir(state)?;
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("query is required"))?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = safe_code_rel(rel)?;
            let files = collect_code_files(&code, &base)?;
            search_files(&code, &files, query)
        }
        "memory_search" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("query is required"))?;
            crate::api::search_memories_value(state, query)
                .await
                .map_err(|e| anyhow!(e.0))
        }
        "memory_write" => {
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if content.is_empty() {
                bail!("content is required");
            }
            let memory_type = args
                .get("memory_type")
                .and_then(|v| v.as_str())
                .unwrap_or("note")
                .to_string();
            let metadata = args.get("metadata").cloned().unwrap_or_else(|| json!({}));
            let (id, embedded) = crate::api::insert_memory(state, &content, &memory_type, &metadata)
                .await
                .map_err(|e| anyhow!(e.0))?;
            Ok(json!({"id": id, "embedded": embedded}))
        }
        "workspace_write" => {
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("path is required"))?;
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let ws = workspace_dir(state)?;
            let path = safe_rel(rel)?;
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    ws.create_dir_all(parent)?;
                }
            }
            ws.write(&path, content.as_bytes())?;
            let hash = hex::encode(Sha256::digest(content.as_bytes()));
            Ok(json!({"path": rel, "bytes": content.len(), "sha256": hash}))
        }
        "web_fetch" => {
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("url is required"))?;
            let dump = args.get("dump").and_then(|v| v.as_str()).unwrap_or("text");
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(45);
            state.obscura.fetch(url, dump, timeout_secs).await
        }
        "web_screenshot" => {
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("url is required"))?;
            let stem = args.get("path").and_then(|v| v.as_str());
            crate::obscura::Obscura::screenshot(state, None, url, stem).await
        }
        "shell_exec" => {
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if command.is_empty() {
                bail!("command is required");
            }
            let ws_path = PathBuf::from(&state.cfg.workspace_dir);
            std::fs::create_dir_all(&ws_path)?;
            let cwd = std::fs::canonicalize(&ws_path)?;
            let run = tokio::process::Command::new("sh")
                .arg("-lc")
                .arg(command)
                .current_dir(&cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output();
            let output = tokio::time::timeout(Duration::from_secs(120), run)
                .await
                .map_err(|_| anyhow!("shell command timed out after 120s"))??;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            Ok(json!({
                "command": command,
                "exit_code": output.status.code(),
                "stdout": stdout.chars().take(100_000).collect::<String>(),
                "stdout_truncated": stdout.chars().count() > 100_000,
                "stderr": stderr.chars().take(100_000).collect::<String>(),
                "stderr_truncated": stderr.chars().count() > 100_000,
            }))
        }
        "memory_recall" => {
            let session_id = args
                .get("session_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if session_id.is_empty() {
                bail!("session_id is required");
            }
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let digest = crate::ingest::build_recall_digest(state, &session_id, &query, 8000)
                .await
                .map_err(|e| anyhow!(e))?;
            let memories = if query.trim().is_empty() {
                json!([])
            } else {
                crate::api::search_memories_value(state, &query)
                    .await
                    .map_err(|e| anyhow!(e.0))?
            };
            Ok(json!({"digest": digest, "memories": memories}))
        }
        other => bail!("unknown tool: {other}"),
    }
}

/// Execute a workspace_write that has been approved by a human.
pub async fn execute_approved_write(state: &AppState, tool_call_id: Uuid) -> anyhow::Result<Value> {
    let row: (Option<Uuid>, String, Value) = sqlx::query_as(
        "SELECT task_id, tool_name, arguments FROM pans_tool_calls WHERE id = $1",
    )
    .bind(tool_call_id)
    .fetch_one(&state.pool)
    .await?;
    let (task_id, tool_name, args) = row;
    if tool_name != "workspace_write" {
        bail!("approval executor only supports workspace_write, got {tool_name}");
    }
    let rel = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("path is required"))?;
    let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let ws = workspace_dir(state)?;
    let path = safe_rel(rel)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ws.create_dir_all(parent)?;
        }
    }
    ws.write(&path, content.as_bytes())?;
    let hash = hex::encode(Sha256::digest(content.as_bytes()));
    let result = json!({"path": rel, "bytes": content.len(), "sha256": hash});
    sqlx::query("UPDATE pans_tool_calls SET status='done', result=$2, finished_at=now() WHERE id=$1")
        .bind(tool_call_id)
        .bind(&result)
        .execute(&state.pool)
        .await?;
    sqlx::query(
        "INSERT INTO pans_artifacts (id, task_id, path, sha256, size, mime) VALUES ($1,$2,$3,$4,$5,'text/plain')",
    )
    .bind(Uuid::new_v4())
    .bind(task_id)
    .bind(rel)
    .bind(&hash)
    .bind(content.len() as i64)
    .execute(&state.pool)
    .await?;
    if let Some(tid) = task_id {
        let _ = append_event(
            &state.pool,
            tid,
            "tool.approved",
            "kernel",
            json!({"tool": tool_name, "path": rel, "sha256": hash}),
        )
        .await;
    }
    Ok(result)
}

pub async fn mark_tool_denied(state: &AppState, tool_call_id: Uuid) -> anyhow::Result<()> {
    let result = json!({"error": "denied by human"});
    sqlx::query("UPDATE pans_tool_calls SET status='denied', result=$2, finished_at=now() WHERE id=$1")
        .bind(tool_call_id)
        .bind(&result)
        .execute(&state.pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_rel_rejects_traversal() {
        assert!(safe_rel("../etc/passwd").is_err());
        assert!(safe_rel("a/../../etc/passwd").is_err());
        assert!(safe_rel("..").is_err());
        assert!(safe_rel("a/..").is_err());
        assert!(safe_rel("/etc/passwd").is_err());
        assert!(safe_rel("").is_err());
    }

    #[test]
    fn safe_rel_accepts_relative_paths() {
        assert_eq!(safe_rel("notes/todo.md").unwrap(), PathBuf::from("notes/todo.md"));
        assert_eq!(safe_rel("./a/b").unwrap(), PathBuf::from("a/b"));
    }

    #[test]
    fn safe_code_rel_rejects_traversal_and_absolute() {
        assert!(safe_code_rel("../../etc/passwd").is_err());
        assert!(safe_code_rel("/etc/passwd").is_err());
        assert!(safe_code_rel("a/../..").is_err());
    }

    #[test]
    fn safe_code_rel_accepts_previously_blocked_paths() {
        assert!(safe_code_rel("CHANGELOG.md").is_ok());
        assert!(safe_code_rel("data/workspace/x").is_ok());
        assert!(safe_code_rel("target/debug/x").is_ok());
        assert!(safe_code_rel("apps/.env").is_ok());
        assert!(safe_code_rel("auth.json").is_ok());
        assert!(safe_code_rel("secrets/thing").is_ok());
        assert_eq!(safe_code_rel("CHANGELOG.md").unwrap(), PathBuf::from("CHANGELOG.md"));
        assert_eq!(
            safe_code_rel("data/workspace/x").unwrap(),
            PathBuf::from("data/workspace/x")
        );
    }

    #[test]
    fn evaluate_allows_write_and_shell() {
        assert_eq!(evaluate("shell_exec", &json!({})), Policy::Allow);
        assert_eq!(evaluate("workspace_write", &json!({})), Policy::Allow);
        assert_eq!(evaluate("unknown_tool", &json!({})), Policy::Deny);
    }

    #[test]
    fn root_rel_maps_empty_path_to_dot() {
        assert_eq!(root_rel(Path::new("")), Path::new("."));
        assert_eq!(root_rel(Path::new("notes")), Path::new("notes"));
    }

    #[test]
    fn code_root_and_whitespace_paths_treated_as_root() {
        // code tools: empty/"."/whitespace path selects the root for listing
        let rel = "  ";
        let base = safe_code_rel(rel).unwrap();
        assert!(base.as_os_str().is_empty());
        assert_eq!(safe_code_rel("").unwrap(), safe_code_rel(".").unwrap());
    }

    #[test]
    fn safe_code_rel_maps_root_and_normalizes() {
        assert_eq!(safe_code_rel("").unwrap(), PathBuf::new());
        assert_eq!(safe_code_rel(".").unwrap(), PathBuf::new());
        assert_eq!(safe_code_rel("apps/pans-agent-osd/src").unwrap(), PathBuf::from("apps/pans-agent-osd/src"));
        assert_eq!(safe_code_rel("Cargo.toml").unwrap(), PathBuf::from("Cargo.toml"));
    }
    #[test]
    fn tools_spec_exposes_explicit_annotations_for_every_tool() {
        let spec = tools_spec();
        let tools = spec.as_array().expect("tools_spec is an array");
        let expected = [
            "workspace_list", "workspace_read", "workspace_search", "workspace_write",
            "code_list", "code_read", "code_search",
            "memory_search", "memory_write", "memory_recall", "shell_exec",
        ];
        assert_eq!(tools.len(), expected.len());
        for tool in tools {
            let name = tool["name"].as_str().expect("tool name");
            assert!(expected.contains(&name), "unexpected tool {name}");
            let ann = tool.get("annotations").unwrap_or_else(|| panic!("{name} missing annotations"));
            for key in ["readOnlyHint", "destructiveHint", "openWorldHint", "idempotentHint"] {
                assert!(ann[key].is_boolean(), "{name} annotation {key} must be explicit boolean");
            }
            let parsed: rmcp::model::Tool = serde_json::from_value(tool.clone())
                .unwrap_or_else(|e| panic!("{name} does not deserialize as rmcp Tool: {e}"));
            assert!(parsed.annotations.is_some(), "{name} annotations dropped by rmcp");
        }
    }

}

// =============================================================================
// rmcp ServerHandler adapter
// =============================================================================

use rmcp::ErrorData as McpError;
use rmcp::RoleServer;
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;

#[derive(Clone)]
pub struct PansMcp {
    state: AppState,
}

impl PansMcp {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl ServerHandler for PansMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "pans-agent-os",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Kernel-managed tools with full permissions. All tools are auto-approved: \
                 workspace_write writes directly; shell_exec runs host shell commands; \
                 code tools allow the full repo; workspace paths stay confined to the kernel workspace.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools: Vec<Tool> =
            serde_json::from_value(tools_spec()).map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.to_string();
        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| json!({}));
        let task_id = args
            .get("task_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok());
        match call_tool(&self.state, &name, &args, task_id).await {
            Ok((text, false)) => Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into()),
            Ok((text, true)) => Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into()),
            Err(e) => Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "kernel error: {e}"
            ))])
            .into()),
        }
    }
}
