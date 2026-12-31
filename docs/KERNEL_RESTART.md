# 内核重启与优雅退出（P0）+ Worker 隔离（P2）

本文档说明 `pans-agent-osd` 内核在重启/退出时如何处理在途任务，以及如何安全地重启内核。
P2 起任务执行位于独立 worker 进程（见文末「P2：Worker 进程隔离」一节）。

## 启动时的任务分类（crash recovery）

内核启动时不再把所有在途任务一律标为 `interrupted`，而是分类处理：

| 重启前状态 | 条件 | 处理 |
| --- | --- | --- |
| `cancelling` | `finished_at IS NULL` | 置为 `cancelled`（取消已被接受，收尾即可） |
| `running` | `finished_at IS NULL` | 置为 `interrupted`（副作用未知，需人工恢复） |
| `queued` | 无 `parent_task_id` | 置为 `interrupted`（普通任务本应立即启动，只捕获 INSERT 与 start_task 之间的崩溃） |
| `queued` | 有 `parent_task_id`（链式任务） | **保持 queued**，由 chain dispatcher 重新派发 |
| `waiting_approval` | — | **不动**，审批记录仍在，由用户决定批准或取消 |

## 优雅退出

- 内核监听 SIGTERM / SIGINT（Ctrl-C），以及内部 lifecycle 关闭标志（API 触发的重启走这条路径）。
- 收到关闭信号后：HTTP 监听器停止接受新请求，`create_task` 等入口返回 503；chain dispatcher 停止领取新任务。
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

Worker 领取任务时写入 `worker_id` 并设置 `lease_until = now() + 45s`（`LEASE_SECS`），此后每 10 秒（`HEARTBEAT_SECS`）刷新一次租约和 worker 心跳；任务离开 in-flight 状态（完成/失败/取消）后心跳自动停止。

## 启动分类（带租约感知）

内核启动时（`recover_in_flight_tasks`）：

| 重启前状态 | 条件 | 处理 |
| --- | --- | --- |
| `running` | `lease_until > now()`（租约仍有效） | **不动**——worker 进程还活着，跨过内核重启继续执行 |
| `running` | 租约过期或缺失 | 置为 `interrupted`（需人工 resume） |
| `cancelling` | 租约过期或缺失 | 置为 `cancelled` |
| `queued` | — | **全部保持 queued**，由 worker 领取循环消费（旧 orphan/chain 分类已删除） |
| `waiting_approval` | — | **不动** |

## 运行期恢复循环（kernel 侧）

内核每 5 秒执行 `worker::run_recovery_loop` → `recover_expired_leases`：

- 租约过期的 `running` 任务 → `interrupted` + `task.lease_expired` 事件；
- 租约过期的 `cancelling` 任务 → `cancelled` + `task.lease_expired` 事件；
- 心跳超过 30 秒的 worker 行 → `offline`。

`queued` 与 `waiting_approval` 任务永远不被恢复循环触碰。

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