# Changelog

All notable changes to Pans Agent OS are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **Separate Dashboard and Console tabs** in the SvelteKit console; Dashboard shows stats, connected
  agents, recent tasks and health, Console owns the operational views.
- **Agent coordination map** in Console: big-icon agent cards with drag positions (persisted in
  localStorage), SVG directed links stored in `pans_agent_links`; each node has left (input) / right
  (output) round ports; click a node/port to pull out a dashed rubber-band line and click a target to
  connect (Esc / empty click cancels); dragging onto another agent also connects; drop on empty space
  repositions; click a link line to cancel (wide hit area, red hover; chip `×` still works).
- **Links API**: `GET/POST /pans/api/links`, `DELETE /pans/api/links/{id}`, `agent_links` in `/stats`.
- **Chat dispatch chips**: `分派给` agent selector above the chat composer; downstream link hint;
  sending a message dispatches the task to the selected agent; a red `■ 停止` button appears next to
  `发送` while a task is active in the chat and cancels it (`POST /pans/api/tasks/{id}/cancel`).
- **Session history**: `GET /pans/api/sessions` aggregates chat sessions from `pans_tasks`; the chat
  footer gains a session dropdown (title/task count/last activity) so `＋ 新会话` keeps previous
  conversations accessible and lets you switch back; existing sessions are recovered from the DB.
- **herdr adapter (`kind=herdr`)**: dispatch tasks to the herdr terminal-agent fleet
  (`agent prompt`), poll `agent get`, read output (`agent read`), cancel with `ctrl+c`, mirror blocked
  prompts into the kernel approval center (approve → `enter`, deny → `esc`); Mac fleet registered as
  `herdr-pi` / `herdr-codex` / `herdr-claude`. Env: `HERDR_BIN`.
- **Model adapter (大模型 tab)**: LAN scan for OpenAI-compatible `/v1/models` / Ollama model servers
  (`POST /pans/api/models/scan`, local `/24` + `MODEL_SCAN_HOSTS` + `MODEL_SCAN_PORTS`), registry in
  `pans_model_endpoints` with online/offline status, latency, model ids + context length,
  server-reported active requests (`/metrics`, `/slots`) and active kernel task counts; manual
  endpoint add/remove and refresh; assign any known model to any agent
  (`POST /pans/api/agents/{id}/model`). `pi` agents get the model injected per task via a generated
  `pans-<endpoint>` provider in `pi-agent/models.json` (`--provider/--model`); `hermes`/`herdr`
  assignments are recorded for orchestration/stats.
- **Model machine labels & live call details**: `pans_agent_profiles.host` (`PANS_NODE_NAME`: `Mac M5`,
  `DGX Spark`) shown on map cards, Dashboard, Agent Manager and model-assignment rows;
  machine labels are also auto-detected for model endpoints (local IP → node name, Tailscale peer
  hostname incl. `CurAddr` LAN IP with `spark`→`DGX Spark` normalization, reverse DNS fallback,
  `MODEL_MACHINE_LABELS` override) and remain editable via `PATCH /pans/api/models/endpoints/{id}`
  (UI “标注机器”); new “正在调用（实时）” panel in 大模型 tab lists machine + address, model, agent@host,
  status and prompt for every active kernel task calling a model, plus server-reported active
  requests for external callers.
- **Dashboard all-chart redesign + multi-host memory monitor**: new `hosts.rs` samples local memory
  (macOS sysctl/vm_stat; Linux /proc/meminfo) and remote hosts via SSH (`HOST_MONITORS=Name=user@host`)
  every 3s into a 300-point ring; `GET /pans/api/hosts/memory` exposes current used/total/swap and
  history; Dashboard now renders SVG-only charts: per-host memory ring + history area chart,
  task-status donut, agent-status donut + agent tiles, key-metric bars, model-service donut/bars,
  recent-tasks-by-agent bars and health rings.
- **Still Agent core (upstream herdr integration)**: rebranded and manages the latest upstream
  herdr release as `Still Agent` core binary (`<CODE_DIR>/bin/still-agent-core`, `STILL_AGENT_BIN`);
  `kind=session` dispatch/read/state/approval now uses the Still Agent core; removed the earlier
  self-built PTY "Still Server" engine and its `/api/still/sessions` API/table; Console adds a
  **Still Agent 核心** panel (`GET /pans/api/still`, `POST /pans/api/still/check`,
  `POST /pans/api/still/update`) with check/update buttons that fetch `https://herdr.dev/latest.json`,
  verify sha256, validate `--version`, and atomically replace the core (keeping `.prev`) without
  interrupting running sessions. Agents renamed to `Pi/Codex/Claude（Still Agent）`.
- **Still Agent / Agent CRUD** (原「常驻会话」)：新增一等 `kind=session`（UI 显示「常驻会话」，config `{agent, session?, cwd?, harness?}`，旧 `herdr` 兼容）；Agent Manager 支持添加（下拉含 `常驻会话` 选项及终端 Agent/session/cwd 字段）、内联编辑（名称/kind/config/workspace/session_key/启用）、停用/启用、删除；`DELETE /pans/api/agents/{id}` 在有活跃任务时 409 拒绝，有历史任务时软删除（`deleted_at` + 隐藏 + 断开连线），无任务时硬删除；迁移 0008 把旧 `herdr-pi/codex/claude` 改为 `pi-session/codex-session/claude-session`（kind=session，任务历史与连线保留）。
- **Agent runtime state**: `status` (idle/working/blocked/error), `current_task_id`, `last_heartbeat`,
  `workspace`, `session_key`; live status pills on map/Dashboard/Agent Manager, animated map edges
  (flowing blue when upstream is working, amber when blocked).
- **Automatic chained dispatch**: completed tasks fan out along outgoing `pans_agent_links` into
  normal downstream tasks (`parent_task_id`, `chain_depth`, `source_link_id`) with upstream result and
  label in the prompt; background dispatcher honors `MAX_ACTIVE_TASKS`; `MAX_CHAIN_DEPTH` bounds
  cycles; `chain.spawned` audit events.

### Research

- Surveyed the local **herdr** agent-fleet mechanism (0.9.5, fleet `pi/codex/claude`, CLI
  `agent list/prompt/read/send-keys`) and implemented it as the `kind=herdr` adapter; documented in
  `docs/ARCHITECTURE.md` §5.2 / §6.

## [0.1.0] — 2026-12-23

**Phase 1: single-node Pans Agent OS kernel.** A Rust control plane that owns tasks, tool policy,
approvals, memory, and audit; agents run as untrusted executors behind one adapter interface.

### Added

- **Kernel (`pans-agent-osd`)** — Rust (Axum + Tokio + SQLx) single process with PostgreSQL 17 + pgvector.
  - Task lifecycle: create / list / inspect / cancel, append-only `pans_task_events` with per-task `seq`,
    crash recovery marks in-flight tasks `interrupted` without replaying side effects.
  - REST API with Bearer auth: `/pans/api/agents`, `/pans/api/tasks`, `/pans/api/tasks/{id}/events`, `/pans/api/tasks/{id}/cancel`,
    `/pans/api/approvals`, `/pans/api/approvals/{id}/decide`, `/pans/api/memories`, `/pans/api/memories/search`, `/pans/api/artifacts`, `/pans/api/stats`.
  - Agent management: register (`POST /pans/api/agents`) and enable/disable (`PATCH /pans/api/agents/{id}`).
  - Resource controls: `MAX_ACTIVE_TASKS` (429 above cap), `TASK_TIMEOUT_SECS` (wall-clock timeout),
    `MAX_TOOL_CALLS_PER_TASK`; usage recorded in `pans_resource_usage`.
- **MCP tool gateway** (`POST /pans/mcp`, JSON-RPC, Bearer token) — 10 tools:
  - `workspace_list` / `workspace_read` / `workspace_search` (allow, `WORKSPACE_DIR` sandbox)
  - `workspace_write` (requires human approval; executes after approval, records sha256 artifact)
  - `code_list` / `code_read` / `code_search` (read-only repo view behind a top-level allowlist + blocked components)
  - `memory_search` / `memory_write` (pgvector cosine, fallback FTS + ILIKE)
  - `shell_exec` (denied by policy)
  - Every call is audited in `pans_tool_calls` + `pans_task_events`.
- **Agent adapters**
  - `echo` — native test agent.
  - `hermes` — HTTP adapter over Hermes API Server (`POST /v1/runs` + polling, `/stop`, `/approval`),
    designed for an isolated Hermes profile that can only see the kernel MCP tools.
  - `pi` — subprocess adapter over `pi --mode rpc` JSONL; isolated `--agent-dir`, `--no-builtin-tools`,
    optional `--session-id` multi-turn sessions; abort on cancel.
- **Memory & embeddings** — `memories.embedding vector` (pgvector), embedding service
  (`deploy/embed-server.py` + `pans-agent-embed.service`) running `Qwen/Qwen3-Embedding-0.6B-Q`
  on CPU/ONNX (1024-dim, ~1.46 GB RSS), startup backfill for unembedded rows.
- **Console** — SvelteKit (Svelte 5, adapter-static) served by the kernel:
  Chat dialog (multi-turn via `session_id`, live tool activity), Dashboard, Agent Manager,
  Task list + Inspector with live event timeline, Approval Center, Artifacts, Memory search.
- **Deployment** — Docker Compose (pgvector/pgvector:pg17), systemd units for kernel and embedding
  service, Pi install script + host setup scripts, `docs/ARCHITECTURE.md` with the access-control
  whitelist design and MCP permission matrix.

### Known limitations (Phase 1)

- Single-node, single active task at a time by default; no Redis / S3 / multi-tenant RBAC.
- pgvector exact scan (no HNSW/IVF index yet); no Qdrant or other vector DB.
- Chat is task-based polling (1.5 s) rather than token streaming over WebSocket.
- `workspace_search` / `code_search` are literal substring searches; semantic search covers `pans_memories` only.
- No chunked RAG pipeline over workspace documents.
