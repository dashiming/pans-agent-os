#!/bin/bash
# Install Node.js (official tarball) + Pi coding agent (npmmirror) under ~/.local on Spark
set -euo pipefail
mkdir -p ~/.local ~/Downloads
cd ~/Downloads
V=$(curl -fsSL https://nodejs.org/dist/index.json | python3 -c 'import sys,json; d=json.load(sys.stdin); print(next(x["version"] for x in d if x.get("lts")))')
echo "node version: $V"
if [ ! -x "$HOME/.local/node/bin/node" ]; then
  curl -fsSL "https://nodejs.org/dist/${V}/node-${V}-linux-arm64.tar.xz" -o node.tar.xz
  mkdir -p "$HOME/.local/node"
  tar -xJf node.tar.xz -C "$HOME/.local/node" --strip-components=1
fi
export PATH="$HOME/.local/node/bin:$HOME/.local/bin:$PATH"
node --version
npm --version
npm install -g --prefix "$HOME/.local" @earendil-works/pi-coding-agent \
  --registry=https://registry.npmmirror.com --no-audit --no-fund 2>&1 | tail -3
"$HOME/.local/bin/pi" --version
