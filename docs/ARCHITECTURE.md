# Pans Agent OS — 技术架构 (Phase 1)

> 状态：Phase 1 单机模块化单体，Mac(开发) + DGX Spark(systemd 部署) 双节点同构。
> 内核只做控制面：身份/任务/策略/审批/审计/记忆；Agent 是不可信执行面。

## 1. 总览

```
交互端 (SvelteKit 控制台，内核静态托管于 /)
        │ REST + Bearer PANS_API_TOKEN
        ▼
pans-agent-osd (Rust · Axum · Tokio · SQLx)
  ├─ API        /pans/api/tasks /pans/api/approvals /pans/api/memories /pans/api/artifacts /pans/api/stats
  ├─ MCP Server POST /pans/mcp  (Bearer PANS_MCP_TOKEN) — 11 个受管工具
  ├─ Agent 适配器  agent.rs: hermes / pi / session (Herdr 终端 Agent) / cli / root (Rust 原生顶级权限) / root.rs: root (最高权限执行器)
  ├─ 策略 + 审批   mcp.rs: Allow / RequireApproval / Deny + approval_requests（当前 11 个内置工具全部 Allow 自动批准）
  ├─ 事件日志      task_events 追加写 (task_id, seq 唯一)
  └─ 记忆          embed_text → pgvector 余弦 + 关键词（FTS/pg_trgm/ILIKE）→ RRF 融合
        │                    │                        │
        ▼                    ▼                        ▼
   PostgreSQL 17+pgvector   Embedding 服务 (Spark :8792)   Agent 进程
   (13 张表)                Qwen3-Embedding-0.6B-Q         Hermes 隔离 profile / Pi RPC
                            1024 维 · ONNX CPU · ~1.46GB   仅见 pans MCP 工具
```

## 2. 节点与端口

| | Mac (开发) | DGX Spark (部署) |
|---|---|---|
| 内核 | debug 二进制 `127.0.0.1:8790` | release + systemd `pans-agent-osd.service`, `0.0.0.0:8790` |
| PostgreSQL | Homebrew PG17 + pgvector 1.0.0, `:5432` | Docker `pans-agent-os-db` (pgvector/pgvector:pg17), `127.0.0.1:5433` |
| Embedding | 指向 Spark `:8792` | `pans-agent-embed.service`, `0.0.0.0:8792`, fastembed ONNX CPU |
| Hermes | 隔离 profile `pans-agent-os` → `:8642/p/pans-agent-os` (deepseek-chat) | 默认网关 `:8642` |
| Pi | `~/.local/bin/pi` → `dgx-qwen4` → Spark `:8082` | `~/.local/bin/pi` → `dgx-qwen4` → `127.0.0.1:8082` |
| 前端 | 同一份 `frontend/dist` 构建 | 同左 |

**永不触碰 Spark `:8082`**（Qwen4 对话服务，只允许作为模型端点被调用）。

## 3. 访问控制白名单（核心安全机制）

Agent 不可信；内核只暴露受管工具。当前策略为全放行（全权限）：11 个内置工具一律自动批准，作用域仍约束在两个能力根内；未知工具仍 Deny。审批中心机制保留，供其他来源（如 Herdr）使用。

### 3.1 两个根目录，读写分离

| 根 | 环境变量 | 权限 | 说明 |
|---|---|---|---|
| 工作区 | `WORKSPACE_DIR` (`data/workspace`) | 读 + 写（自动批准） | Agent 唯一可写区域；`workspace_write` 直接落盘并返回 sha256（历史审批执行路径 `execute_approved_write` 保留） |
| 代码区 | `CODE_DIR` (默认 `.` = 内核 cwd) | 只读（全仓库） | 通过 `code_list/code_read/code_search` 查看项目源码全部文件（含 CHANGELOG.md、data/ 等）；没有代码写工具 |

### 3.2 代码区路径校验（`mcp.rs`）

- **路径校验**（`safe_code_rel` / `safe_rel`）：只接受 `Normal`/`CurDir` 组件（拒绝 `..`、绝对路径）。所有文件访问都通过 cap-std 能力目录句柄（`cap_std::fs::Dir` 的 `workspace_dir`/`code_dir`），目录穿越与符号链接逃逸由能力句柄天然拒绝；目录列举跳过符号链接（非普通文件一律跳过）
- 代码区无白名单/黑名单，仓库内所有文件均可列取/读取/搜索
- 校验失败返回明确错误（`path escapes repo: ../x`），不会静默降级

### 3.3 MCP 工具权限矩阵（11 个）

| 工具 | 策略 | 作用域 |
|---|---|---|
| `workspace_list` / `workspace_read` / `workspace_search` | Allow | `WORKSPACE_DIR`（cap-std 能力目录句柄 `Dir`，穿越/符号链接逃逸被句柄拒绝；`workspace_search` 字面子串，上限 100 行） |
| `workspace_write` | Allow（自动批准） | 仅 `WORKSPACE_DIR`；直接写入并返回 `{path, bytes, sha256}`，无需人工审批 |
| `code_list` / `code_read` / `code_search` | Allow（只读） | `CODE_DIR` 全仓库，无路径白/黑名单，无写路径 |
| `memory_search` / `memory_write` | Allow | `pans_memories` 表；混合检索（pgvector 余弦 + 关键词 FTS/pg_trgm/ILIKE，RRF 融合取 top 20，见 §7） |
| `memory_recall` | Allow | 会话恢复：返回该 session 近期对话摘要（`source_session_id` 最近记忆拼接）+ 相关记忆（同一混合检索，top 3） |
| `shell_exec` | Allow（自动批准） | 宿主机执行 `sh -lc <command>`，cwd 为 `WORKSPACE_DIR`（120s 超时、kill_on_drop；stdout/stderr 各截断 100k 字符，非零退出码作为正常结果返回） |

工具调用全部落 `pans_tool_calls`（含 `policy_decision`、`status`、`task_id`），并追加 `pans_task_events`；未随调用传 `task_id` 时归属最新 `queued/running` 任务（Phase 1 单活跃任务假设）。

### 3.4 Agent 侧隔离

- **Hermes 隔离 profile `pans-agent-os`**：全部内置 toolset 关闭（`platform_toolsets.cli/api_server = ["pans"]`），`mcp_servers.pans` 仅指向内核 `/pans/mcp`，`--no-builtin-tools` 等价配置，memory 关闭，`approvals.mode=manual`，profile `.env` 只保留模型 key + `API_SERVER_KEY`。工具面实测为 11 个工具（工具名即 `workspace_*`/`code_*`/`memory_*`/`shell_exec`，Hermes 侧显示名按网关配置带命名空间前缀）（+ Hermes 元工具 `tool_search/describe/call`）。
- **Pi 隔离 `--agent-dir ~/pans-agent-os/pi-agent`**：`mcp.json` 只有 pans；启动参数 `--no-builtin-tools --no-skills --no-context-files --offline`（**不能加 `--no-extensions`**，会连 MCP 一起关掉）；每任务一个 `--mode rpc` 子进程，cancel 走 `{"type":"abort"}`。
- 凭证分层：Agent 只拿模型 key；PG 密码、`KERNEL_*` token 只在 Kernel 的 `.env`（systemd `EnvironmentFile`，chmod 600）。
- **工具面更新注意**：Hermes 网关在启动/首次发现时缓存 MCP 工具列表；内核新增工具后需触发重连（改 `mcp_servers.pans.url` 加 `?v=N`，网关 60s 内 reconcile），否则会继续只看到旧工具。Pi 每任务新进程，无需处理。

## 4. 数据模型（PostgreSQL）

`pans_agent_profiles`（运行态：`status` idle/working/blocked/error、`current_task_id`、`last_heartbeat`、`workspace`、`session_key`、所在机器 `host`（`PANS_NODE_NAME`，注册时写入/启动回填）、模型分配 `model_endpoint_id`/`model_name`）· `pans_tasks`（含 `session_id`、`run_id`、`idempotency_key` 唯一，以及串联字段 `parent_task_id`、`chain_depth`、`source_link_id`）· `pans_task_events`（追加写，`(task_id, seq)` 唯一）· `pans_tool_calls` · `pans_approval_requests`（`external_id` 部分唯一索引去重）· `pans_memories`（`embedding vector` 无固定维度，另记 `embedding_model/dim/profile`）· `pans_artifacts` · `pans_resource_usage` · `pans_agent_links`（有向连线：`from_agent → to_agent`，`(from_agent, to_agent)` 唯一，`ON DELETE CASCADE`）· `pans_model_endpoints`（LLM 端点：`base_url` 唯一、`api_key`、`machine` 机器标注、`protocol`、`source` manual/scan、`status`、`latency_ms`、`models jsonb`、`active_requests`、`last_seen`、`last_error`；`ON DELETE` 时 Agent 的 `model_endpoint_id` 置 NULL）· `pans_plugins`（内置插件注册：herdr / magpie / nanochat / autoresearch）· `pans_sessions`（会话标题缓存）· `pans_mine_state`（记忆挖掘游标状态）。

原则：**PG 存原始记录，向量是派生索引**；`pans_memories.embedding` 可随时重建。pgvector 索引暂未建（精确扫描），规模增大再加 HNSW。开启 embedding 前写入的旧记忆在启动时自动补建向量（`embedding IS NULL` 的后台回填）。

## 5. 对话（Chat）机制

- **一条消息 = 一个 task**：控制台「对话框」把每次发送的文本作为 `POST /pans/api/tasks {input, agent, session_id}`；`session_id` 由浏览器生成（localStorage 持久，`＋ 新会话` 重置），写入 `pans_tasks.session_id`。
- **多轮上下文由 Agent 侧会话承载**：
  - Hermes：`session_id` 作为 `/v1/runs` 的 `session_id` 透传，Hermes 维护该会话历史；
  - Pi：`session_id` → `--session-id <id> --session-dir <PI_SESSION_DIR>`，跨任务复用同一 session 文件；
  - Echo：无状态。
- **历史渲染**：`GET /pans/api/tasks?session_id=&limit=100` 按创建时间升序渲染为气泡（用户消息 + 助手结果/错误/运行中），每 1.5s 轮询；运行中气泡附带最近事件提示（`tool.start / tool.call / status`）。
- **智能体联动**：审批中心待审批数显示在「智能体」标签角标；任务详情面板每 1.5s 刷新事件时间线。
- **总览 / 智能体分离**：顶部六个标签 `对话 / 智能体 / 纵览 / 大模型 / 插件 / 记忆`。纵览只做总览（任务状态计数、待审批、记忆、工具调用、产物、Agent 连线数、接入 Agent 卡片、最近任务、运行健康）；智能体负责操作（Agent 协调地图、新增与编辑 Agent、派任务、任务详情）。
- **对话框分派**：输入框上方 `分派给` Agent 胶囊（按 kind 画大图标），点击切换本次任务执行 Agent 并持久化到 localStorage；地图卡片上的「派任务」直接切到对话框并选中该 Agent；若当前 Agent 有下游连线则显示 `下游 → …` 提示。
- **会话历史**：会话记录一直保存在 `pans_tasks.session_id`（不会因「＋ 新会话」删除）。`GET /pans/api/sessions` 按 `session_id` 聚合返回 `{session_id, title(首条 prompt), last_agent, last_status, task_count, created_at, last_activity}`，按最近活动倒序（最多 100 条）；对话框底部下拉框列出历史会话，可随时切回（切换会重置本地缓存并重新拉取该会话任务），点「＋ 新会话」只生成新的 `session_id` 并清空当前视图，旧会话仍在列表里。
- **限制**：Phase 1 的对话是“任务式聊天”，不是 WebSocket 流式 token 推送；输出在任务完成后整段显示，运行中只显示状态与工具活动。

### 5.1 Agent 协调地图与连线（编排预留）

- **数据表**：`pans_agent_links(id uuid, from_agent → pans_agent_profiles.id, to_agent → pans_agent_profiles.id, label, created_at)`，方向表示上游 → 下游，禁止自环，`(from_agent, to_agent)` 唯一；删除 Agent 级联删除连线。
- **API**：`GET /pans/api/links` · `POST /pans/api/links {from_agent, to_agent, label?}`（重复对更新 label） · `DELETE /pans/api/links/{id}`；`GET /pans/api/stats` 增加 `agent_links` 计数。
- **智能体地图（Console 页顶部）**：每个已注册 Agent 一张大图标卡片（E / H / π / ⇄，按 kind 着色），**左右各有一个小圆点端口**（左=输入、右=输出，悬停高亮放大），SVG 箭头连线；**点击连线**：点节点或任一端口即从右侧输出口拉出一条蓝色流动**虚线**跟随鼠标，点击目标 Agent 完成连线（方向 源→目标；点击同一节点/空白或按 Esc 取消，悬停目标高亮并显示「连线中：A → B」）；同时保留**拖拽连线**：拖动节点到另一 Agent 上松开建立连线（拖动中目标高亮，连线后节点弹回，已有同向连线跳过）；**拖到空白处**调整位置（localStorage `pans_agent_os_map_positions_v2` 存自定义坐标，默认 2×3 网格）；**点击连线取消**：每条连线有 18px 透明热区、悬停变红、点击删除；底部连线胶囊 × 也可删除；节点保留「派任务」按钮。
- **连线上状态流动**：地图连线根据上游 Agent 的 `status` 变色/动画（`working` 蓝色流动虚线，`blocked` 琥珀色，`idle` 暗色）。
- **已实现自动串联**：任务 `completed` 后，`events::complete_task` 调用 `scheduler::enqueue_downstream`，按 `pans_agent_links` 出边（目标 `enabled=true` 且 `depth < MAX_CHAIN_DEPTH`，默认 3）创建下游任务：`status='queued'`、`parent_task_id`、`chain_depth`、`source_link_id`，prompt 带原始任务、上游结果（截断 6000 字符）和 link label；源任务追加 `chain.spawned`，下游记录 `task.created`（actor=scheduler，与插入同事务）。worker 领取循环（`worker::claim_one`，`FOR UPDATE SKIP LOCKED`）按容量（`MAX_ACTIVE_TASKS`）认领 queued 任务（含串联 hop，插入时即 `claimable=true`）；禁用目标不入队；循环由深度上限截断；每个环节仍是独立 task，可审批/审计；`session_id` 沿用源任务，便于在对话框看到整条链。

### 5.2 Herdr 终端核心（上游 herdr）

- Herdr 核心 = 上游 `herdr`（当前 0.9.5），二进制由 Agent OS 管理在 `<CODE_DIR>/bin/herdr-core`（env `HERDR_BIN`，socket `~/.config/herdr/herdr.sock`），server 运行中，fleet 有 3 个 idle agent：`pi`（w2:p1）、`codex`（w2:p2）、`claude`（w2:p3）。
- 机制：herdr 管理终端窗格里的 coding agent，CLI 支持 `herdr agent list`、`agent prompt <name> "task" --wait`、`agent read`、`agent send-keys`、多 session（`--session`）与 workspace；适合作为外部「agent 执行池」。
- **Pans Agent OS 把上游 herdr 核心整合为一等 `kind=session` 适配器**（见 §6）：通过核心 CLI 把任务派给终端 Agent 会话，读结果写 `pans_tasks` 审计；Mac 上原有 3 个常量 Agent 迁移为 `pi-session` / `codex-session` / `claude-session`（`kind=session`, config `{"agent":"pi"}` 等）并在智能体地图显示。`kind=session` 在 UI 显示「Herdr（终端 Agent）」；API 仍接受旧 `kind=herdr` 输入并归一为 `session`（不再存储），DB 迁移 0012 已把旧 `kind=herdr` 行归一为 `session`。不再使用自研常驻 PTY 引擎代码。

## 6. Agent 适配器

| agent | 接入方式 | 取消 | 会话连续 |
|---|---|---|---|
| `hermes` | `POST /v1/runs` + 轮询 `GET /v1/runs/{id}`，`Idempotency-Key=task_id`；审批经 `/approval` 回传（仅自动放行 `mcp_pans` 前缀，其余进审批中心） | `POST /stop` | 透传 `session_id` |
| `pi` | `pi --mode rpc` JSONL：`prompt` → `message_update/text_delta`、`message_end`、`tool_execution_*`、`agent_settled` | 任务置 `cancelling` → watcher 发 `abort`，5s 后 kill | `--session-id` + `--session-dir` |
| `session`（Herdr 终端 Agent，旧 `herdr` 输入归一为 `session`） | `herdr-core [--session s] agent prompt <target> <prompt>` → 轮询 `agent get`（`agent_status`/`completion_seq`/`state_change_seq`），完成后 `agent read --source recent-unwrapped` 取屏幕并按 prompt 回显截取答复 | 任务置 `cancelling` → watcher 发 `agent send-keys <target> ctrl+c` 并标 `cancelled` | 由 herdr 自身会话维持（内核 task 独立） |
| `root`（Rust 原生最高权限执行器） | `root.rs` 作为 `pans-agent-runtime` 的薄宿主包装（共享请求解析、13 个 op、OpenAI 工具循环）：任务直接在内核进程内以内核 OS 用户权限执行，无审批、无路径白名单、无沙箱。prompt 为 JSON 对象时按 `op` 分派（`exec`/`shell`/`read`/`write`/`append`/`delete`/`list`/`stat`/`mkdir`/`copy`/`move`/`chmod`/`env`/`http`），否则按原始 shell 处理（可带 `$ `/`! `/`shell:` 前缀，`/bin/sh -lc`，默认 300s）；路径支持 `~/` 展开与绝对路径，不限定目录 | 任务置 `cancelling` → watcher 轮询发现后 `kill` 子进程并标 `cancelled`（LLM 模式经 RunObserver.check_abort） | —（一次性执行） |

共 5 种 canonical kind：`hermes` / `pi` / `session` / `cli` / `root`；API 仍接受旧别名并归一存储（`herdr` → `session`，`echo` / `native` → `root`，不再单独存储 echo）。`root` 是唯一的内置 Agent（`id=white`，显示名 White）。DB 迁移 0015 已把历史 `kind=echo` / `kind=native` 行归一为 `root`。

启动恢复：重启时 `queued/running/waiting_approval/cancelling` → `interrupted`，不自动重放有副作用操作；同时把 Agent 运行态重置回 `idle`。

Root 适配器细节（默认 Agent：id=white，显示名 White）：White/root 现已内嵌 `pans-agent-runtime` v0.1.0 库（github.com/dashiming/pans-agent-runtime）——请求解析（`ops::parse_request`）、13 个 op（`ops::execute_op`）、OpenAI 工具循环（`llm::run_turn`，含系统提示与 tool.start/tool.call 事件回调）都来自共享 runtime，white-agent CLI 使用同一 runtime。OS 包装层 `root.rs` 只负责：DB 事件（run.started/text_delta/message/tool.start/tool.call/run.completed/run.cancelled/run.failed）、`run_id='root:{pid}'` 持久化、取消/超时与任务完成语义（经 `RunObserver` 实现：check_abort 轮询任务状态 + deadline，on_event 写事件）。确定性模式：`root.rs::start_root` 同步解析请求（非法 JSON / 缺 `op` 直接失败），spawn tokio 任务（span `agent.root.run`）执行；exec 的进程组 watcher 保留为 OS 特有实现（`processkit::ProcessGroup` 派生 `/bin/sh -lc`，stdin null、stdout/stderr 管道、`kill_on_drop`），spawn 后写 `run_id='root:{pid}'` 并发 `run.started`；stdout/stderr 并发读取各限 4MB，结果文本截断 200k 字符；每 200ms 轮询任务状态处理取消/超时（`timeout_secs` 默认 300，上限 `TASK_TIMEOUT_SECS`）；exec 非零退出码 → 任务 `failed`（错误 `root command exited with code N`，输出保留在 result）。**权限边界即 OS 账户本身**：root agent 不能超越内核进程的 OS 用户权限，需要提权时在命令里用 `sudo`。若该 Agent 分配了模型端点（model_endpoint_id/model_name），root 会进入 LLM 模式（span `agent.root.llm`）：由 runtime `llm::run_turn` 执行 OpenAI 兼容 /v1/chat/completions 工具循环（最多 60 轮，config `max_rounds` 可覆盖，范围 1..500；系统提示鼓励合并 shell 命令、避免重复调用、简单知识问题直接回答），受 `task_timeout_secs` 总超时约束（到点标 `failed: task timed out after Ns`），把 shell/read/write/append/delete/list/stat/mkdir/copy/move/chmod/http/env 作为可调用工具直接以内核权限执行，并记录 tool.start/tool.call 事件；未分配模型时保持确定性 shell/JSON 模式。当前 White 已分配 Qwen4（local27b/qwen4-35b-a3b，http://127.0.0.1:3425）。

Herdr 适配器细节：派发前检查目标核心 agent 必须 `idle/done`（`working/blocked` 直接失败，避免抢占）；watcher 每 800ms 刷新 Agent 心跳与 `working/blocked` 状态；检测到 `blocked` 时按 `state_change_seq` 幂等创建 `approval_requests(kind=herdr)`（payload 含 target/session/state_change_seq/屏幕摘要），审批通过由 `decide_approval` 发 `enter`，拒绝发 `esc` 并将任务标 `cancelled`；`prompt` 已接受但 15s 内没进入 working 判 `prompt stalled`；超时发 `ctrl+c`。`scheduler::refresh_herdr_agents` 每 6s 刷新空闲 Herdr Agent 的外部状态（`working/blocked/idle/error`）。
- **Nanochat 插件**：内置 `nanochat`（`kind: llm-training-harness`，上游 `karpathy/nanochat`）；`NANOCHAT_DIR`（默认 `<PLUGIN_DIR>/nanochat`）下检测 `pyproject.toml`/`scripts/base_train.py`、git commit、uv、`.venv`；`check` 读取 GitHub `commits/master` 最新 sha，`update` 浅克隆或 fast-forward 同步源码（有本地改动时拒绝，`force=true` 才 hard reset）；当前不提供训练/推理执行。
- **Autoresearch 插件**：内置 `autoresearch`（`kind: autonomous-research-harness`，上游 `karpathy/autoresearch`）；`AUTORESEARCH_DIR`（默认 `<PLUGIN_DIR>/autoresearch`）下检测 `pyproject.toml`/`train.py`/`program.md`/`prepare.py`、git commit、uv、`.venv`；与 Nanochat 共用 `git ls-remote` 检查与浅克隆/同步逻辑；当前不提供实验/训练执行。
- **Herdr 核心更新**：`herdr.rs::Herdr`（`HerdrCore`）调 `https://herdr.dev/latest.json`（支持环境代理/本地 7897 代理回退），插件统一路由 GET `/pans/api/plugins` 列插件、GET `/pans/api/plugins/{id}` 返回状态、POST `/pans/api/plugins/{id}/check` 拉取 manifest、POST `/pans/api/plugins/{id}/update` 按平台下载上游 release 资产、校验 sha256、运行 `--version` 验证、原子替换 `<CODE_DIR>/bin/herdr-core`（保留 `.prev`），不打断已运行会话；前端「插件」标签的「Herdr 核心」面板有 检查更新/升级核心 按钮。

## 7. 记忆与检索

- 写入：`memory_write` / `POST /pans/api/memories` → `embed_text`（OpenAI 兼容 `/v1/embeddings`）→ 存 `embedding vector` + 元数据；无 embedding 服务时存 NULL。
- 检索（混合，`api.rs::search_memories_value`；MCP `memory_search` 与 REST `GET /pans/api/memories/search` 共用；`memory_recall` 的相关记忆也走它取 top 3）：两路候选**始终并行执行**——① 向量路：配置了 embedding 端点时 `embed_text` 后 `ORDER BY embedding <=> query LIMIT 40`（余弦）；② 关键词路：`simple` 配置的 FTS（`websearch_to_tsquery` + `ts_rank`，适合英文/标识符）∪ `pg_trgm`（`similarity > 0.05` / `%` 操作符，迁移 0014：`pg_trgm` 扩展 + `pans_memories.content` GIN trigram 索引）∪ `ILIKE` 子串（中文），各取 top 40。两路结果按 **Reciprocal Rank Fusion**（k=60，`rrf` 分数返回）融合排序，取 **top 20**；无 embedding 时直接返回关键词路 top 20。扩展缺失等异常时关键词路防御性退化为纯 ILIKE。
- Embedding 服务：`deploy/embed-server.py` + `deploy/pans-agent-embed.service`，模型 `Qwen/Qwen3-Embedding-0.6B-Q`（1024 维 int8，CPU/ONNX，RSS ~1.46GB）。FastEmbed 0.10 不支持 `BAAI/bge-m3`；Spark 上 HF 走 `HF_ENDPOINT=https://hf-mirror.com`。

### 7.1 大模型适配器（局域网模型发现与分配）

- **数据表**：`pans_model_endpoints`（`id, name, base_url UNIQUE, api_key, protocol, source manual|scan, status, latency_ms, models jsonb, active_requests, last_seen, last_error, created_at, updated_at`）；`pans_agent_profiles.model_endpoint_id / model_name`（`ON DELETE SET NULL`）。API 永远不返回 `api_key`。
- **发现（`models.rs`）**：`POST /pans/api/models/scan` 扫描 `MODEL_SCAN_SUBNETS`（未设置时从本机 `ifconfig`/`ip` 取 RFC1918 网段按 /24）与 `MODEL_SCAN_HOSTS`（如 Tailscale 对端）上的 `MODEL_SCAN_PORTS`（默认 3425,8000,8081,8082,11434,64187 等）；先直接探测额外主机避免被局域网并发 TCP 扫描饿死，再用信号量并发 TCP 探测（280ms 超时）后对开放端口探测：① `GET {base}/v1/models`（OpenAI 兼容，解析 id/context_length/max_model_len 等）② 失败时回退 Ollama `/api/tags`；③ 活跃请求：Prometheus `/metrics` 聚合 `num_running_reqs`/`num_requests_running`/`requests_processing`/`request_running`，否则 llama.cpp `/slots` 统计 `is_processing`。`POST /models/refresh` 重探所有已保存端点；`POST/DELETE /models/endpoints` 手动增删并立即探测。
- **机器自动识别（`resolve_machine_label`）**：扫描/刷新时对 `machine` 为空的端点自动推断机器名——优先级：`MODEL_MACHINE_LABELS=ip=label,...` 手工映射 → 本机 IP（127.0.0.1/localhost/ifconfig|ip 本地地址）→ `PANS_NODE_NAME` → `tailscale status --json`（匹配 `Self`/`Peer` 的 `TailscaleIPs` 与 `CurAddr` 局域网 IP 的对端 `HostName`，`*spark*` 归一为 `DGX Spark`、`*macbook*` → `Mac M5`、`*mac-mini*/hiscene` → `Mac mini`）→ 反向 DNS（`dig -x`/`host`/`getent`，忽略 PTR 仍是 IP 的结果）。已有手工 `machine` 不会被覆盖；无法推断时保持空，可在 UI「标注机器」或 `PATCH /models/endpoints/{id}` 修改。实测 Mac 扫描后 100.82.102.7 与 192.168.18.7 自动标为 `DGX Spark`，127.0.0.1:3425 为 `Mac M5`；Spark 本机/局域网/docker 网桥端点自动标为 `DGX Spark`；反向 DNS 无名的 `192.168.18.14:8081` 保持未标注（可手动或 env 标注）。
- **“正在调用”与分配**：`GET /pans/api/models` 每个端点返回 `models`、`active_requests`（服务端指标）、`active_calls`（每条含 `task_id / agent_id / agent_host / model_name / status / prompt`）、`active_tasks` 计数以及 `assigned_agents`（id/status/host/model_name）；`PATCH /pans/api/models/endpoints/{id}` 可改 `machine`/`name` 机器标注。`POST /pans/api/agents/{id}/model {endpoint_id, model}` 校验模型在该端点的 `models` 列表中后写入分配；`endpoint_id=null` 清除。Agent 所属机器 `host` 来自 `PANS_NODE_NAME`（Mac=`Mac M5`，Spark=`DGX Spark`；启动时回填空值，注册时写入），并显示在智能体地图卡片、Dashboard、Agent Manager 与大模型分配行。
- **应用**：`pi` 适配器在任务启动时读取 Agent 的分配：若是已发现端点，写入 `pi-agent/models.json` 的 `pans-<endpoint前8位>` provider（`api=openai-completions`、`baseUrl` 自动补 `/v1`、`apiKey` 空则 `none`、`contextWindow` 取端点 context_length 默认 131072、`maxTokens=32768`），并以 `--provider/--model` 启动 Pi；事件 `run.started` 记录 provider/model。`hermes`/`Herdr` 的模型由各自 harness 配置管理，内核只记录分配用于统计与后续编排。
- **前端（大模型 tab）**：顶部 6 个标签 `对话 / 智能体 / 纵览 / 大模型 / 插件 / 记忆`；大模型页含统计卡（端点数/在线/现存模型/正在调用）、扫描/刷新按钮、手动添加端点、**「正在调用（实时）」面板**（每条：机器标注 + 地址 + 模型 + Agent@机器 + 状态 + prompt 摘要；无内核调用时显示服务端 active_requests）、Agent 模型分配行（含机器 🖥 标注，每个 Agent 下拉框 + 清除）、端点卡片（机器标注胶囊/标注机器按钮、状态/延迟/来源、正在调用任务数/服务端活跃请求/已分配 Agent，模型行显示 ctx、`正在调用` 胶囊和分配 Agent 胶囊）。

## 8. 部署与配置

- Spark：`deploy/docker-compose.yml`（pgvector，:5433）+ `pans-agent-osd.service` + `pans-agent-embed.service`；`.env`（chmod 600）保存 DB 密码、`DATABASE_URL`、`PANS_API_TOKEN`、`PANS_MCP_TOKEN`、`HERMES_*`、`PI_*`、`EMBEDDING_*`、`CODE_DIR`；Mac 额外 `HERDR_BIN=/Users/dashi/pans-agent-os/bin/herdr-core`（默认由 `CODE_DIR` 推导）、`MAX_CHAIN_DEPTH=3`。
- 同步：rsync 必须 `--exclude .env --exclude pi-agent --exclude pi-sessions --exclude data --exclude embed-venv --exclude embed-cache`（`--delete` 会误删远端状态）。
- 备份/恢复：`deploy/restore-env.py` 可从 `docker inspect pans-agent-os-db` 恢复 DB 密码并重建 `.env`。
- 前端：`frontend/` SvelteKit (Svelte 5, adapter-static) → `frontend/dist`，内核 `ServeDir` 托管。

## 9. 资源控制与 Phase 1 完成度

- `MAX_ACTIVE_TASKS`（默认 1）：超过返回 `429 too many active tasks`；`pans_agent_profiles.enabled=false` 的 Agent 拒绝创建任务。
- `TASK_TIMEOUT_SECS`（默认 3600）：Pi/Herdr/CLI 及 root LLM 模式均用 `task_timeout_secs` 到点自动停止（Hermes `/stop`、Pi `abort`→kill、root LLM 循环终止）并标 `failed: task timed out`；Echo 瞬时完成。
- `MAX_TOOL_CALLS_PER_TASK`（默认 50）：超出后工具返回 `tool call limit reached` 并记 `tool_calls(policy_decision=limit)`；每次工具调用记 `resource_usage(kind=tool_call)`，任务结束记 `duration_ms`。
- 旧记忆补建：启动时若配置了 `EMBEDDING_API_URL`，后台为 `embedding IS NULL` 的记忆补写向量。
- Phase 1 验收项：创建任务(API+Web)、Hermes 统一调度、第二种 Agent 不改内核（Echo + Pi）、实时事件（1.5s 轮询事件/工具活动）、权限拒绝、写入审批、并发/超时/工具量限制、记忆检索、审计追溯、重启恢复（interrupted）——均已实现。
- 界面：顶部 6 个标签 `对话 / 智能体 / 纵览 / 大模型 / 插件 / 记忆`。纵览为总览（主机内存监控、任务/Agent/模型状态分布、关键指标、Agent 主机分布、产物大小、最近任务、运行健康）；智能体 tab 专注 Agent 协调地图（大图标/实时状态/主机/模型/连线动画/拖拽/派任务）与新增/编辑 Agent；记忆 tab 含记忆管理面板与最近任务 table（点击行打开任务详情）；「插件」标签含 Herdr 核心 / Magpie / Nanochat / Autoresearch 面板（版本检查/升级核心；Nanochat 与 Autoresearch 只做源码 checkout 与 GitHub 最新 commit 检查）。
- 运行态与串联：`pans_agent_profiles.status` 实时显示 空闲/执行中/阻塞/异常；`MAX_CHAIN_DEPTH` 控制自动串联最大深度；`events::complete_task` 触发 `scheduler::enqueue_downstream`，worker 领取循环后台派发 queued 下游任务。

## 10. Phase 1 明确未包含

Qdrant/独立向量库 · HNSW/IVF 索引 · Redis/队列 · S3 · 多租户/RBAC · 多活跃任务并发调度 · 工作区文档 RAG 分块 · 代码语义检索（`code_search` 仍为字面匹配）· 语义检索相似度阈值与重排。

### 9.1 主机内存监控与 Dashboard 图表

- `hosts.rs::HostMonitor`：本地节点（`PANS_NODE_NAME`）用便携 shell 探测（Linux 读 `/proc/meminfo`，macOS 读 `sysctl hw.memsize` + `vm_stat` + `vm.swapusage`），远端主机通过 SSH BatchMode 采样（`HOST_MONITORS=Name=user@host,...`，ConnectTimeout 4s）；每 3 秒并行采样一次，内存中保存 300 个历史点（约 15 分钟），`GET /pans/api/hosts/memory` 返回 `{name, online, total_bytes, used_bytes, available_bytes, swap_*, used_percent, history[]}`。
- 图表组件（`frontend/src/lib/components/charts/`）：`Gauge` / `Donut` / `Spark` / `Bars` / `EChart`（ECharts 6 封装）+ `chartTheme.js` 统一调色板/状态色 token（CSS 变量 `--chart-*`）。
- 纵览（`+page.svelte` dashboard tab）：每台主机内存 `Gauge` + 15 分钟 `Spark` 折线 + swap 条形（普通 HTML bar）；任务/Agent/模型环图（`Donut`）；关键指标、模型服务汇总、Magpie 用量、最近任务按 Agent、Agent 主机分布、产物大小、上下文极限等横向条形图（`Bars`）；运行健康 `Gauge`。所有共享状态图表集中在纵览 tab，智能体 tab 只保留协调地图。
- 运行时：Mac `HOST_MONITORS="DGX Spark=dashi@100.82.102.7"`；Spark `.env` 可配置反向监视 Mac（若 SSH 可达）。
