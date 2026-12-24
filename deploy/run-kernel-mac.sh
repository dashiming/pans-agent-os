#!/bin/zsh
# Mac 内核启动：embedding 指向 Spark 的 embed 服务（tailnet），其余走默认/已有 env。
cd "$(dirname "$0")/.." || exit 1
export EMBEDDING_API_URL="${EMBEDDING_API_URL:-http://100.82.102.7:8792/v1/embeddings}"
export EMBEDDING_MODEL="${EMBEDDING_MODEL:-qwen3-embedding-0.6b}"
export HOST_MONITORS="${HOST_MONITORS:-DGX Spark=dashi@100.82.102.7}"
export HERMES_API_URL="${HERMES_API_URL:-http://127.0.0.1:8642}"
if [[ -z "${HERMES_API_KEY:-}" && -r "$HOME/.hermes/config.yaml" ]]; then
  HERMES_API_KEY="$(python3 -c 'import re,sys
t=open(sys.argv[1]).read()
m=re.search(r"api_server:\s*\n(?:[ \t]+.*\n)*?[ \t]+key:\s*([0-9a-fA-F]+)", t)
print(m.group(1) if m else "")' "$HOME/.hermes/config.yaml")"
  export HERMES_API_KEY
fi

exec ./target/debug/pans-agent-osd