#!/usr/bin/env python3
"""Minimal Pi RPC smoke test: prompt -> stream events -> print final assistant text."""
import json, os, re, subprocess, sys, time

prompt = sys.argv[1] if len(sys.argv) > 1 else "只回复: PI_RPC_OK"
# load DEEPSEEK_API_KEY from hermes .env for the test only
env = os.environ.copy()
if "DEEPSEEK_API_KEY" not in env:
    for line in open(os.path.expanduser("~/.hermes/.env")):
        if line.startswith("DEEPSEEK_API_KEY="):
            env["DEEPSEEK_API_KEY"] = line.split("=", 1)[1].strip()

cmd = [
    "pi", "--mode", "rpc",
    "--agent-dir", os.path.expanduser("~/agent-os/pi-agent"),
    "--provider", "deepseek", "--model", "deepseek-flash",
    "--no-builtin-tools", "--no-extensions", "--no-skills", "--no-context-files",
    "--no-session", "--offline",
]
p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, cwd="/Users/dashi/agent-os/data/workspace")
p.stdin.write((json.dumps({"id": "p1", "type": "prompt", "message": prompt}) + "\n").encode())
p.stdin.flush()

text = ""
seen = []
deadline = time.time() + 120
while time.time() < deadline:
    line = p.stdout.readline()
    if not line:
        break
    try:
        rec = json.loads(line)
    except Exception:
        continue
    t = rec.get("type")
    if t not in seen:
        seen.append(t)
    if t == "message_update":
        ev = rec.get("assistantMessageEvent") or {}
        if ev.get("type") == "text_delta":
            text += ev.get("delta", "")
    elif t == "message_end":
        m = rec.get("message") or {}
        if m.get("role") == "assistant" and not text:
            c = m.get("content")
            if isinstance(c, list):
                text = "".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    elif t == "tool_execution_start":
        seen.append("TOOL_START:" + str(rec.get("toolName")))
    elif t == "tool_execution_end":
        seen.append("TOOL_END:" + str(rec.get("toolName")))
    elif t == "agent_settled":
        break
else:
    print("TIMEOUT", file=sys.stderr)
    p.kill()

print("EVENT_TYPES:", [s for s in seen if s.startswith("TOOL") or not s.startswith("TOOL")])
print("TEXT:", text[:500])
try:
    p.stdin.close()
except Exception:
    pass
p.terminate()
