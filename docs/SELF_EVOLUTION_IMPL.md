# Self-Evolution — 配置与运行手册

设计文档见 [SELF_EVOLUTION.md](SELF_EVOLUTION.md)（§2 每日循环 / §3 护栏 / §7 组件 / §8 任务清单）。实现文档与设计文档分文件存放（`SELF_EVOLUTION_IMPL.md`），避免与 `SELF_EVOLUTION.md` 仅大小写之差导致不区分大小写文件系统上互相遮蔽。
本文档只讲**部署运维**：开关、配置键、端点、护栏行为。

## 开关（kill switch）

| 变量 | 默认 | 说明 |
|---|---|---|
| `EVOLUTION_ENABLED` | **off** | 总开关。`1/on/true/yes` 之外一律视为关闭。关闭时内核只打一条启动日志，不起后台循环 |

## 调度配置（固定 UTC+8，不依赖服务器时区）

| 变量 | 默认 | 说明 |
|---|---|---|
| `EVOLUTION_START_HOUR` | `0` | 窗口开启时刻（UTC+8 小时，0-23）。默认 00:00 开窗（owner 拍板 2026-12-30），窗口 00:00-08:00，08:00 汇报时刻 = 窗口关闭时刻 |
| `EVOLUTION_WINDOW_HOURS` | `8` | 窗口时长（小时）。`start+window > 24` 时按跨午夜窗口解释 |
| `EVOLUTION_REPORT_HOUR` | `8` | 日报时刻（供操作侧 Hermes cron 对齐用；内核只负责提供报告端点） |
| `EVOLUTION_MAX_FILES` | `8` | 单个进化 PR 的最大文件数（护栏） |
| `EVOLUTION_MAX_LOC` | `400` | 单个进化 PR 的最大行数（护栏） |
| `GITHUB_TOKEN` | （无） | GitHub API token，从环境变量读取（禁止硬编码/读凭据文件）。未设置时进化 PR 客户端关闭：报告端开放 PR 列表为空，开 PR 路径显式报错 |
| `EVOLUTION_GITHUB_REPO` | （无） | 开 PR 目标仓库 `owner/repo`。与 `GITHUB_TOKEN` 同时设置才启用 GitHub 客户端 |
| `EVOLUTION_GITHUB_URL` | `https://api.github.com` | GitHub API base URL（仅测试/代理场景需要改） |

写入 `~/pans-agent-os/.env`（systemd `EnvironmentFile`）即可生效，无需改代码。示例：

```bash
EVOLUTION_ENABLED=1
EVOLUTION_START_HOUR=0
EVOLUTION_WINDOW_HOURS=8
```

## 行为

- **开窗**：每天 00:00（UTC+8）窗口开启时，内核创建当日进化任务（`pans_tasks`，`agent_id='evolution'`，kind `session` → herdr agent；agent profile 不存在时自动创建，config 含 `agent='evolution'` + `cwd=<CODE_DIR>/pans-agent-os`，运维可后续调）。任务提示词由内核组装：近 7 天任务统计（成功/失败/超限重试）+ 记忆摘要（key_info + 最近对话块，recovery-digest 查询模式）+ 开放 PR 列表（GitHub API，`GITHUB_TOKEN` + `EVOLUTION_GITHUB_REPO` 设置时启用，否则为空）。
- **派发**：进化任务带 `parent_task_id`（自引用）+ `chain_depth=1`，由链派发器（`run_chain_dispatcher`）按 `MAX_ACTIVE_TASKS` 容量认领执行——与其他后台任务共用并发护栏，窗口内不会抢占人类任务。
- **幂等**：当日任务已存在（prompt 含当日日期）则不重复创建；DB 层另有 `idempotency_key='evolution-<date>'` 唯一约束兜底。
- **关窗回写**：窗口关闭后（当日任务已创建且已关窗），写入一条 `memory_type='evolution'` 的 post-mortem 记忆（尝试了什么/失败了什么/学到什么），进入记忆管道被挖掘，形成学习闭环。
- **报告**：`GET /pans/api/evolution/report`（Bearer `PANS_API_TOKEN`，与其他 `/pans/api/*` 相同）。默认 JSON；`?format=markdown` 返回 markdown。内容：昨日进化 PR 及状态、记忆增量（新/对话块/挖掘/进化）、失败门禁（近 24h failed/interrupted 任务）、开放 PR、今日计划。操作侧 Hermes 网关 08:00 cron 拉取后投递 QQ（任务 7，部署后安装）。

## 护栏（硬编码，非约定）

- **禁止 push main/master**：git guard（`gitguard.rs`）对受保护分支直接拒绝，任何推送路径（含重试）都不会绕过。
- **只开分支 + PR，不合并自己的 PR**：合并权在操作者（日报让合并成为 10 秒知情决策）。
- **测试绿门禁**：`cargo check --workspace` + 全量测试通过后才允许提交/开 PR，与人类开发同一规则。
- **范围限制**：单 PR ≤ `EVOLUTION_MAX_FILES` 文件 / ≤ `EVOLUTION_MAX_LOC` 行。
- **审计**：进化每一步落在 `pans_tasks` / `pans_task_events`（现有表）。

## Spark 运维配置清单（内核代码无法代劳的部分）

进化循环的代码路径已全部接线；以下是**纯运维项**，需要在 Spark（worker 主机）上人工配置：

1. **herdr target `evolution`**：在 herdr 核心里建一个名为 `evolution` 的常驻会话 target，运行 Claude Code（内核按 `agent_get` → `prompt` 协议驱动它；target 不存在时任务派发失败并落审计事件）。
2. **会话工作目录**：把该会话的工作目录设为 pans-agent-os 检出目录（profile config 的 `cwd=<CODE_DIR>/pans-agent-os` 仅是提示，实际目录由 herdr 侧会话决定）。
3. **`GITHUB_TOKEN`**：写入 `~/pans-agent-os/.env`（systemd `EnvironmentFile`）。scope 需要仓库 contents:write + pull-requests:write。内核只从环境变量读，不落盘 token。
4. **`EVOLUTION_GITHUB_REPO`**：同上写入 `.env`（如 `dashiming/pans-agent-os`）。
5. **git 推送凭据**：Spark 上 `origin` remote 需已配置可推送凭据（SSH key 或 credential helper）——gitguard 只做分支护栏，不提供凭据。
6. **Hermes 08:00 报告 cron**（设计文档任务 7）：操作侧 Hermes 网关安装 08:00 cron，GET `/pans/api/evolution/report`（Bearer `PANS_API_TOKEN`）后投递 QQ。部署开启后再装。
7. **开启开关**：确认以上就绪后，`.env` 里设 `EVOLUTION_ENABLED=1` 并重启 osd。

## 验证 off-by-default

```bash
# 不设 EVOLUTION_ENABLED 启动，日志应出现:
#   evolution loop disabled (set EVOLUTION_ENABLED=1 to enable; ...)
# 且 pans_tasks 中不产生 agent_id='evolution' 的新任务。
```