# 内核重启与优雅退出（P0）+ Worker 隔离（P2）

本文档说明 `pans-agent-osd` 内核在重启/退出时如何处理在途任务，以及如何安全地重启内核。
P2 起任务执行位于独立 worker 进程（见文末「P2：Worker 进程隔离」一节）。

## 启动时的任务分类（crash recovery）

内核启动时不再把所有在途任务一律标为 `interrupted`，而是分类处理：

| 重启前状态 | 条件 | 处理 |
| --- | --- | --- |
| `cancelling` | `finished_at IS NULL` | 置为 `cancelled`（取消已被接受，收尾即可） |
| `running` | `finished_at IS NULL` | 置为 `interrupted`（副作用未知，需人工恢复） |
| `queued` | — | **保持 queued**，由 worker 领取循环重新派发 |
| `queued` | agent 已被禁用/删除 | 置为 `failed`（永远无法被领取，不再滞留队列） |
| `waiting_approval` | — | **不动**，审批记录仍在，由用户决定批准或取消 |

启动恢复与运行期恢复循环走同一套事务化路径（`worker::recover_expired_leases` +
`worker::fail_tasks_for_unavailable_agents` + `events::reconcile_all_agent_profiles`），
每次状态变更与其事件在同一事务内提交。

## 优雅退出

- 内核监听 SIGTERM / SIGINT（Ctrl-C），以及内部 lifecycle 关闭标志（API 触发的重启走这条路径）。
- 收到关闭信号后：HTTP 监听器停止接受新请求，`create_task` 等入口返回 503；worker 领取循环停止领取新任务（详见下文 P2 优雅退出）。
- 随后进入 **drain 阶段**：等待 `running` 任务完成，最长 `PANS_SHUTDOWN_GRACE_SECS` 秒（默认 30，上限 600）。到期仍未完成的任务只写入 error 备注，状态保持 `running`，由下次启动的恢复逻辑标为 `interrupted`。

## 通过 API 重启

```bash
# 需要内核运行在守护进程下（见下），否则退出后不会自动回来
./deploy/restart-kernel-mac.sh            # 等在途 running 任务结束后退出
FORCE=1 ./deploy/restart-kernel-mac.sh    # 或 ./deploy/restart-kernel-mac.sh --force，立即退出
```

等价于 `POST /pans/api/kernel/restart`，body 可为 `{}` 或 `{"force": true}`。响应为 202：

```json
{"restart_requested": true, "scheduled": false, "force": true, "running_tasks": 0, "message": "restarting now"}
```

`scheduled: true` 表示已登记重启请求，内核会在所有 running 任务结束后自动退出。

## 守护进程（自动重启）

API 重启只负责让内核**退出**；重新拉起依赖守护脚本：

```bash
./deploy/supervise-kernel-mac.sh >> /private/tmp/pans-kernel.log 2>&1 &
```

`deploy/supervise-kernel-mac.sh` 会循环执行 `deploy/run-kernel-mac.sh`，内核退出后 1 秒自动重启。

## ⚠️ 警告：Agent 不得自行 kill / 重启内核

任务运行在独立的 worker 进程里（见下节 P2），任务内的 agent **绝对不允许**执行
`kill <kernel pid>`、`pkill pans-agent-osd` 或直接调用重启脚本式的破坏操作。需要重启时，
只能调用 `POST /pans/api/kernel/restart`（或 `./deploy/restart-kernel-mac.sh`）走优雅路径。

---

# P2：Worker 进程隔离（任务执行与内核分离）

## 架构

任务执行从内核进程迁移到**同一二进制的独立 worker 进程**：`pans-agent-osd --worker`。

- **内核（kernel）= 控制面**：API / MCP / 调度入队 / 审批 / 恢复循环 / worker 保活。**不再在进程内执行任何 agent 任务**（`create_task`、`resume_task`、wecom、chain 全部只入队）。
- **Worker = 执行面**：启动后抢占 `pans_workers` 注册行，循环从 `pans_tasks` 领取 `queued` 任务（`FOR UPDATE SKIP LOCKED`，受 `MAX_ACTIVE_TASKS` 全局容量约束），在本进程内跑原有 agent 栈（root/cli/pi/session/hermes）。

## 数据库租约（lease）

migration `0019_task_leases_workers.sql`：

- `pans_tasks` 新增 `worker_id`、`lease_until`、`heartbeat_at` 三列（部分索引 `pans_tasks_lease_idx`）。
- 新表 `pans_workers(id, host, pid, status, started_at, heartbeat_at)`：worker 注册表。

migration `0020_worker_claim_fencing.sql`（认领栅栏）：

- `pans_tasks` 新增 `claimable boolean NOT NULL DEFAULT false`：持久化的队列栅栏。只有当前代码显式写入 `claimable = true` 的任务（API / wecom / chain / 超限恢复 / 进化任务 / resume）才可见于 worker 领取查询；旧内核进程写入的 queued 行默认 false，不会被新 worker 抢走。
- `pans_tasks` 新增 `claim_token uuid`：每次认领生成新的代令牌（fencing token）。领取时写入并置 `claimable = false`；resume/重新排队清空 `claim_token` 并重新置 `claimable = true`。执行中的任务在续租（`refresh_task_lease`）与完成（`events::complete_task`）时都必须出示该令牌——被取代的执行（租约丢失、任务被 resume 后重新认领）无法再完成或覆盖新执行的任务。
- 部分索引 `pans_tasks_claimable_idx ON pans_tasks (created_at, id) WHERE status='queued' AND claimable`。

Worker 领取任务时写入 `worker_id`、`claim_token` 并设置 `lease_until = now() + 45s`（`LEASE_SECS`），此后每 10 秒（`HEARTBEAT_SECS`）刷新一次租约和 worker 心跳。任务租约心跳与执行绑定：续租确认丢失（`Ok(false)`）或 DB 错误持续超过一个租约窗口时，worker 标记该执行 aborted 并中止子进程；瞬时 DB 错误每 2 秒重试，不会因一次抖动误判租约丢失。任务离开 in-flight 状态（完成/失败/取消）后心跳自动停止。

## 启动分类（带租约感知）

内核启动时（`recover_in_flight_tasks` → 与恢复循环完全相同的函数）：

| 重启前状态 | 条件 | 处理 |
| --- | --- | --- |
| `running` | `lease_until > now()`（租约仍有效） | **不动**——worker 进程还活着，跨过内核重启继续执行 |
| `running` | 租约过期或缺失 | 置为 `interrupted`（需人工 resume） |
| `cancelling` | 租约过期或缺失 | 置为 `cancelled` |
| `queued` | — | **全部保持 queued**，由 worker 领取循环消费（旧 orphan/chain 分类已删除） |
| `queued` | agent 已被禁用/删除 | 置为 `failed` + `task.failed` 事件（`fail_tasks_for_unavailable_agents`） |
| `waiting_approval` | — | **不动** |

启动时不再把 `pans_agent_profiles` 一律重置为 idle，而是调用
`events::reconcile_all_agent_profiles`：按任务的真实 in-flight 状态重算每个
profile 的 `status` / `current_task_id`，agent 状态不会再与任务执行脱节。

## 运行期恢复循环（kernel 侧）

内核每 5 秒执行 `worker::run_recovery_loop`，依次调用：

1. `recover_expired_leases`：租约过期的 `running` 任务 → `interrupted` + `task.lease_expired` 事件；租约过期的 `cancelling` 任务 → `cancelled` + `task.lease_expired` 事件。每个任务一个事务：状态变更与事件同提交，事件不可能丢失。
2. `fail_tasks_for_unavailable_agents`：agent 缺失/禁用/删除的 `queued` 任务 → `failed` + `task.failed` 事件（同样事务化）。禁用/删除 agent 的 API 路径也会立即触发一次该清扫。
3. `reconcile_all_agent_profiles`：按真实任务状态重算所有 agent profile。

心跳超过 30 秒的 worker 行 → `offline`。`queued`（agent 可用）与 `waiting_approval` 任务永远不被恢复循环触碰。

## 事务化事件

所有关键状态变更与事件写入共用同一事务（`events::append_event_conn`）：任务创建
（`task.created`）、worker 领取（`task.dispatched`）、resume（`task.resumed`）、
租约过期（`task.lease_expired`）、禁用/删除清扫（`task.failed`）。生产者在同一提交里
把任务置为可认领（`claimable = true`），因此派发事件不可能先于创建事件出现，也不可能在
事件写入失败时留下"已派发但无审计记录"的任务。

## Worker 优雅退出

worker 收到 SIGTERM/SIGINT 后：先置停止标志并唤醒领取循环，然后 **await**（而非 abort）
领取循环结束——循环只在两次迭代之间停下，任何已提交的认领都会先完成派发再退出，
不会出现"已认领但从未执行"的任务。随后进入 drain（`PANS_WORKER_DRAIN_SECS`），
期间 worker 行心跳保持在线；排空后才标记 `offline` 并释放 advisory lock。

## Worker 自动拉起与单例

- 内核启动后调用一次 `spawn_worker_process`，并在后台每 10 秒检查：若无 online worker 则补拉一个（`ensure_worker_loop`）。
- Worker 启动时通过 **Postgres session 级 advisory lock**（`pg_try_advisory_lock`）保证全局单例：拿不到锁的 worker 立即退出，因此重复 spawn 无害。
- 子进程的 stdout/stderr **继承内核日志**，worker 日志直接落在内核日志里。
- 手动启动 worker：`./deploy/run-worker-mac.sh`（等价 `./target/debug/pans-agent-osd --worker`）。

## 环境变量

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `PANS_WORKER_AUTOSTART` | 开 | 设为 `0`/`false`/`off` 时内核不自动拉起 worker（需手动运行） |
| `PANS_WORKER_DRAIN_SECS` | 30 | worker 收到 SIGTERM/SIGINT 后等待本进程任务排空的最长秒数（上限 600）；到期仍未完成的任务租约自然过期，由内核恢复循环分类 |

## 优雅退出 / 重启语义变化

- `drain_running_tasks`、`watch_deferred_restart`、`kernel/restart` 的 running 计数都只统计 `worker_id IS NULL` 的任务——**worker 任务不再阻塞内核重启**。
- 内核重启后，持有有效租约的任务由原 worker 进程继续执行，前端/API 行为不变。

## 所有权栅栏（启动前校验）

worker 领取任务后调用 `agent::start_task` 时，会先在一个查询里原子校验：任务仍是
`running`、`claim_token` 仍等于本次认领的令牌、agent 仍启用且未删除；任一条件不满足
立即失败退出，不会启动子进程/远程 run。各 adapter 写入 `run_id` 时同样带
`claim_token` 与状态守卫（`UPDATE ... WHERE claim_token = $3 AND status IN
('running','waiting_approval','cancelling')`），0 行受影响即清理刚生成的子进程/远程
run 并退出——被取消、被取代或已过期的执行不会再产生副作用。