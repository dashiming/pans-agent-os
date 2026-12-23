# Hermes isolated executor profile (created with `hermes profile create agentos`)

- model: deepseek-chat (key only in profile `.env`)
- built-in toolsets: all disabled
- `platform_toolsets.cli` / `.api_server`: `[kernelos]` (explicit list; an empty list disables MCP too)
- `mcp_servers.kernelos`: url `http://127.0.0.1:8790/mcp`, Bearer KERNEL_MCP_TOKEN, timeout 600, sampling disabled
- `approvals.mode: manual`, memory disabled

Apply to a fresh profile on another host:
1. `hermes profile create agentos --no-alias`
2. copy `config.example.yaml` to `~/.hermes/profiles/agentos/config.yaml` and fill real keys/tokens
3. put `DEEPSEEK_API_KEY` and `API_SERVER_KEY` into `~/.hermes/profiles/agentos/.env`
4. `hermes -p agentos tools disable --platform cli <all builtins>` (already reflected in platform_toolsets)
5. the default gateway multiplexes the profile at `http://<host>:8642/p/agentos` (key = profile API_SERVER_KEY)
