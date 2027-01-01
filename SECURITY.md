# Security Policy

Pans Agent OS treats agents as untrusted executors. The kernel is the only approval and audit
entry point, and all tool access is scoped by policy (allow / require approval / deny).

## Reporting a vulnerability

Please report security issues privately via GitHub Security Advisories
("Report a vulnerability" on the repository Security tab) rather than opening a public issue.

## Handling secrets

- Never commit `.env`, `pi-agent/`, `pi-sessions/`, `hermes-home/`, database dumps, or API keys.
  `.gitignore` blocks the runtime directories; keep it that way.
- Kernel `.env` files should be `chmod 600` and provided to `pans-agent-osd` via systemd
  `EnvironmentFile`. Agents only receive model credentials; database passwords and
  `PANS_API_TOKEN` / `PANS_MCP_TOKEN` stay in the kernel environment.
- Rotate `PANS_API_TOKEN`, `PANS_MCP_TOKEN`, and Hermes `API_SERVER_KEY` if a host or
  backup may have been exposed; `deploy/restore-env.py` can rebuild the kernel `.env` while
  preserving the PostgreSQL password.
- No deployment or smoke-test script reads secrets from home-directory dotfiles such as
  `~/.hermes/.env` or `~/.hermes/config.yaml`. `HERMES_API_KEY` and model keys are taken
  from the kernel `.env` or the process environment only.
- `EMBED_AUTH_TOKEN` is the optional Bearer token for the standalone embedding service
  (`deploy/embed-server.py`). When set, the kernel sends it only to `EMBEDDING_API_URL`;
  embedding is optional and the variable may remain unset for local unauthenticated use.

## Access-control model (summary)

- Every MCP tool declares explicit `readOnlyHint`, `destructiveHint`, `openWorldHint` and
  `idempotentHint` annotations so hosts can warn before invoking side-effecting tools.
- Code visibility: read-only `code_*` tools restricted by `CODE_ALLOW_TOP`
  (`apps`, `migrations`, `deploy`, `scripts`, `frontend`, `docs`, root docs/Cargo files) and
  blocked components (dotfiles, `.env`, `pi-agent`, `hermes-home`, `embed-*`, `data`,
  `target`, `node_modules`, auth/credential files).
- Workspace: `workspace_*` tools stay confined to `WORKSPACE_DIR` via capability-relative
  paths; `workspace_write` currently writes without a human prompt (the kernel is deployed in
  full-permission mode for trusted local agents, and the MCP tool description says so).
- `shell_exec` runs host shell commands from the workspace root and is explicitly annotated
  destructive/open-world; operators should only connect it to clients they trust.
- Full detail: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).
