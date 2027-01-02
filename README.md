# Pans Agent OS — Phase 1 (single-node kernel)

[![M8ven Verified](https://m8ven.ai/badge/mcp/dashiming/pans-agent-os?variant=verified)](https://m8ven.ai/mcp/dashiming/pans-agent-os?s=readme)

**v0.1.0** · [Architecture](docs/ARCHITECTURE.md) · [运维经验](docs/EXPERIENCE.md) · [Changelog](CHANGELOG.md) · [Security](SECURITY.md) · [License](LICENSE)

Local-first Rust control plane for running untrusted AI agents safely: task execution runs in an
isolated, lease-backed worker process, and every shell/file/memory action goes through the
kernel's audited MCP tool gateway with approval policy and PostgreSQL audit trails. The kernel
also manages agents, tool policy, memory, and a SvelteKit console (chat dialog + control room),
with Hermes, Pi, and native Echo adapters plus a CPU embedding service (Qwen3-Embedding-0.6B)
for semantic memory search on pgvector.

Full design (access-control whitelists, MCP permission matrix, chat mechanism, data model, adapters,
embedding): [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Screenshots

Chat dialog — one message per task, multi-turn via `session_id`, live tool activity, agent dispatch chips:

![Pans Agent OS chat dialog](docs/assets/console-chat.png)

Dashboard — separate overview tab with stats, connected agents, recent tasks and health:

![Pans Agent OS dashboard](docs/assets/console-dashboard.png)

Console — Agent coordination map with big icons and links, plus Agent Manager, tasks, approvals, memory:

![Pans Agent OS agent map](docs/assets/console-map.png)

Model adapter — LAN-discovered LLM endpoints/models, active calls, and model assignment per agent:

![Pans Agent OS model adapter](docs/assets/models-tab.png)

## Feature overview

- **Kernel**: Axum + Tokio + SQLx, PostgreSQL 17 + pgvector; 8 core tables; append-only `pans_task_events`;
  restart recovery marks in-flight tasks `interrupted` without replaying side effects.
- **Agents**: `echo` (native), `hermes` (HTTP `/v1/runs`), `pi` (JSONL RPC subprocess). Add a second
  agent without touching the kernel; register/disable agents at runtime via `/pans/api/agents`.
- **MCP tool gateway** (`POST /pans/mcp`): `workspace_list/read/search/write`, `code_list/read/search`
  (read-only whitelisted repo view), `memory_search/write`, `shell_exec` (denied). Writes need human
  approval; every call is audited.
- **Resource limits**: active-task cap (`MAX_ACTIVE_TASKS`, HTTP 429), wall-clock timeout
  (`TASK_TIMEOUT_SECS`), tool-call cap (`MAX_TOOL_CALLS_PER_TASK`), `pans_resource_usage` trace.
- **Memory**: pgvector cosine search with local Qwen3-Embedding-0.6B (ONNX CPU, ~1.46 GB RSS);
  FTS + ILIKE fallback; startup backfill for legacy rows.
- **Console & Dashboard (separate tabs)**: Dashboard (stats / connected agents / recent tasks / health);
  Console (Agent coordination map, Agent Manager, new task, tasks, artifacts, approvals, memory, task inspector).
- **Agent coordination map**: big-icon topology of connected agents in the Console; every agent node
  has round **ports** on its left (input) and right (output). **Click** a node/port to pull out a
  dashed rubber-band line, then click a target agent to connect (Esc / click empty space cancels);
  dragging a node onto another agent also connects (dragged = upstream → dropped = downstream), while
  dropping on empty space repositions; click a link line to cancel it (wide hit area, red hover; chip
  `×` still works). Completed tasks fan out along links (see chained dispatch below).
- **Task dispatch in chat**: `分派给` agent chips in the chat composer select the executing agent for each
  message; `派任务` on an agent card jumps to chat with that agent selected. While a task is
  running in the chat, a red `■ 停止` button next to `发送` cancels it via
  `POST /pans/api/tasks/{id}/cancel`.
- **Session history**: every chat session is preserved in PostgreSQL (tasks carry `session_id`);
  the chat footer has a session selector backed by `GET /pans/api/sessions` (title from first
  prompt, task count, last activity) so `＋ 新会话` never loses the previous conversation — pick it
  from the dropdown to switch back.
- **Live agent runtime state**: `pans_agent_profiles` carries `status` (`idle/working/blocked/error`),
  `current_task_id`, `last_heartbeat`, `workspace`, `session_key`; the map and Dashboard show live
  status (edges animate while upstream is working, amber when blocked).
- **Still Agent (`kind=session`)**: first-class Agent OS option (display **Still Agent**, icon ◉)
  for persistent terminal agents. The core is the latest upstream `herdr` release rebranded and
  integrated as **Still Agent** (managed binary `<CODE_DIR>/bin/still-agent-core`, env
  `STILL_AGENT_BIN`; legacy `kind=herdr` still accepted). Config `{ "agent": "pi" | "codex" | "claude",
  "session"?: "...", "cwd"?: "..." }`; the adapter calls the core CLI (`[--session s] agent prompt`,
  `agent get`, `agent read`, `send-keys`) for dispatch, polling, cancel (`ctrl+c`) and
  `blocked` → approval center. Console has a **Still Agent 核心** panel showing core version / latest
  version with **检查更新** and **更新核心** buttons (`GET /pans/api/still`,
  `POST /pans/api/still/check`, `POST /pans/api/still/update`): it fetches
  `https://herdr.dev/latest.json`, downloads the platform asset, verifies sha256, validates
  `--version`, and atomically replaces the core binary (keeping `.prev`) without interrupting
  existing sessions. Agent Manager supports full CRUD for all kinds (add with Still Agent option and
  terminal agent/session/cwd fields, inline edit, enable/disable, delete with active-task guard /
  soft delete when history exists); migrated agents are `pi-session / codex-session / claude-session`.
- **Chained dispatch (link scheduler)**: completed tasks fan out along outgoing `pans_agent_links`
  into normal downstream tasks (`parent_task_id`, `chain_depth`, `source_link_id`) carrying the
  upstream result + label, inserted claimable in one transaction with their `task.created` event;
  the worker claim loop (`FOR UPDATE SKIP LOCKED`) claims queued hops within `MAX_ACTIVE_TASKS`;
  `MAX_CHAIN_DEPTH` (default 3) stops cycles. Each hop is audited/approvable on its own.
- **Dashboard visual charts + host memory monitor**: Dashboard is all SVG charts — per-host live
  memory rings + 15-minute history sparklines (local node via sysctl/vm_stat or `/proc/meminfo`,
  remote hosts over SSH via `HOST_MONITORS=Name=user@host,...`; sampled every 3s, 300-point ring;
  `GET /pans/api/hosts/memory`), task-status donut, agent-status donut + clickable agent tiles,
  key-metrics bars, model-service donut/bars, recent-tasks-by-agent bars, and health rings.
- **Model adapter (大模型 tab)**: scan the LAN (`POST /pans/api/models/scan`: local `/24` + `MODEL_SCAN_HOSTS`
  + `MODEL_SCAN_PORTS`) for OpenAI-compatible `/v1/models` and Ollama servers, keep a registry in
  `pans_model_endpoints`, show online/offline, latency, **auto-detected machine label** (local IP →
  `PANS_NODE_NAME`, Tailscale peer hostname via `tailscale status --json` including its `CurAddr` LAN
  IP, reverse DNS fallback; `MODEL_MACHINE_LABELS=ip=label,...` override; editable via
  `PATCH /pans/api/models/endpoints/{id}`), model ids + context length, server-reported active
  requests (`/metrics`, `/slots`) and a live **正在调用** panel listing machine + address, model,
  agent + its host (`PANS_NODE_NAME`), status and prompt per active kernel task; add/remove manual
  endpoints (`POST/DELETE /pans/api/models/endpoints`), refresh (`POST /pans/api/models/refresh`),
  and assign any advertised model to an existing agent (`POST /pans/api/agents/{id}/model`). For `pi`
  agents the assignment is injected per task (writes a `pans-<endpoint>` provider into
  `pi-agent/models.json` and passes `--provider/--model`); `hermes`/`Still Agent` keep their own harness
  model config and show the assignment for orchestration/statistics. Agent cards in the Console map
  and Dashboard/Agent Manager rows show `🖥 host` (node name).

## Architecture

```
apps/pans-agent-osd/     Rust kernel (Axum + Tokio + SQLx/PostgreSQL)
frontend/           SvelteKit console (adapter-static -> frontend/dist)
frontend/dist/      Built static console served by the kernel
migrations/         PostgreSQL schema (8 core tables + pgvector)
deploy/             docker-compose (PG+pgvector), systemd units, hermes/pi config
docs/               ARCHITECTURE.md (this design), EXPERIENCE.md (运维经验)
config/             example environment
```

## What Phase 1 does

- **Task lifecycle**: `POST /pans/api/tasks` -> persisted task -> agent adapter -> append-only `pans_task_events`.
- **Agents**: `echo` (native test agent), `hermes` (HTTP adapter over Hermes `POST /v1/runs`, polling `GET /v1/runs/{id}`, `POST /stop`, `POST /approval`), and `pi` (subprocess adapter over `pi --mode rpc` JSONL; isolated `--agent-dir` with only the kernel MCP server, `--no-builtin-tools`, optional `--session-id`).
- **Tool gateway (MCP server)** at `POST /pans/mcp`, 10 tools: `workspace_list`, `workspace_read`, `workspace_search` (allow), `workspace_write` (human approval), `code_list`, `code_read`, `code_search` (read-only repo view: allow-listed dirs only, secrets/runtime state blocked), `memory_search`, `memory_write` (allow; semantic via pgvector when embeddings configured), `shell_exec` (deny).
- **Approval center**: pending approvals from kernel-gated tools and from unmanaged Hermes tool requests; managed kernel MCP tools are auto-answered inside the adapter.
- **Memory**: `POST /pans/api/memories`, `GET /pans/api/memories/search?q=` (pgvector cosine when `EMBEDDING_API_URL` is set, otherwise Postgres FTS + ILIKE); the same path backs the MCP `memory_search`/`memory_write` tools.
- **Audit**: `pans_tool_calls`, `pans_approval_requests`, `pans_task_events`, `pans_resource_usage`.
- **Crash recovery**: in-flight tasks are marked `interrupted` on restart; never replayed automatically.

## Run on macOS (local dev)

```bash
brew install pgvector                      # once; needs postgresql@17 running
createdb pans_agent_os
cd pans-agent-os
DATABASE_URL=postgres://localhost:5432/pans_agent_os \
PANS_API_TOKEN=pans-dev-api-token \
PANS_MCP_TOKEN=pans-dev-mcp-token \
  cargo run -p pans-agent-osd
# console: http://127.0.0.1:8790/
```

`DATABASE_URL=postgres://localhost/...` is rewritten to use the current OS user (Homebrew trust auth).

## Environment

| Variable | Default | Purpose |
|---|---|---|
| `PANS_AGENT_OS_BIND` | `127.0.0.1:8790` | listen address |
| `DATABASE_URL` | `postgres://$USER@localhost:5432/pans_agent_os` | PostgreSQL |
| `PANS_API_TOKEN` | `pans-dev-api-token` | Bearer token for `/pans/api/*` |
| `PANS_MCP_TOKEN` | `pans-dev-mcp-token` | Bearer token for `/pans/mcp` |
| `HERMES_API_URL` | unset | e.g. `http://127.0.0.1:8642` |
| `HERMES_API_KEY` | unset | Hermes API server key |
| `WORKSPACE_DIR` | `./data/workspace` | agent file workspace |
| `ARTIFACTS_DIR` | `./data/artifacts` | artifact directory |
| `FRONTEND_DIR` | `./frontend/dist` | static console |
| `AUTO_APPROVE_MCP_PREFIX` | `mcp_pans` | Hermes tool prefix auto-approved because the kernel gates it itself |
| `EMBEDDING_API_URL` / `EMBEDDING_API_KEY` / `EMBEDDING_MODEL` | unset | OpenAI-compatible `/v1/embeddings` endpoint |
| `EMBED_AUTH_TOKEN` | unset | optional Bearer token enforced by `deploy/embed-server.py` and sent as `Authorization: Bearer` when embedding calls are authenticated |
| `NANOCHAT_DIR` | `<PLUGIN_DIR>/nanochat` | nanochat 源码 checkout 目录（插件“安装/同步源码”默认写这里；训练/推理接口暂未接入） |
| `AUTORESEARCH_DIR` | `<PLUGIN_DIR>/autoresearch` | karpathy/autoresearch 源码 checkout 目录（插件“安装/同步源码”默认写这里；实验/训练接口暂未接入） |
| `PI_BIN` | `pi` | Pi CLI path (absolute on hosts whose systemd PATH lacks it) |
| `PI_AGENT_DIR` | `./pi-agent` | isolated Pi config dir containing `mcp.json` (kernel MCP only) |
| `PI_SESSION_DIR` | `./pi-sessions` | Pi session storage for `--session-id` chat continuity |
| `PI_PROVIDER` / `PI_MODEL` | `deepseek` / `deepseek-flash` | Pi model selection; `pi-agent/models.json` defines custom provider `dgx-qwen4` (DGX Spark sglang `:8082`) |
| `DEEPSEEK_API_KEY` | inherited | model credential passed to the Pi subprocess |
| `CODE_DIR` | `.` | read-only repo root for `code_*` tools |
| `MAX_ACTIVE_TASKS` | `1` | concurrency cap (429 above it) |
| `TASK_TIMEOUT_SECS` | `900` | per-task wall-clock timeout (Hermes/Pi) |
| `MAX_TOOL_CALLS_PER_TASK` | `50` | tool-call cap per task |
| `MAX_CHAIN_DEPTH` | `3` | max automatic hops along agent links |
| `STILL_AGENT_BIN` | `<CODE_DIR>/bin/still-agent-core` | Still Agent core binary (latest upstream herdr release, managed by the update button) |
| `MODEL_SCAN_HOSTS` | — | comma-separated extra hosts to probe (e.g. Tailscale peers `100.82.102.7`) |
| `MODEL_SCAN_SUBNETS` | auto local `/24` | CIDR list for LAN scan (defaults from local IPv4 /24) |
| `MODEL_SCAN_PORTS` | common list | comma-separated ports scanned (3425,8000,8080-8083,11434,64187,...) |
| `PANS_NODE_NAME` | hostname | machine label shown on agents (`Mac M5`, `DGX Spark`) |
| `HOST_MONITORS` | — | Dashboard SSH memory targets: `Name=user@host,Name2=user@host2` (e.g. `DGX Spark=dashi@100.82.102.7`) |
| `MODEL_MACHINE_LABELS` | — | optional `ip=label,...` overrides for model endpoint machine auto-detection |
| `EVOLUTION_ENABLED` | **off** | daily self-evolution loop kill switch (`1/on/true/yes`); see [docs/SELF_EVOLUTION_IMPL.md](docs/SELF_EVOLUTION_IMPL.md) |
| `EVOLUTION_START_HOUR` / `EVOLUTION_WINDOW_HOURS` | `0` / `8` | evolution window 00:00-08:00 (fixed UTC+8; report hour = window close) |
| `EVOLUTION_REPORT_HOUR` | `8` | daily report hour (UTC+8) |
| `EVOLUTION_MAX_FILES` / `EVOLUTION_MAX_LOC` | `8` / `400` | per-PR scope bounds (guardrail) |

## API quick reference

```
GET  /pans/healthz
GET  /pans/api/agents
POST /pans/api/agents              { "id": "...", "name": "...", "kind": "echo|hermes|pi|session", "config"?: {}, "enabled"?: true }
PATCH /pans/api/agents/{id}        { "name"?, "kind"?, "config"?, "workspace"?, "session_key"?, "enabled"? }
DELETE /pans/api/agents/{id}       删除 Agent（有活动任务时拒绝；有历史任务则软删除隐藏）
GET  /pans/api/links
POST /pans/api/links              { "from_agent": "pi", "to_agent": "hermes", "label"?: "..." }
DELETE /pans/api/links/{id}
POST /pans/api/tasks              { "input": "...", "agent": "echo" | "hermes" | "pi", "session_id"?: "...", "idempotency_key"?: "..." }
GET  /pans/api/tasks?limit=50
GET  /pans/api/tasks/{id}
GET  /pans/api/tasks/{id}/events?after=0
POST /pans/api/tasks/{id}/cancel
GET  /pans/api/approvals?status=pending|approved|denied|all
POST /pans/api/approvals/{id}/decide   { "choice": "approve" | "deny", "decided_by"?: "..." }
POST /pans/api/memories           { "content": "...", "memory_type"?: "note" }
GET  /pans/api/memories/search?q=...
GET  /pans/api/artifacts
GET  /pans/api/stats
GET  /pans/api/sessions             chat sessions aggregated from pans_tasks(session_id)
GET  /pans/api/models               LAN model endpoints, models, active requests/tasks, assignments
POST /pans/api/models/scan          scan LAN/localhost (+MODEL_SCAN_HOSTS) for model servers
POST /pans/api/models/refresh       re-probe saved endpoints
POST /pans/api/models/endpoints     { "base_url": "...", "name"?: "...", "api_key"?: "..." }
DELETE /pans/api/models/endpoints/{id}
PATCH /pans/api/models/endpoints/{id}   { "machine"?: "DGX Spark", "name"?: "..." }
POST /pans/api/agents/{id}/model    { "endpoint_id": "..."|null, "model": "..." }
GET  /pans/api/still                Still Agent core status (core/latest version, path, update flags)
POST /pans/api/still/check          check upstream latest release manifest
POST /pans/api/still/update         download + sha256 verify + atomically replace core binary
GET  /pans/api/hosts/memory         per-host memory usage + 15-min history (Dashboard charts)
GET  /pans/api/evolution/report     daily evolution report (JSON; `?format=markdown` for markdown)
POST /pans/mcp                    MCP JSON-RPC (initialize, tools/list, tools/call) — Bearer PANS_MCP_TOKEN
```

## Frontend (SvelteKit)

```bash
cd frontend
npm install
npm run build      # adapter-static -> frontend/dist (served by pans-agent-osd)
```

## Deploy on DGX Spark (systemd + Docker Compose)

```bash
rsync -az --exclude target --exclude node_modules --exclude .svelte-kit --exclude data --exclude .git \
  --exclude .env --exclude pi-agent --exclude pi-sessions ./ dashi@spark:~/pans-agent-os/
# on Spark: write ~/pans-agent-os/.env (DATABASE_URL=postgres://pans_agent_os:<pw>@127.0.0.1:5433/pans_agent_os,
#   PANS_API_TOKEN, PANS_MCP_TOKEN, HERMES_API_URL=http://127.0.0.1:8642, HERMES_API_KEY,
#   PI_BIN=/home/dashi/.local/bin/pi, PI_AGENT_DIR, PI_SESSION_DIR, PI_PROVIDER, PI_MODEL, DEEPSEEK_API_KEY, ...)
# Spark Pi install: deploy/install-pi-spark.sh (Node tarball + npmmirror); then deploy/setup-pi-host.py
docker compose --env-file .env -f deploy/docker-compose.yml up -d   # DB on 127.0.0.1:5433
cargo build --release
sudo cp deploy/pans-agent-osd.service /etc/systemd/system/ && sudo systemctl daemon-reload
sudo systemctl enable --now pans-agent-osd
curl http://127.0.0.1:8790/pans/healthz
```

If Docker Hub is unreachable on the host, pull via a mirror and retag:

```bash
docker pull docker.m.daocloud.io/pgvector/pgvector:pg17
docker tag docker.m.daocloud.io/pgvector/pgvector:pg17 pgvector/pgvector:pg17
```

## Embedding service (Spark, CPU/ONNX)

```bash
# one-time: python3 -m venv ~/pans-agent-os/embed-venv && embed-venv/bin/pip install fastembed
sudo cp deploy/pans-agent-embed.service /etc/systemd/system/ && sudo systemctl enable --now pans-agent-embed
curl http://127.0.0.1:8792/health
```

- Model: `Qwen/Qwen3-Embedding-0.6B-Q` (1024-dim, int8, 32k ctx, multilingual; ~1GB RAM, ~1.1GB disk). FastEmbed 0.10 does **not** include `BAAI/bge-m3`.
- HuggingFace is blocked on Spark: service uses `HF_ENDPOINT=https://hf-mirror.com`; if the mirror API is rate-limited, pre-download files with `huggingface_hub.hf_hub_download(cache_dir=~/pans-agent-os/embed-cache)` then restart.
- Kernel env: `EMBEDDING_API_URL=http://127.0.0.1:8792/v1/embeddings` (Mac: `http://100.82.102.7:8792/v1/embeddings`), `EMBEDDING_MODEL=qwen3-embedding-0.6b`.

## Pi agent wiring

Pi runs as a per-task `pi --mode rpc` subprocess (JSONL over stdio). Isolated config dir:

```bash
pi --agent-dir ~/pans-agent-os/pi-agent mcp add pans \
  --url http://127.0.0.1:8790/pans/mcp --header "Authorization=Bearer $PANS_MCP_TOKEN"
# spawn flags: --mode rpc --agent-dir <dir> --provider deepseek --model deepseek-flash
#              --no-builtin-tools --no-skills --no-context-files --offline [--session-id <id> --session-dir <dir>]
```

- Do **not** pass `--no-extensions`: in Pi 1.11 it also disables MCP tools.
- DGX Spark Qwen4: `pi-agent/models.json` registers provider `dgx-qwen4` (`baseUrl` `http://127.0.0.1:8082/v1` on Spark, `http://100.82.102.7:8082/v1` from Mac), model `qwen4-35b-a3b`, `apiKey: none`. Set `PI_PROVIDER=dgx-qwen4 PI_MODEL=qwen4-35b-a3b` (done in Mac kernel env + Spark `.env`). `deploy/setup-pi-host.py` writes `mcp.json` + `models.json` from `PI_MODEL_BASE_URL`.
- Pi exposes kernel MCP tools directly (`mcp__pans__*`) and via its `codemode` JS wrapper; both end at the kernel `/pans/mcp` gateway and are audited.
- Cancel: kernel sets status `cancelling`; the watcher sends `{"type":"abort"}` and waits up to 5s, then kills the child.

## Hermes wiring (restricted profile)

Hermes must only expose kernel MCP tools. On the Hermes side:

```bash
hermes tools disable terminal file code_execution browser web coding computer_use \
  memory skills session_search delegation cronjob project kanban
# config.yaml
# mcp_servers:
#   pans:
#     url: "http://127.0.0.1:8790/pans/mcp"
#     headers: { Authorization: "Bearer pans-dev-mcp-token" }
#     timeout: 600
#     sampling: { enabled: false }
# approvals: { mode: manual }
```

The adapter auto-answers Hermes approval prompts whose payload mentions `mcp_pans`
(kernel already gates those calls) and escalates everything else to the approval center.
