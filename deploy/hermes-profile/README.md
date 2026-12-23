# Hermes isolated executor profile (created with `hermes profile create pans-agent-os`)

- model: deepseek-chat (key only in profile `.env`)
- built-in toolsets: all disabled
- `platform_toolsets.cli` / `.api_server`: `[kernelos]` (explicit list; an empty list disables MCP too)
- `mcp_servers.kernelos`: url `http://127.0.0.1:8790/mcp`, Bearer PANS_MCP_TOKEN, timeout 600, sampling disabled
- `approvals.mode: manual`, memory disabled

Apply to a fresh profile on another host:
1. `hermes profile create pans-agent-os --no-alias`
2. copy `config.example.yaml` to `~/.hermes/profiles/pans-agent-os/config.yaml` and fill real keys/tokens
3. put `DEEPSEEK_API_KEY` and `API_SERVER_KEY` into `~/.hermes/profiles/pans-agent-os/.env`
4. `hermes -p pans-agent-os tools disable --platform cli <all builtins>` (already reflected in platform_toolsets)
5. the default gateway multiplexes the profile at `http://<host>:8642/p/pans-agent-os` (key = profile API_SERVER_KEY)
