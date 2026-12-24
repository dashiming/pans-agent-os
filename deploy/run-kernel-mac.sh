#!/bin/zsh
# Mac 内核启动：embedding 指向 Spark 的 embed 服务（tailnet），其余走默认/已有 env。
cd "$(dirname "$0")/.." || exit 1
export EMBEDDING_API_URL="${EMBEDDING_API_URL:-http://100.82.102.7:8792/v1/embeddings}"
export EMBEDDING_MODEL="${EMBEDDING_MODEL:-qwen3-embedding-0.6b}"
exec ./target/debug/pans-agent-osd