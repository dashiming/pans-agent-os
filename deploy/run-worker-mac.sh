#!/bin/zsh
# Mac worker 启动：与内核同一二进制，--worker 模式（P2 任务执行进程）。
# 内核通常会自动拉起 worker（PANS_WORKER_AUTOSTART=0 可关闭）；本脚本用于手动运行。
# 单例保证：Postgres advisory lock，已有 worker 在线时本进程会立即退出。
cd "$(dirname "$0")/.." || exit 1

exec ./target/debug/pans-agent-osd --worker