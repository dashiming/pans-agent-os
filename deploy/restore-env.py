#!/usr/bin/env python3
"""Rebuild ~/pans-agent-os/.env on Spark if it was lost.

Reuses the PostgreSQL password from the existing .env or from the running container,
recovers the Hermes API key from the Hermes config, and keeps any extra keys already present.
"""
import json
import pathlib
import re
import secrets
import subprocess

home = pathlib.Path.home()
root = home / "pans-agent-os"
envp = root / ".env"

existing = {}
if envp.exists():
    for line in envp.read_text().splitlines():
        if "=" in line and not line.startswith("#"):
            k, v = line.split("=", 1)
            existing[k] = v

pw = existing.get("POSTGRES_PASSWORD")
if not pw:
    out = subprocess.check_output(
        ["docker", "inspect", "pans-agent-os-db", "--format", "{{json .Config.Env}}"], text=True
    )
    for item in json.loads(out):
        if item.startswith("POSTGRES_PASSWORD="):
            pw = item.split("=", 1)[1]
if not pw:
    raise SystemExit("cannot determine POSTGRES_PASSWORD")

api = (existing.get("PANS_API_TOKEN") or existing.get("KERNEL_API_TOKEN")) or secrets.token_hex(20)
mcp = (existing.get("PANS_MCP_TOKEN") or existing.get("KERNEL_MCP_TOKEN")) or secrets.token_hex(20)

hermes_key = existing.get("HERMES_API_KEY")
if not hermes_key:
    cfg = home / ".hermes" / "config.yaml"
    if cfg.exists():
        m = re.search(
            r"api_server:\s*\n(?:[ \t]+.*\n)*?[ \t]+key:\s*([0-9a-fA-F]+)",
            cfg.read_text(),
        )
        if m:
            hermes_key = m.group(1)
if not hermes_key:
    raise SystemExit("cannot determine HERMES_API_KEY (set it in .env or ~/.hermes/config.yaml)")

ds = existing.get("DEEPSEEK_API_KEY")
key_file = pathlib.Path("/tmp/deepseek_key_line")
if not ds and key_file.exists():
    line = key_file.read_text().strip()
    if line.startswith("DEEPSEEK_API_KEY="):
        ds = line.split("=", 1)[1]

base = {
    "POSTGRES_PASSWORD": pw,
    "DATABASE_URL": f"postgres://pans_agent_os:{pw}@127.0.0.1:5433/pans_agent_os",
    "PANS_API_TOKEN": api,
    "PANS_MCP_TOKEN": mcp,
    "PANS_AGENT_OS_BIND": "0.0.0.0:8790",
    "HERMES_API_URL": "http://127.0.0.1:8642",
    "HERMES_API_KEY": hermes_key,
    "PI_BIN": "/home/dashi/.local/bin/pi",
    "PI_AGENT_DIR": "/home/dashi/pans-agent-os/pi-agent",
    "PI_SESSION_DIR": "/home/dashi/pans-agent-os/pi-sessions",
    "PI_PROVIDER": "dgx-qwen4",
    "PI_MODEL": "qwen4-35b-a3b",
    "PI_MODEL_BASE_URL": "http://127.0.0.1:8082/v1",
    "EMBEDDING_API_URL": "http://127.0.0.1:8792/v1/embeddings",
    "EMBEDDING_MODEL": "qwen3-embedding-0.6b",
    "CODE_DIR": "/home/dashi/pans-agent-os",
    "WORKSPACE_DIR": "/home/dashi/pans-agent-os/data/workspace",
    "ARTIFACTS_DIR": "/home/dashi/pans-agent-os/data/artifacts",
    "FRONTEND_DIR": "/home/dashi/pans-agent-os/frontend/dist",
    "RUST_LOG": "agent_osd=info,tower_http=warn",
}
if ds:
    base["DEEPSEEK_API_KEY"] = ds

merged = {**base, **existing, **{k: v for k, v in base.items() if k in ("POSTGRES_PASSWORD",) or not existing.get(k)}}
lines = [f"{k}={v}" for k, v in merged.items()]
envp.write_text("\n".join(lines) + "\n")
envp.chmod(0o600)
print("env rebuilt; tokens:", "kept" if (existing.get("PANS_API_TOKEN") or existing.get("KERNEL_API_TOKEN")) else "new")
