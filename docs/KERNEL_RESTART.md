# 内核重启与优雅退出（P0）

本文档说明 `pans-agent-osd` 内核在重启/退出时如何处理在途任务，以及如何安全地重启内核。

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

White 以内进程（in-process）方式运行 agent 任务。任务内的 agent **绝对不允许**执行
`kill <kernel pid>`、`pkill pans-agent-osd` 或直接调用重启脚本式的破坏操作——这会把自己
所在的进程杀掉，任务以崩溃收场。需要重启时，只能调用
`POST /pans/api/kernel/restart`（或 `./deploy/restart-kernel-mac.sh`）走优雅路径。

worker 与内核的完全进程隔离属于后续 P2 计划，当前版本的 P0 方案即上述优雅退出 + 守护进程。