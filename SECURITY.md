# Security Policy

Pans Agent OS treats agents as untrusted executors. The kernel is the only approval and audit
entry point, and all tool access is scoped by policy (allow / require approval / deny).

## Reporting a vulnerability

Please report security issues privately via GitHub Security Advisories
("Report a vulnerability" on the repository Security tab) rather than opening a public issue.

## Handling secrets

- Never commit `.env`, `pi-agent/`, `pi-sessions/`, `hermes-home/`, database dumps, or API keys.
  `.gitignore` blocks the runtime directories; keep it that way.
- Kernel `.env` files should be `chmod 600` and provided to `agent-osd` via systemd
  `EnvironmentFile`. Agents only receive model credentials; database passwords and
  `KERNEL_API_TOKEN` / `KERNEL_MCP_TOKEN` stay in the kernel environment.
- Rotate `KERNEL_API_TOKEN`, `KERNEL_MCP_TOKEN`, and Hermes `API_SERVER_KEY` if a host or
  backup may have been exposed; `deploy/restore-env.py` can rebuild the kernel `.env` while
  preserving the PostgreSQL password.

## Access-control model (summary)

- Code visibility: read-only `code_*` tools restricted by `CODE_ALLOW_TOP`
  (`apps`, `migrations`, `deploy`, `scripts`, `frontend`, `docs`, root docs/Cargo files) and
  blocked components (dotfiles, `.env`, `pi-agent`, `hermes-home`, `embed-*`, `data`,
  `target`, `node_modules`, auth/credential files).
- Workspace: `workspace_*` tools locked to `WORKSPACE_DIR`; writes require human approval.
- `shell_exec` is always denied in Phase 1.
- Full detail: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).
