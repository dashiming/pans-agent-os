# Self-Evolution Design

> Status: **draft v0.1** — design only, no code in this PR. Implementation
> dispatches to Claude Code (operator rule: coding goes through CC/Codex)
> after direction approval.

**Goal:** pans-agent-os improves itself on a fixed daily schedule: a
midnight evolution window (00:00-08:00 UTC+8) plans, researches the web,
modifies the codebases, and ships reviewable PRs; an 08:00 report —
exactly when the window closes — summarizes everything to the operator.

**Scope:** two repositories evolve together —

| Repo | Visibility | Role in evolution |
|------|-----------|-------------------|
| `pans-agent-os` (this repo) | public | Rust kernel + frontend; the control plane itself |
| `pans-agent-runtime` | private | LLM orchestration layer (retries, reasoning-effort, model routing) — **priority target** |

The embedded agent (herdr-driven Claude Code / Codex sessions, task kind
`session`) is the working instrument. The kernel stays the control plane:
scheduling, audit, memory, and guardrails are Rust; the LLM agent does the
reading and writing under those rails.

---

## 1. Design inspiration: Hermes

Hermes self-evolves through persistent memory, procedural "skills",
scheduled crons, and operator reports. We mirror the *loop*, not the
implementation:

| Hermes mechanism | pans-agent-os analog | State |
|-----------------|----------------------|-------|
| memories | `pans_memories` (hybrid vector+FTS, ingest/mine pipeline) | exists |
| skills (procedural memory) | planned: `memory_type='skill'` chunks, retrieved at task-assembly time | planned |
| cron | kernel daily evolution loop (§2) | **this design** |
| operator report | 08:00 report → operator QQ via Hermes gateway pull (§4) | **this design** |

## 2. Daily loop (all times fixed UTC+8, server-TZ independent)

Spark runs Asia/Hong_Kong, but the scheduler interprets times as a fixed
`UTC+8` offset so the schedule never drifts if the server TZ changes.

### 00:00 — evolution window opens (default 8 h, configurable)

1. New `evolution.rs` background loop (same proven pattern as
   `ingest::run_ingest` / `mine::run_mine`: `tokio::spawn` + interval +
   window check) creates one evolution task per day
   (task kind `session` → herdr agent; `agent_id = "evolution"`).
2. The task prompt is assembled by the kernel from ground truth, not
   guesswork:
   - recent task stats (`pans_tasks`: successes, failures, retries)
   - memory digest: recent `key_info` + conversation chunks (the recovery
     -digest pattern from `ingest.rs`)
   - yesterday's report + open evolution PRs (avoid duplicate work)
   - repo state: open PRs, test-suite status, TODO/FIXME density
3. The worker (CC via herdr) executes:
   - **research**: CC web tools; fallback anysearch (free tier, 1000/day);
     egress via the local clash proxy when direct routes are blocked
   - **plan → implement** on branch `evolve/YYYY-MM-DD-<topic>`
   - **gates**: `cargo check --workspace` + full test suite green
     (osd ≥35, runtime ≥38) — same rule as human development
   - **ship**: commit → push via the Spark relay retry pattern → open PR
     via GitHub API. **Never merge its own PRs.**

### 08:00 — window closes

Unfinished work stays on the branch; PR/open-state is recorded for the
report. No half-gated code ever reaches a PR. The 08:00 report moment is
exactly the window-close moment (owner decision 2026-12-30).

### 08:00 — report

Kernel assembles the report (§4) and the operator-side Hermes gateway
pulls and delivers it to QQ.

## 3. Guardrails (commercial product)

- **Branch + PR only.** The kernel's git helper refuses to push `main` in
  either repo (hard-coded refusal, not convention). The operator is the
  only merge gate — the daily report exists so merges are an informed
  10-second decision, not a blind trust exercise.
- **Test-green gate** before any PR (identical to human workflow).
- **Scope bound per PR**: max files / max LOC per evolution PR (config
  below). Oversized ideas get split across days or downgraded to issues.
- **Full audit trail**: every evolution step lands in
  `pans_tasks` / `pans_task_events` / `pans_tool_calls` (existing tables);
  outcomes become memories, so tomorrow's loop starts from what was
  learned.
- **Cost control**: kernel-side LLM calls use local models (qwen4 via
  sglang :8082 — free); web research stays inside free tiers; **no paid
  API calls without explicit operator approval** (standing rule).
- **Kill switch**: `EVOLUTION_ENABLED` env gate, default **off** — same
  pattern as `WECOM_*` / `MEMORY_QUANTIZED`. Deploying does nothing until
  the operator flips it on.

## 4. Report pipeline

- Kernel: `GET /pans/api/evolution/report` (Bearer auth, like all
  `/pans/api/*`) → JSON + markdown: yesterday's evolution PRs and states,
  test-suite deltas, memory deltas (new/ingested/mined), failed gates,
  today's intended focus.
- Delivery: the operator's Hermes gateway runs an 08:00 cron that GETs the
  report and sends it to QQ. The kernel never touches QQ credentials —
  clean separation, and the kernel stays deployable without any chat
  platform.
- The Hermes-side cron is installed when implementation lands (installing
  it now would hit an endpoint that does not exist yet).

## 5. Runtime as priority evolution target

`pans-agent-runtime` is the LLM orchestration layer — first candidates for
the evolution loop:

- retry / timeout policy experiments (backoff curves, jitter, retry caps)
- reasoning-effort heuristics per model class (the qwen `reasoning_effort`
  logic in `llm.rs`)
- output-budget management (`max_tokens`, overflow recovery — the
  context-recovery line of work)

Each runtime change ships as: runtime PR (branch → PR, operator merge) →
tag bump `v0.1.x` → osd PR updating the git-dependency tag (the existing
bump procedure). One logical change = two PRs, both gated.

## 6. Memory integration

- **Reads**: evolution reads `key_info` + recent conversation chunks as
  "what I know" (recovery-digest query pattern, `ingest.rs`).
- **Writes**: after each window, a post-mortem chunk
  (`memory_type='evolution'`: what was tried, what failed, what was
  learned) is ingested and mined like any other conversation — the loop
  compounds.
- **Planned**: `memory_type='skill'` procedural memory — distilled
  step-by-step procedures retrieved into task prompts at assembly time.
  This closes the Hermes-style learning loop inside the Rust kernel.

## 7. New kernel components (implementation sketch)

| Component | Responsibility |
|-----------|----------------|
| `evolution.rs` | daily window scheduler; prompt assembly; report assembly + `GET /pans/api/evolution/report` |
| git guard helper | branch/commit/push-relay/PR-open with hard `main`-refusal; retry loop for the flaky Spark→GitHub path |
| `main.rs` wiring | `tokio::spawn(evolution::run(...))` next to ingest/mine; route registration |
| config keys | `EVOLUTION_ENABLED` (default off), `EVOLUTION_START_HOUR=12`, `EVOLUTION_WINDOW_HOURS=8`, `EVOLUTION_REPORT_HOUR=8`, `EVOLUTION_MAX_FILES`, `EVOLUTION_MAX_LOC` |

No new crates expected: scheduling = tokio interval (existing pattern),
time = `chrono` (already in tree via sqlx), GitHub = reqwest (existing).

## 8. Implementation task outline (for CC dispatch)

1. `evolution.rs` skeleton: window scheduler + env gate + startup log
   (testable: window math as pure function, unit-tested)
2. Prompt assembly: task-stats + memory-digest queries (tests against the
   existing DB fixtures pattern)
3. Git guard helper: main-refusal + relay push + PR-open (tests: refusal
   paths, retry behavior with a stub)
4. Report endpoint + markdown/JSON rendering (route test)
5. Post-mortem memory write-back (`memory_type='evolution'`)
6. Config plumbing + docs + `EVOLUTION_ENABLED` off-by-default verification
7. Operator-side: Hermes 08:00 report cron (installed after 1-6 deploy)

Each task: TDD, green suite before commit, branch + PR per the repo rules.

## 9. Open questions for the operator

- Scope bounds: what max-files / max-LOC per daily PR feels right?
  (Suggested start: 8 files / 400 LOC.)
- Should evolution PRs be allowed to touch `migrations/` (schema changes)
  or only code/tests/docs? (Suggested start: no migrations — schema work
  stays human-only.)
- Report granularity: one summary message, or summary + PR links?
  (Suggested start: summary + links.)
