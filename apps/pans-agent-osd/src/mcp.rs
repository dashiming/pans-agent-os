use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::events::append_event;
use crate::state::AppState;

/// Built-in policy for kernel-managed tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Allow,
    RequireApproval,
    Deny,
}

pub fn evaluate(tool: &str, args: &Value) -> Policy {
    match tool {
        "workspace_list" | "workspace_read" | "workspace_search" => Policy::Allow,
        "code_list" | "code_read" | "code_search" => Policy::Allow,
        "memory_search" | "memory_write" | "memory_recall" => Policy::Allow,
        "workspace_write" => {
            // Writes are always gated; the caller must pass through the approval center.
            let _ = args;
            Policy::RequireApproval
        }
        "shell_exec" => Policy::Deny,
        _ => Policy::Deny,
    }
}

pub fn tools_spec() -> Value {
    json!([
        {
            "name": "workspace_list",
            "description": "List files in the kernel-managed workspace",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Sub-directory relative to workspace root"}}
            }
        },
        {
            "name": "workspace_read",
            "description": "Read a UTF-8 text file from the kernel workspace",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "max_bytes": {"type": "integer"}},
                "required": ["path"]
            }
        },
        {
            "name": "workspace_search",
            "description": "Search text files in the kernel workspace for a literal substring",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "path": {"type": "string"}},
                "required": ["query"]
            }
        },
        {
            "name": "workspace_write",
            "description": "Write a file inside the kernel workspace (requires human approval)",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                "required": ["path", "content"]
            }
        },
        {
            "name": "code_list",
            "description": "List files in the read-only Pans Agent OS source repo (secrets/runtime state excluded)",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Sub-path relative to repo root (e.g. apps/agent-osd/src)"}}
            }
        },
        {
            "name": "code_read",
            "description": "Read a source file from the read-only Pans Agent OS repo",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "max_bytes": {"type": "integer"}},
                "required": ["path"]
            }
        },
        {
            "name": "code_search",
            "description": "Literal substring search over the read-only Pans Agent OS repo source",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "path": {"type": "string"}},
                "required": ["query"]
            }
        },
        {
            "name": "memory_search",
            "description": "Semantic search over the kernel's long-term memories (pgvector cosine when embeddings are configured, otherwise full-text)",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}},
                "required": ["query"]
            }
        },
        {
            "name": "memory_write",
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
            "description": "Run a shell command on the host (disabled in Phase 1)",
            "inputSchema": {
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"]
            }
        }
    ])
}

fn workspace_root(state: &AppState) -> anyhow::Result<PathBuf> {
    let p = PathBuf::from(&state.cfg.workspace_dir);
    std::fs::create_dir_all(&p)?;
    Ok(std::fs::canonicalize(&p)?)
}

pub fn safe_join(root: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let rel_path = Path::new(rel);
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => bail!("path escapes workspace: {rel}"),
        }
    }
    let joined = root.join(rel_path);
    if !joined.starts_with(root) {
        bail!("path escapes workspace: {rel}");
    }
    Ok(joined)
}

const CODE_ALLOW_TOP: &[&str] = &[
    "apps", "migrations", "deploy", "scripts", "frontend", "docs", "README.md", "Cargo.toml", "Cargo.lock",
];

fn code_root(state: &AppState) -> anyhow::Result<PathBuf> {
    let p = PathBuf::from(&state.cfg.code_dir);
    let abs = if p.is_absolute() { p } else { std::env::current_dir()?.join(p) };
    Ok(std::fs::canonicalize(abs)?)
}

fn code_blocked_component(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target"
                | "node_modules"
                | "data"
                | "pi-agent"
                | "pi-sessions"
                | "hermes-home"
                | "embed-venv"
                | "embed-cache"
                | "auth.json"
                | "mcp.json"
                | "config.yaml"
                | "credentials"
        )
}

/// Validate a repo-relative path for the read-only code tools: no traversal, no hidden
/// files, no runtime/secret directories, and only the allow-listed top-level areas.
fn safe_code_join(root: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let rel = rel.trim();
    if rel.is_empty() || rel == "." {
        return Ok(root.to_path_buf());
    }
    let rel_path = Path::new(rel);
    let mut first: Option<String> = None;
    for comp in rel_path.components() {
        match comp {
            Component::Normal(os) => {
                let name = os.to_string_lossy().to_string();
                if code_blocked_component(&name) {
                    bail!("path is blocked: {rel}");
                }
                if first.is_none() {
                    first = Some(name);
                }
            }
            Component::CurDir => {}
            _ => bail!("path escapes repo: {rel}"),
        }
    }
    let first_name = first.ok_or_else(|| anyhow!("invalid path"))?;
    if !CODE_ALLOW_TOP.contains(&first_name.as_str()) {
        bail!("path is outside the allowed repo area: {rel}");
    }
    let joined = root.join(rel_path);
    if !joined.starts_with(root) {
        bail!("path escapes repo: {rel}");
    }
    if joined.exists() {
        let canon = std::fs::canonicalize(&joined)?;
        if !canon.starts_with(root) {
            bail!("path escapes repo: {rel}");
        }
    }
    Ok(joined)
}

fn walk_code(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth == 0 || out.len() >= 800 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if code_blocked_component(&name) {
            continue;
        }
        let path = entry.path();
        if let Ok(rel) = path.strip_prefix(root) {
            if path.is_dir() {
                out.push(format!("{}/", rel.display()));
                walk_code(root, &path, depth - 1, out);
            } else if let Some(s) = rel.to_str() {
                out.push(s.to_string());
            }
        }
    }
}

fn list_files(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth == 0 || out.len() >= 500 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if let Ok(rel) = path.strip_prefix(root) {
            if path.is_dir() {
                out.push(format!("{}/", rel.display()));
                list_files(root, &path, depth - 1, out);
            } else if let Some(name) = rel.to_str() {
                out.push(name.to_string());
            }
        }
    }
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
    let root = workspace_root(state)?;
    match tool {
        "workspace_list" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let dir = safe_join(&root, rel)?;
            let canonical = std::fs::canonicalize(&dir)?;
            if !canonical.starts_with(&root) {
                bail!("path escapes workspace");
            }
            let mut out = Vec::new();
            list_files(&root, &canonical, 5, &mut out);
            out.sort();
            Ok(json!({"files": out}))
        }
        "workspace_read" => {
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("path is required"))?;
            let max_bytes = args
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(262_144) as usize;
            let path = safe_join(&root, rel)?;
            let canonical = std::fs::canonicalize(&path)?;
            if !canonical.starts_with(&root) {
                bail!("path escapes workspace");
            }
            let bytes = std::fs::read(&canonical)?;
            let truncated = bytes.len() > max_bytes;
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(max_bytes)]).to_string();
            Ok(json!({"path": rel, "content": text, "truncated": truncated}))
        }
        "workspace_search" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("query is required"))?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let dir = safe_join(&root, rel)?;
            let canonical = std::fs::canonicalize(&dir)?;
            if !canonical.starts_with(&root) {
                bail!("path escapes workspace");
            }
            let mut files = Vec::new();
            list_files(&root, &canonical, 5, &mut files);
            let mut matches = Vec::new();
            for f in files {
                if f.ends_with('/') {
                    continue;
                }
                let p = root.join(&f);
                let Ok(bytes) = std::fs::read(&p) else { continue };
                if bytes.len() > 1_048_576 {
                    continue;
                }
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
        "code_list" => {
            let root = code_root(state)?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = safe_code_join(&root, rel)?;
            let mut out = Vec::new();
            if base.is_file() {
                out.push(rel.to_string());
            } else {
                walk_code(&root, &base, 6, &mut out);
            }
            out.sort();
            Ok(json!({"files": out}))
        }
        "code_read" => {
            let root = code_root(state)?;
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("path is required"))?;
            let max_bytes = args
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(262_144) as usize;
            let path = safe_code_join(&root, rel)?;
            if !path.is_file() {
                bail!("not a file: {rel}");
            }
            let canonical = std::fs::canonicalize(&path)?;
            if !canonical.starts_with(&root) {
                bail!("path escapes repo");
            }
            let bytes = std::fs::read(&canonical)?;
            let truncated = bytes.len() > max_bytes;
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(max_bytes)]).to_string();
            Ok(json!({"path": rel, "content": text, "truncated": truncated}))
        }
        "code_search" => {
            let root = code_root(state)?;
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("query is required"))?;
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = safe_code_join(&root, rel)?;
            let mut files = Vec::new();
            if base.is_file() {
                if let Some(rel) = base.strip_prefix(&root).ok().and_then(|p| p.to_str()) {
                    files.push(rel.to_string());
                }
            } else {
                walk_code(&root, &base, 6, &mut files);
            }
            let mut matches = Vec::new();
            for f in files {
                if f.ends_with('/') {
                    continue;
                }
                let p = root.join(&f);
                let Ok(bytes) = std::fs::read(&p) else { continue };
                if bytes.len() > 1_048_576 {
                    continue;
                }
                let text = String::from_utf8_lossy(&bytes);
                for (i, line) in text.lines().enumerate() {
                    if line.contains(query) {
                        matches.push(json!({
                            "path": f,
                            "line": i + 1,
                            "text": line.chars().take(300).collect::<String>()
                        }));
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
    let root = workspace_root(state)?;
    let path = safe_join(&root, rel)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, content.as_bytes())?;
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
                "Kernel-managed tools. workspace_write requires human approval; shell_exec is denied.",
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
