#!/bin/zsh
# 请求正在运行的内核优雅重启（POST /pans/api/kernel/restart）。
# - 默认：等当前 running 任务全部结束后再退出（deferred）。
# - FORCE=1 或 --force：立即退出（不等任务）。
# 注意：本脚本只负责让内核退出；自动重启依赖 deploy/supervise-kernel-mac.sh 守护进程。
BASE="${PANS_URL:-http://127.0.0.1:8790}"
TOKEN="${PANS_API_TOKEN:-pans-dev-api-token}"
FORCE=false
if [[ "${FORCE:-}" == "1" || "$1" == "--force" ]]; then
  FORCE=true
fi
if [[ "$FORCE" == "true" ]]; then
  payload='{"force":true}'
else
  payload='{"force":false}'
fi
echo "[restart] POST $BASE/pans/api/kernel/restart  payload=$payload"
curl -sS -X POST "$BASE/pans/api/kernel/restart" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "$payload"
echo