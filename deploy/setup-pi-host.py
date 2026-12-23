#!/usr/bin/env python3
"""Configure the isolated Pi agent dir + env vars on a host running pans-agent-osd."""
import json
import pathlib

home = pathlib.Path.home()
root = home / "pans-agent-os"
envp = root / ".env"
txt = envp.read_text()
env = {}
for line in txt.splitlines():
    if "=" in line and not line.startswith("#"):
        k, v = line.split("=", 1)
        env[k] = v

tok = (env.get("PANS_MCP_TOKEN") or env.get("KERNEL_MCP_TOKEN") or "")
agent_dir = root / "pi-agent"
agent_dir.mkdir(exist_ok=True)
(agent_dir / "mcp.json").write_text(
    json.dumps(
        {
            "mcpServers": {
                "kernelos": {
                    "url": "http://127.0.0.1:8790/mcp",
                    "headers": {"Authorization": "Bearer " + tok},
                }
            }
        },
        indent=2,
    )
    + "\n"
)

# Pi custom provider: DGX Spark sglang Qwen4 (OpenAI-compatible /v1)
base_url = env.get("PI_MODEL_BASE_URL", "http://127.0.0.1:8082/v1")
(agent_dir / "models.json").write_text(
    json.dumps(
        {
            "$schema": "https://pi.dev/schemas/models.schema.json",
            "providers": {
                "dgx-qwen4": {
                    "api": "openai-completions",
                    "apiKey": "none",
                    "baseUrl": base_url,
                    "models": [
                        {
                            "id": "qwen4-35b-a3b",
                            "name": "Qwen4 35B-A3B · DGX Spark",
                            "reasoning": True,
                            "input": ["text"],
                            "contextWindow": 1048576,
                            "maxTokens": 262144,
                            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                        }
                    ],
                }
            },
        },
        indent=2,
    )
    + "\n"
)
(root / "pi-sessions").mkdir(exist_ok=True)

# Preserve the model credential across re-runs.
key_file = pathlib.Path("/tmp/deepseek_key_line")
keyline = key_file.read_text().strip() if key_file.exists() else ""
ds = env.get("DEEPSEEK_API_KEY") or (
    keyline.split("=", 1)[1] if keyline.startswith("DEEPSEEK_API_KEY=") else ""
)

add = {
    "PI_BIN": "/home/dashi/.local/bin/pi",
    "PI_AGENT_DIR": "/home/dashi/pans-agent-os/pi-agent",
    "PI_SESSION_DIR": "/home/dashi/pans-agent-os/pi-sessions",
    "PI_PROVIDER": "dgx-qwen4",
    "PI_MODEL": "qwen4-35b-a3b",
    "PI_MODEL_BASE_URL": base_url,
}
lines = [
    l
    for l in txt.splitlines()
    if not l.startswith(tuple(k + "=" for k in add)) and not l.startswith("DEEPSEEK_API_KEY=")
]
if ds:
    lines.append(f"DEEPSEEK_API_KEY={ds}")
for k, v in add.items():
    lines.append(f"{k}={v}")
envp.write_text("\n".join(lines) + "\n")
envp.chmod(0o600)
if key_file.exists():
    key_file.unlink()
print("pi env + mcp.json + models.json ready (provider dgx-qwen4 ->", base_url + ")")
