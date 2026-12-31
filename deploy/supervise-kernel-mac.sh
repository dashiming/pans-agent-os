#!/bin/zsh
# Mac 内核守护进程：反复拉起 run-kernel-mac.sh；内核退出后 1 秒自动重启。
# 用法（日志重定向自行决定）：
#   ./deploy/supervise-kernel-mac.sh >> /private/tmp/pans-kernel.log 2>&1 &
# 配合 POST /pans/api/kernel/restart 使用：内核收到关闭信号后退出，本脚本负责把它拉回来。
cd "$(dirname "$0")/.." || exit 1
while true; do
  ./deploy/run-kernel-mac.sh
  code=$?
  echo "[supervise] kernel exited (code $code); restarting in 1s"
  sleep 1
done