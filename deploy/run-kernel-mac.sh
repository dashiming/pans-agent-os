#!/bin/zsh
# Mac 内核启动：embedding 指向 Spark 的 embed 服务（tailnet），其余走默认/已有 env。
cd "$(dirname "$0")/.." || exit 1
export EMBEDDING_API_URL="${EMBEDDING_API_URL:-http://100.82.102.7:8792/v1/embeddings}"
export EMBEDDING_MODEL="${EMBEDDING_MODEL:-qwen3-embedding-0.6b}"
export HOST_MONITORS="${HOST_MONITORS:-DGX Spark=dashi@100.82.102.7}"
export HERMES_API_URL="${HERMES_API_URL:-http://127.0.0.1:8642}"
# Never read credentials from home-directory dotfiles here: pass HERMES_API_KEY
# explicitly in the environment (or load the kernel's own .env in the caller).
if [[ -z "${HERMES_API_KEY:-}" ]]; then
  echo "warning: HERMES_API_KEY is unset; export it before starting the kernel" >&2
fi

exec ./target/debug/pans-agent-osd