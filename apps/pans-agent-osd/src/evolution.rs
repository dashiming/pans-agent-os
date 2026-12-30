// Self-evolution kernel (docs/SELF_EVOLUTION.md §2/§7): daily window scheduler.
// Times are interpreted as a fixed UTC+8 offset (never the server TZ). The whole
// loop is gated by EVOLUTION_ENABLED (default off).

// The ship path (EvolutionState fields, ship_task, extract_pr_url) is wired and
// unit-tested but has no production caller yet — the entry point that consumes
// completed evolution tasks lands after operator review. Kept, not dead-stripped.
#![allow(dead_code, reason = "evolution ship path awaits operator-reviewed wiring")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Datelike, FixedOffset, TimeZone, Timelike};
use serde_json::json;
use uuid::Uuid;

use crate::gitguard::{GitRunner, RealGit};
use crate::state::AppState;

/// Source of open evolution PRs (GitHub API). Tests inject `StaticPrSource`;
/// production uses `GitHubEvolution::pr_source` (or `empty_pr_source` when the
/// GitHub config is absent).
#[async_trait::async_trait]
pub trait PrSource: Send + Sync {
    async fn open_prs(&self) -> anyhow::Result<Vec<OpenPr>>;
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct OpenPr {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
}

pub struct StaticPrSource(pub Vec<OpenPr>);

#[async_trait::async_trait]
impl PrSource for StaticPrSource {
    async fn open_prs(&self) -> anyhow::Result<Vec<OpenPr>> {
        Ok(self.0.clone())
    }
}

pub struct EmptyPrSource;

#[async_trait::async_trait]
impl PrSource for EmptyPrSource {
    async fn open_prs(&self) -> anyhow::Result<Vec<OpenPr>> {
        Ok(Vec::new())
    }
}

/// PR creation via the GitHub REST API. The evolution loop never merges —
/// it only opens PRs for the operator to review.
#[async_trait::async_trait]
pub trait GitPrSource: Send + Sync {
    async fn create_pr(&self, branch: &str, title: &str, body: &str) -> anyhow::Result<OpenPr>;
}

/// GitHub API client for evolution PRs. Token comes from the environment
/// (GITHUB_TOKEN, never hardcoded, never ~/.git-credentials); base URL and
/// repo are operator-configurable (EVOLUTION_GITHUB_URL / EVOLUTION_GITHUB_REPO).
/// Tests point the base URL at a wiremock server; production never does.
pub struct GitHubEvolution {
    http: reqwest::Client,
    token: String,
    api: String,
    repo: String,
    git: Arc<dyn GitRunner>,
}

impl GitHubEvolution {
    pub fn new(
        http: reqwest::Client,
        token: String,
        api: String,
        repo: String,
        git: Option<Arc<dyn GitRunner>>,
    ) -> Self {
        Self {
            http,
            token,
            api: api.trim_end_matches('/').to_string(),
            repo,
            git: git.unwrap_or_else(|| Arc::new(RealGit)),
        }
    }

    pub fn from_env() -> Option<Self> {
        let token = std::env::var("GITHUB_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let api = std::env::var("EVOLUTION_GITHUB_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://api.github.com".to_string());
        let repo = std::env::var("EVOLUTION_GITHUB_REPO")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        Some(Self::new(
            reqwest::Client::new(),
            token,
            api,
            repo,
            None,
        ))
    }

    pub fn has_token(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn git(&self) -> Arc<dyn GitRunner> {
        self.git.clone()
    }

    pub fn pr_source(self: &Arc<Self>) -> Arc<dyn PrSource> {
        self.clone()
    }

    pub fn git_pr_source(self: &Arc<Self>) -> Arc<dyn GitPrSource> {
        self.clone()
    }

    async fn get_json(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .http
            .get(format!("{}{path}", self.api))
            .header("User-Agent", "pans-agent-osd")
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(&self.token)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("GitHub API {path} failed: HTTP {}", status.as_u16());
        }
        Ok(resp.json().await?)
    }

    async fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .http
            .post(format!("{}{path}", self.api))
            .header("User-Agent", "pans-agent-osd")
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("GitHub API POST {path} failed: HTTP {}", status.as_u16());
        }
        Ok(resp.json().await?)
    }
}

#[async_trait::async_trait]
impl PrSource for GitHubEvolution {
    async fn open_prs(&self) -> anyhow::Result<Vec<OpenPr>> {
        if self.token.is_empty() {
            return Ok(Vec::new());
        }
        let v = self.get_json(&format!("/repos/{}/pulls?state=open", self.repo)).await?;
        let mut out = Vec::new();
        if let Some(arr) = v.as_array() {
            for p in arr {
                out.push(OpenPr {
                    number: p.get("number").and_then(|n| n.as_u64()).unwrap_or(0),
                    title: p
                        .get("title")
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_string(),
                    url: p
                        .get("html_url")
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string(),
                    state: "open".to_string(),
                });
            }
        }
        Ok(out)
    }
}

#[async_trait::async_trait]
impl GitPrSource for GitHubEvolution {
    async fn create_pr(&self, branch: &str, title: &str, body: &str) -> anyhow::Result<OpenPr> {
        if self.token.is_empty() {
            anyhow::bail!("GITHUB_TOKEN is not set; cannot open evolution PR");
        }
        // Guard again at the boundary: even the PR path must never target main.
        if crate::gitguard::is_protected_ref(branch) {
            anyhow::bail!("git guard: refusing to open PR from protected branch '{branch}'");
        }
        let v = self
            .post_json(
                &format!("/repos/{}/pulls", self.repo),
                &json!({
                    "title": title,
                    "head": branch,
                    "base": "main",
                    "body": body,
                    "draft": true,
                }),
            )
            .await?;
        Ok(OpenPr {
            number: v.get("number").and_then(|n| n.as_u64()).unwrap_or(0),
            title: title.to_string(),
            url: v
                .get("html_url")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string(),
            state: "open".to_string(),
        })
    }
}

/// PR source used when the evolution GitHub client is not configured.
pub fn empty_pr_source() -> Arc<dyn PrSource> {
    Arc::new(EmptyPrSource)
}

/// Everything the evolution loop needs beyond AppState: PR listing, PR
/// creation and the git transport. Built once in main; tests build it with
/// wiremock-backed clients and mock git.
pub struct EvolutionState {
    pub st: AppState,
    pub prs: Arc<dyn PrSource>,
    pub pr_creator: Arc<dyn GitPrSource>,
    pub git: Arc<dyn GitRunner>,
}

impl EvolutionState {
    pub fn new(st: AppState, gh: Option<GitHubEvolution>, git: Option<Arc<dyn GitRunner>>) -> Self {
        match gh {
            Some(gh) => {
                let gh = Arc::new(gh);
                tracing::info!(
                    "evolution GitHub client enabled (repo {}, token from env)",
                    gh.repo
                );
                Self {
                    st,
                    prs: gh.pr_source(),
                    pr_creator: gh.git_pr_source(),
                    git: gh.git(),
                }
            }
            None => {
                tracing::info!(
                    "evolution GitHub client disabled (GITHUB_TOKEN / EVOLUTION_GITHUB_REPO not set)"
                );
                Self {
                    st,
                    prs: empty_pr_source(),
                    // No token: the creator errors loudly if ever invoked,
                    // so a missing config can never silently open PRs.
                    pr_creator: Arc::new(NoTokenPrCreator),
                    git: git.unwrap_or_else(|| Arc::new(RealGit)),
                }
            }
        }
    }

    pub fn from_env(st: AppState) -> Self {
        Self::new(st, GitHubEvolution::from_env(), None)
    }
}

/// Outcome of shipping an evolution task, split by step so the event log
/// and tests can tell push failures from PR-creation failures.
#[derive(Debug, PartialEq)]
pub enum ShipOutcome {
    Pushed { branch: String },
    Created { number: u64, url: String },
    Failed { step: String, error: String },
}

/// Pure PR-URL extraction: the first github.com pull-request link in the
/// worker's task result, with trailing sentence punctuation trimmed.
pub fn extract_pr_url(text: &str) -> Option<String> {
    for (i, _) in text.match_indices("https://github.com/") {
        let mut end = i + "https://github.com/".len();
        let bytes = text.as_bytes();
        while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
            end += 1;
        }
        let mut url = &text[i..end];
        while url.ends_with('.') || url.ends_with(',') || url.ends_with(';') || url.ends_with(')')
        {
            url = &url[..url.len() - 1];
        }
        if url.contains("/pull/") {
            return Some(url.to_string());
        }
    }
    None
}

/// Record the ship outcome as an `evolution.pr` event so the daily report's
/// PR section has data (build_report reads kind='evolution.pr'). `event_state`
/// is the lifecycle state stored in the payload: pushed / created / failed.
pub async fn record_pr_event(
    st: &AppState,
    task_id: Uuid,
    event_state: &str,
    payload: &serde_json::Value,
) -> anyhow::Result<()> {
    let mut p = payload.clone();
    if let Some(obj) = p.as_object_mut() {
        obj.insert("state".to_string(), json!(event_state));
    }
    crate::events::append_event(&st.pool, task_id, "evolution.pr", AGENT_ID, p).await?;
    Ok(())
}

impl EvolutionState {
    /// Ship one completed evolution task: push its branch through the git
    /// guard, then open the PR via the GitHub API. Every step outcome lands
    /// in the task event log. The caller owns task status transitions.
    pub async fn ship_task(
        &self,
        task_id: Uuid,
        branch: &str,
        title: &str,
        body: &str,
    ) -> ShipOutcome {
        if crate::gitguard::is_protected_ref(branch) {
            let err = format!("git guard: refusing to ship protected branch '{branch}'");
            let _ = record_pr_event(
                &self.st,
                task_id,
                "failed",
                &json!({"step": "guard", "branch": branch, "error": err}),
            )
            .await;
            return ShipOutcome::Failed {
                step: "guard".into(),
                error: err,
            };
        }
        if let Err(e) = crate::gitguard::push_branch(self.git.as_ref(), "origin", branch).await {
            let msg = e.to_string();
            let _ = record_pr_event(
                &self.st,
                task_id,
                "failed",
                &json!({"step": "push", "branch": branch, "error": msg}),
            )
            .await;
            return ShipOutcome::Failed {
                step: "push".into(),
                error: msg,
            };
        }
        let _ = record_pr_event(&self.st, task_id, "pushed", &json!({"branch": branch})).await;
        match self.pr_creator.create_pr(branch, title, body).await {
            Ok(pr) => {
                let _ = record_pr_event(
                    &self.st,
                    task_id,
                    "created",
                    &json!({"number": pr.number, "title": pr.title, "url": pr.url, "branch": branch}),
                )
                .await;
                ShipOutcome::Created {
                    number: pr.number,
                    url: pr.url,
                }
            }
            Err(e) => {
                let msg = e.to_string();
                let _ = record_pr_event(
                    &self.st,
                    task_id,
                    "failed",
                    &json!({"step": "pr", "branch": branch, "error": msg}),
                )
                .await;
                ShipOutcome::Failed {
                    step: "pr".into(),
                    error: msg,
                }
            }
        }
    }
}

/// PR creator used when GITHUB_TOKEN is unset — refuses instead of no-op.
struct NoTokenPrCreator;

#[async_trait::async_trait]
impl GitPrSource for NoTokenPrCreator {
    async fn create_pr(&self, _branch: &str, _title: &str, _body: &str) -> anyhow::Result<OpenPr> {
        anyhow::bail!("GITHUB_TOKEN is not set; cannot open evolution PR")
    }
}

/// Fixed UTC+8 offset: all evolution schedule times are interpreted here, so the
/// daily plan never drifts if the server timezone changes.
pub const TZ: FixedOffset = FixedOffset::east_opt(8 * 3600).unwrap();

/// Pure window math: is `now` (UTC) inside the daily evolution window?
/// `now_utc.hour()` must be UTC; the function converts to UTC+8 itself.
pub fn window_open(now_utc: &DateTime<chrono::Utc>, start_hour: u32, window_hours: u32) -> bool {
    let local = now_utc.with_timezone(&TZ);
    let hour = local.hour();
    let start = start_hour % 24;
    let len = window_hours.min(24).max(1);
    if start + len <= 24 {
        (start..start + len).contains(&hour)
    } else {
        // Window wraps past midnight.
        (start..24).contains(&hour) || (0..(start + len - 24)).contains(&hour)
    }
}

/// Background loop: open one evolution task per day when the window opens.
pub async fn run(state: AppState) {
    if !state.cfg.evolution_enabled {
        tracing::info!(
            "evolution loop disabled (set EVOLUTION_ENABLED=1 to enable; window {:02}:00 UTC+8, {}h)",
            state.cfg.evolution_start_hour,
            state.cfg.evolution_window_hours
        );
        return;
    }
    tracing::info!(
        "evolution loop enabled: window {:02}:00 UTC+8, {}h, report {:02}:00 UTC+8",
        state.cfg.evolution_start_hour,
        state.cfg.evolution_window_hours,
        state.cfg.evolution_report_hour
    );
    tracing::info!(
        "evolution requires a herdr target '{}' running a Claude Code session on the \
         worker host (see docs/SELF_EVOLUTION_IMPL.md operator checklist)",
        AGENT_ID
    );
    let evo = EvolutionState::from_env(state.clone());
    let closed = Arc::new(AtomicBool::new(false));
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(e) = tick(&state, evo.prs.as_ref()).await {
            tracing::warn!("evolution tick failed: {e:#}");
        }
        if let Err(e) = maybe_post_mortem(&state, evo.prs.as_ref(), &closed).await {
            tracing::warn!("evolution post-mortem failed: {e:#}");
        }
    }
}

/// Window-close hook: after the window has been open today and is now closed,
/// write the post-mortem memory exactly once per day.
pub async fn maybe_post_mortem(
    state: &AppState,
    prs: &dyn PrSource,
    closed: &AtomicBool,
) -> anyhow::Result<()> {
    let now = chrono::Utc::now();
    if closed.load(Ordering::SeqCst) {
        return Ok(());
    }
    let opened_today: bool = sqlx::query_scalar(
        "SELECT count(*) > 0 FROM pans_tasks WHERE agent_id = $1 AND created_at >= $2",
    )
    .bind(AGENT_ID)
    .bind(window_start_utc(&now, state.cfg.evolution_start_hour))
    .fetch_one(&state.pool)
    .await?;
    if !opened_today || window_open(&now, state.cfg.evolution_start_hour, state.cfg.evolution_window_hours)
    {
        return Ok(());
    }
    closed.store(true, Ordering::SeqCst);
    let date = now.with_timezone(&TZ).date_naive().to_string();
    let stats = fetch_task_stats(state).await.unwrap_or_default();
    let open_prs = prs.open_prs().await.unwrap_or_default();
    write_post_mortem(state, &date, &stats, &open_prs, "").await?;
    Ok(())
}

/// UTC instant when today's window opened (start_hour UTC+8), for "since" queries.
fn window_start_utc(now: &DateTime<chrono::Utc>, start_hour: u32) -> DateTime<chrono::Utc> {
    let local = now.with_timezone(&TZ);
    let day = local.date_naive();
    TZ.with_ymd_and_hms(day.year(), day.month(), day.day(), start_hour.min(23), 0, 0)
        .unwrap()
        .with_timezone(&chrono::Utc)
}

/// Evolution worker agent id (pans_agent_profiles.id; auto-created on first use).
pub const AGENT_ID: &str = "evolution";

/// Pure prompt renderer: task stats + memory digest + open PRs → prompt string.
pub fn render_prompt(
    date: &str,
    stats: &TaskStats,
    digest: &str,
    open_prs: &[OpenPr],
    max_files: i64,
    max_loc: i64,
) -> String {
    let mut out = format!(
        "[每日进化任务 · {date}]\n\
         你在 pans-agent-os 仓库内工作。目标: 研究并实现一个可审查的小改进（最多 {max_files} 个文件 / {max_loc} 行）。\n"
    );
    out.push_str(&format!(
        "\n[近期任务统计 · 近 7 天]\n成功 {} / 失败 {} / 上下文超限重试 {}\n",
        stats.completed, stats.failed, stats.recover_retries
    ));
    if !digest.trim().is_empty() {
        out.push_str("\n[记忆摘要]\n");
        out.push_str(digest.trim());
        out.push('\n');
    }
    out.push_str("\n[开放进化 PR]\n");
    if open_prs.is_empty() {
        out.push_str("（无）\n");
    } else {
        for p in open_prs {
            out.push_str(&format!("- #{} {} ({})\n", p.number, p.title, p.url));
        }
    }
    out.push_str(
        "\n规则: 在分支 evolve/<date>-<topic> 上开发; cargo check --workspace + 测试全绿后才提交; \
         禁止 push main、禁止合并自己的 PR; 完成后开 PR 等人工审查。\n",
    );
    out
}

/// Recent task stats for the prompt (last 7 days, all agents).
#[derive(Debug, Clone, Default)]
pub struct TaskStats {
    pub completed: i64,
    pub failed: i64,
    pub recover_retries: i64,
}

pub async fn fetch_task_stats(state: &AppState) -> anyhow::Result<TaskStats> {
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT \
           COUNT(*) FILTER (WHERE status = 'completed')::int8, \
           COUNT(*) FILTER (WHERE status IN ('failed','interrupted'))::int8, \
           COALESCE(SUM(recover_retry_count), 0)::int8 \
         FROM pans_tasks WHERE created_at > now() - interval '7 days'",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(TaskStats {
        completed: row.0,
        failed: row.1,
        recover_retries: row.2,
    })
}

/// Memory digest for the prompt: key_info memories first, then recent conversation
/// chunks — same query shape as the recovery digest (ingest.rs build_recall_digest).
pub async fn fetch_memory_digest(state: &AppState) -> anyhow::Result<String> {
    let key_info: Vec<(String,)> = sqlx::query_as(
        "SELECT content FROM pans_memories WHERE memory_type = 'key_info' \
         ORDER BY created_at DESC LIMIT 8",
    )
    .fetch_all(&state.pool)
    .await?;
    let mut parts: Vec<String> = key_info.into_iter().map(|(c,)| c).collect();
    let chunks: Vec<(String,)> = sqlx::query_as(
        "SELECT content FROM pans_memories WHERE source_task_id IS NOT NULL \
         ORDER BY created_at DESC LIMIT 6",
    )
    .fetch_all(&state.pool)
    .await?;
    parts.extend(chunks.into_iter().map(|(c,)| c));
    let mut out = parts.join("\n---\n");
    if out.chars().count() > 4000 {
        out = out.chars().take(4000).collect();
    }
    Ok(out)
}

/// Ensure the evolution agent profile exists (created once; operator tunes config later).
/// `cwd` points the herdr worker at the repo checkout; the herdr target itself
/// ("evolution", a Claude Code session) must exist on the Spark host — see
/// docs/SELF_EVOLUTION_IMPL.md for the operator-side setup checklist.
pub async fn ensure_evolution_agent(state: &AppState) -> anyhow::Result<()> {
    let cwd = format!("{}/pans-agent-os", state.cfg.code_dir.trim_end_matches('/'));
    sqlx::query(
        "INSERT INTO pans_agent_profiles (id, name, kind, config, enabled) \
         VALUES ($1,$2,$3,$4,true) ON CONFLICT (id) DO NOTHING",
    )
    .bind(AGENT_ID)
    .bind("每日进化")
    .bind("session")
    .bind(json!({"agent": AGENT_ID, "cwd": cwd}))
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// One scheduler tick: create today's evolution task when the window just opened.
pub async fn tick(state: &AppState, prs: &dyn PrSource) -> anyhow::Result<Option<Uuid>> {
    let now = chrono::Utc::now();
    if !window_open(&now, state.cfg.evolution_start_hour, state.cfg.evolution_window_hours) {
        return Ok(None);
    }
    let date = now.with_timezone(&TZ).date_naive().to_string();
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM pans_tasks WHERE agent_id = $1 AND prompt LIKE $2 LIMIT 1",
    )
    .bind(AGENT_ID)
    .bind(format!("%{date}%"))
    .fetch_optional(&state.pool)
    .await?;
    if existing.is_some() {
        return Ok(None);
    }
    ensure_evolution_agent(state).await?;
    let stats = fetch_task_stats(state).await?;
    let digest = fetch_memory_digest(state).await.unwrap_or_default();
    let open_prs = prs.open_prs().await.unwrap_or_default();
    let prompt = render_prompt(
        &date,
        &stats,
        &digest,
        &open_prs,
        state.cfg.evolution_max_files,
        state.cfg.evolution_max_loc,
    );
    // parent_task_id self-reference + chain_depth 1 makes the task claimable by
    // the chain dispatcher (which only picks up queued chain tasks); the
    // idempotency key guarantees one task per agent per day at the DB level.
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pans_tasks (id, agent_id, prompt, status, parent_task_id, chain_depth, idempotency_key) \
         VALUES ($1,$2,$3,'queued',$1,1,$4)",
    )
    .bind(id)
    .bind(AGENT_ID)
    .bind(&prompt)
    .bind(format!("evolution-{date}"))
    .execute(&state.pool)
    .await?;
    crate::events::append_event(
        &state.pool,
        id,
        "task.created",
        "evolution",
        json!({"date": date, "source": "evolution.window"}),
    )
    .await?;
    tracing::info!("evolution: created daily task {id} for {date}");
    Ok(Some(id))
}

/// Data needed to render the daily evolution report (fetched from DB, rendered
/// as pure JSON + markdown so the layout is unit-testable).
#[derive(Debug, Clone, Default)]
pub struct ReportData {
    /// Yesterday's evolution tasks: id, status, branch/PR refs from task events.
    pub prs: Vec<serde_json::Value>,
    /// Memory deltas over the last 24h.
    pub new_memories: i64,
    pub conversation_chunks: i64,
    pub mined: i64,
    pub evolution_memories: i64,
    /// Failed tasks in the last 24h (gate failures surface as failed tasks).
    pub failed_tasks: Vec<serde_json::Value>,
    /// Open evolution PRs (stub source today).
    pub open_prs: Vec<OpenPr>,
    /// Today's intended focus (e.g. the next planned topic).
    pub plan: String,
}

pub fn render_report_json(date: &str, d: &ReportData) -> serde_json::Value {
    json!({
        "date": date,
        "prs": d.prs,
        "memory_delta": {
            "new_memories": d.new_memories,
            "conversation_chunks": d.conversation_chunks,
            "mined": d.mined,
            "evolution": d.evolution_memories,
        },
        "failed_gates": d.failed_tasks,
        "open_prs": d.open_prs,
        "plan": d.plan,
    })
}

pub fn render_report_markdown(date: &str, d: &ReportData) -> String {
    let mut out = format!("# 进化日报 · {date}\n\n");
    out.push_str("## 昨日进化 PR\n");
    if d.prs.is_empty() {
        out.push_str("- （无）\n");
    } else {
        for p in &d.prs {
            let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let state = p.get("state").and_then(|v| v.as_str()).unwrap_or("");
            let url = p.get("url").and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!("- {title} [{state}] {url}\n"));
        }
    }
    out.push_str("\n## 记忆增量（近 24h）\n");
    out.push_str(&format!(
        "- 新记忆 {} / 对话块 {} / 挖掘 {} / 进化 {}\n",
        d.new_memories, d.conversation_chunks, d.mined, d.evolution_memories
    ));
    out.push_str("\n## 失败门禁\n");
    if d.failed_tasks.is_empty() {
        out.push_str("- （无）\n");
    } else {
        for t in &d.failed_tasks {
            let agent = t.get("agent_id").and_then(|v| v.as_str()).unwrap_or("");
            let err = t.get("error").and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!("- {agent}: {err}\n"));
        }
    }
    out.push_str("\n## 开放 PR\n");
    if d.open_prs.is_empty() {
        out.push_str("- （无）\n");
    } else {
        for p in &d.open_prs {
            out.push_str(&format!("- #{} {} ({})\n", p.number, p.title, p.url));
        }
    }
    out.push_str("\n## 今日计划\n");
    out.push_str(&format!("- {}\n", if d.plan.trim().is_empty() { "（待定）" } else { d.plan.trim() }));
    out
}

/// Pure post-mortem text assembly: what was tried / what failed / what was learned.
pub fn render_post_mortem(date: &str, stats: &TaskStats, prs: &[OpenPr], learnings: &str) -> String {
    let mut out = format!(
        "[进化回顾 · {date}]\n尝试: 创建进化任务并执行每日窗口（近 7 天任务统计: 成功 {} / 失败 {} / 超限重试 {}）。\n",
        stats.completed, stats.failed, stats.recover_retries
    );
    out.push_str(&format!("开放 PR: {}\n", if prs.is_empty() { "无".to_string() } else {
        prs.iter()
            .map(|p| format!("#{} {}", p.number, p.title))
            .collect::<Vec<_>>()
            .join(", ")
    }));
    out.push_str(&format!(
        "学到: {}\n",
        if learnings.trim().is_empty() {
            "窗口内无新增学习记录（可能未产生可审查 PR）"
        } else {
            learnings.trim()
        }
    ));
    out
}

/// Write the window post-mortem into pans_memories as a `memory_type='evolution'`
/// chunk (reuses ingest::insert_memory_src → embedding optional).
pub async fn write_post_mortem(
    state: &AppState,
    date: &str,
    stats: &TaskStats,
    prs: &[OpenPr],
    learnings: &str,
) -> anyhow::Result<Uuid> {
    let content = render_post_mortem(date, stats, prs, learnings);
    let metadata = json!({"kind": "post_mortem", "date": date});
    let (id, _embedded) = crate::ingest::insert_memory_src(
        state,
        &content,
        "evolution",
        &metadata,
        None,
        Some(AGENT_ID),
        None,
        0,
        false,
    )
    .await?;
    tracing::info!("evolution: post-mortem memory {id} written for {date}");
    Ok(id)
}

/// Fetch yesterday's evolution PR/task rows, memory deltas, failed gates and the
/// open-PR list, then render the report (JSON + markdown) for the endpoint.
pub async fn build_report(
    state: &AppState,
    prs: &dyn PrSource,
) -> anyhow::Result<(serde_json::Value, String)> {
    let today = chrono::Utc::now().with_timezone(&TZ).date_naive();
    let date = today.to_string();
    // "Yesterday" = calendar day before today in UTC+8; 00:00 of that day is both
    // the PR-task window start and the 24h delta baseline.
    let yesterday = (today.pred_opt()).unwrap_or(today);
    let y_start = TZ
        .with_ymd_and_hms(yesterday.year(), yesterday.month(), yesterday.day(), 0, 0, 0)
        .unwrap()
        .with_timezone(&chrono::Utc);

    let pr_rows: Vec<(serde_json::Value,)> = sqlx::query_as(
        "SELECT jsonb_build_object( \
           'title', COALESCE(e.payload->>'title', t.id::text), \
           'state', COALESCE(e.payload->>'state','created'), \
           'url', COALESCE(e.payload->>'url','') \
         ) FROM pans_tasks t \
         JOIN LATERAL ( \
           SELECT payload FROM pans_task_events WHERE task_id = t.id AND kind = 'evolution.pr' \
           ORDER BY seq DESC LIMIT 1 \
         ) e ON true \
         WHERE t.agent_id = $1 AND t.created_at >= $2 AND t.created_at < $3",
    )
    .bind(AGENT_ID)
    .bind(y_start)
    .bind(TZ
        .with_ymd_and_hms(today.year(), today.month(), today.day(), 0, 0, 0)
        .unwrap()
        .with_timezone(&chrono::Utc))
    .fetch_all(&state.pool)
    .await?;
    let prs_out: Vec<serde_json::Value> = pr_rows.into_iter().map(|(v,)| v).collect();

    let (new_memories, conversation_chunks, mined, evolution_memories): (i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT \
               COUNT(*)::int8, \
               COUNT(*) FILTER (WHERE source_task_id IS NOT NULL)::int8, \
               COUNT(*) FILTER (WHERE mined)::int8, \
               COUNT(*) FILTER (WHERE memory_type = 'evolution')::int8 \
             FROM pans_memories WHERE created_at >= $1",
        )
        .bind(y_start)
        .fetch_one(&state.pool)
        .await?;

    let failed_rows: Vec<(serde_json::Value,)> = sqlx::query_as(
        "SELECT jsonb_build_object('agent_id', agent_id, 'error', COALESCE(error,''), 'id', id::text) \
         FROM pans_tasks \
         WHERE status IN ('failed','interrupted') AND finished_at >= $1 \
         ORDER BY finished_at DESC LIMIT 10",
    )
    .bind(y_start)
    .fetch_all(&state.pool)
    .await?;
    let failed_tasks: Vec<serde_json::Value> = failed_rows.into_iter().map(|(v,)| v).collect();

    let open_prs = prs.open_prs().await.unwrap_or_default();
    let data = ReportData {
        prs: prs_out,
        new_memories,
        conversation_chunks,
        mined,
        evolution_memories,
        failed_tasks,
        open_prs,
        plan: String::new(),
    };
    Ok((render_report_json(&date, &data), render_report_markdown(&date, &data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<chrono::Utc> {
        chrono::Utc
            .with_ymd_and_hms(y, m, d, h, mi, 0)
            .unwrap()
    }

    #[test]
    fn window_open_inside_default_window() {
        // Default window per owner decision: 00:00-08:00 UTC+8 (start=0, len=8).
        // 00:00 UTC+8 == 16:00 UTC (Dec 29) → open.
        assert!(window_open(&utc(2026, 12, 29, 16, 0), 0, 8));
        // 07:59 UTC+8 == 23:59 UTC (Dec 29) → still open.
        assert!(window_open(&utc(2026, 12, 29, 23, 59), 0, 8));
        // 08:00 UTC+8 == 00:00 UTC (Dec 30) → closed.
        assert!(!window_open(&utc(2026, 12, 30, 0, 0), 0, 8));
        // 23:59 UTC+8 == 15:59 UTC → closed.
        assert!(!window_open(&utc(2026, 12, 30, 15, 59), 0, 8));
    }

    #[test]
    fn window_open_noon_window_still_works() {
        // Legacy noon window (start=12, len=8) regression: 12:00-20:00 UTC+8.
        // 12:00 UTC+8 == 04:00 UTC → open.
        assert!(window_open(&utc(2026, 12, 30, 4, 0), 12, 8));
        // 19:59 UTC+8 → still open; 20:00 UTC+8 → closed.
        assert!(window_open(&utc(2026, 12, 30, 11, 59), 12, 8));
        assert!(!window_open(&utc(2026, 12, 30, 12, 0), 12, 8));
        // 08:00 UTC+8 == 00:00 UTC → closed.
        assert!(!window_open(&utc(2026, 12, 30, 0, 0), 12, 8));
        assert!(!window_open(&utc(2026, 12, 30, 3, 59), 12, 8));
    }

    #[test]
    fn render_prompt_contains_all_sections() {
        let stats = TaskStats {
            completed: 5,
            failed: 2,
            recover_retries: 1,
        };
        let prs = vec![OpenPr {
            number: 7,
            title: "retry backoff tuning".into(),
            url: "https://github.com/dashiming/pans-agent-os/pull/7".into(),
            state: "open".into(),
        }];
        let p = render_prompt("2026-12-30", &stats, "关键信息A\n---\n对话块B", &prs, 8, 400);
        assert!(p.contains("[每日进化任务 · 2026-12-30]"));
        assert!(p.contains("成功 5 / 失败 2 / 上下文超限重试 1"));
        assert!(p.contains("关键信息A"));
        assert!(p.contains("对话块B"));
        assert!(p.contains("#7 retry backoff tuning"));
        assert!(p.contains("最多 8 个文件 / 400 行"));
        assert!(p.contains("禁止 push main"));
    }

    #[test]
    fn render_prompt_empty_sections() {
        let stats = TaskStats::default();
        let p = render_prompt("2026-12-30", &stats, "  ", &[], 8, 400);
        assert!(p.contains("成功 0 / 失败 0 / 上下文超限重试 0"));
        assert!(p.contains("（无）"));
        assert!(!p.contains("[记忆摘要]"));
    }

    #[test]
    fn report_markdown_renders_all_sections() {
        let d = ReportData {
            prs: vec![json!({"title": "retry tuning", "state": "merged", "url": "https://x/1"})],
            new_memories: 12,
            conversation_chunks: 9,
            mined: 3,
            evolution_memories: 1,
            failed_tasks: vec![json!({"agent_id": "evolution", "error": "gate: tests red"})],
            open_prs: vec![OpenPr {
                number: 4,
                title: "overflow recovery".into(),
                url: "https://x/4".into(),
                state: "open".into(),
            }],
            plan: "runtime retry backoff".into(),
        };
        let md = render_report_markdown("2026-12-30", &d);
        assert!(md.contains("# 进化日报 · 2026-12-30"));
        assert!(md.contains("## 昨日进化 PR"));
        assert!(md.contains("retry tuning [merged] https://x/1"));
        assert!(md.contains("新记忆 12 / 对话块 9 / 挖掘 3 / 进化 1"));
        assert!(md.contains("evolution: gate: tests red"));
        assert!(md.contains("#4 overflow recovery"));
        assert!(md.contains("runtime retry backoff"));

        let j = render_report_json("2026-12-30", &d);
        assert_eq!(j["date"], json!("2026-12-30"));
        assert_eq!(j["memory_delta"]["new_memories"], json!(12));
        assert_eq!(j["prs"][0]["title"], json!("retry tuning"));
        assert_eq!(j["failed_gates"][0]["agent_id"], json!("evolution"));
        assert_eq!(j["plan"], json!("runtime retry backoff"));
    }

    #[test]
    fn report_renders_empty_state() {
        let d = ReportData::default();
        let md = render_report_markdown("2026-12-30", &d);
        assert!(md.contains("（无）"));
        assert!(md.contains("（待定）"));
        let j = render_report_json("2026-12-30", &d);
        assert_eq!(j["prs"], json!([]));
        assert_eq!(j["memory_delta"]["mined"], json!(0));
    }

    #[test]
    fn post_mortem_renders_sections() {
        let stats = TaskStats {
            completed: 3,
            failed: 1,
            recover_retries: 0,
        };
        let prs = vec![OpenPr {
            number: 9,
            title: "digest dedup".into(),
            url: "u".into(),
            state: "open".into(),
        }];
        let m = render_post_mortem("2026-12-30", &stats, &prs, "学会拆分大改动");
        assert!(m.contains("[进化回顾 · 2026-12-30]"));
        assert!(m.contains("成功 3 / 失败 1 / 超限重试 0"));
        assert!(m.contains("#9 digest dedup"));
        assert!(m.contains("学会拆分大改动"));

        let empty = render_post_mortem("2026-12-30", &TaskStats::default(), &[], "");
        assert!(empty.contains("开放 PR: 无"));
        assert!(empty.contains("窗口内无新增学习记录"));
    }

    #[tokio::test]
    async fn github_evolution_lists_open_prs() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/repos/o/r/pulls"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!([
                {"number": 1, "title": "t", "html_url": "https://x/1"},
                {"number": 2, "title": "u", "html_url": "https://x/2"},
            ])))
            .mount(&server).await;
        let http = reqwest::Client::new();
        let gh = Arc::new(GitHubEvolution::new(http, "tok".into(), server.uri(), "o/r".into(), None));
        let prs = gh.pr_source().open_prs().await.unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].number, 1);
        assert_eq!(prs[0].title, "t");
        assert_eq!(prs[0].url, "https://x/1");
        assert_eq!(prs[0].state, "open");
    }

    #[tokio::test]
    async fn github_evolution_creates_pr_with_bearer_token() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/repos/o/r/pulls"))
            .and(wiremock::matchers::header("authorization", "Bearer ghp_test"))
            .respond_with(wiremock::ResponseTemplate::new(201).set_body_json(json!({
                "number": 42,
                "html_url": "https://github.com/o/r/pull/42",
            })))
            .mount(&server).await;
        let http = reqwest::Client::new();
        let gh = Arc::new(GitHubEvolution::new(http, "ghp_test".into(), server.uri(), "o/r".into(), None));
        let pr = gh
            .git_pr_source()
            .create_pr("evolve/2026-12-30-x", "title", "body")
            .await
            .unwrap();
        assert_eq!(pr.number, 42);
        assert_eq!(pr.url, "https://github.com/o/r/pull/42");
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 1);
        let body: serde_json::Value = sent[0].body_json().unwrap();
        assert_eq!(body["head"], json!("evolve/2026-12-30-x"));
        assert_eq!(body["base"], json!("main"));
        assert_eq!(body["title"], json!("title"));
        assert_eq!(body["draft"], json!(true));
    }

    #[tokio::test]
    async fn github_evolution_without_token_refuses_and_errors() {
        let http = reqwest::Client::new();
        let gh = Arc::new(GitHubEvolution::new(http, String::new(), String::new(), String::new(), None));
        assert!(!gh.has_token());
        // Listing falls back to empty rather than failing the prompt assembly.
        assert!(gh.pr_source().open_prs().await.unwrap().is_empty());
        // Creating without a token must fail loudly, never hit the network.
        let err = gh
            .git_pr_source()
            .create_pr("evolve/x", "t", "b")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("GITHUB_TOKEN"));
    }

    #[test]
    fn evolution_task_insert_carries_dispatch_columns() {
        // The window-created task must be dispatchable by the chain dispatcher
        // (parent_task_id self-reference + chain_depth 1) and idempotent per day.
        let sql = include_str!("evolution.rs");
        let insert = sql
            .split("INSERT INTO pans_tasks (id, agent_id, prompt, status, parent_task_id, chain_depth, idempotency_key)")
            .nth(1)
            .expect("evolution task INSERT must carry dispatch columns");
        let insert: String = insert.chars().take(200).collect();
        assert!(insert.contains("VALUES ($1,$2,$3,'queued',$1,1,$4)"));
    }

    #[test]
    fn pr_url_detection_from_task_result() {
        let r = "done\nPR: https://github.com/o/r/pull/42\nthanks";
        assert_eq!(extract_pr_url(r), Some("https://github.com/o/r/pull/42".to_string()));
        assert_eq!(extract_pr_url("no link here"), None);
        assert_eq!(extract_pr_url("https://evil.com/o/r/pull/1"), None);
        // Trailing punctuation is not part of the URL.
        let r2 = "see https://github.com/o/r/pull/7.";
        assert_eq!(extract_pr_url(r2), Some("https://github.com/o/r/pull/7".to_string()));
    }

    #[test]
    fn window_uses_fixed_offset_not_local_tz() {
        // Same instant, but interpreted at different UTC hours: 04:30 UTC = 12:30 UTC+8 (open),
        // while 02:30 UTC = 10:30 UTC+8 (closed). Pure function of the instant + config only.
        assert!(window_open(&utc(2026, 12, 30, 4, 30), 12, 8));
        assert!(!window_open(&utc(2026, 12, 30, 2, 30), 12, 8));
    }

    #[test]
    fn window_wraps_past_midnight() {
        // start=22, window=4 → 22:00-02:00 UTC+8.
        // 23:00 UTC+8 = 15:00 UTC → open.
        assert!(window_open(&utc(2026, 12, 30, 15, 0), 22, 4));
        // 01:00 UTC+8 (Dec 31) = 17:00 UTC Dec 30 → open.
        assert!(window_open(&utc(2026, 12, 30, 17, 0), 22, 4));
        // 03:00 UTC+8 = 19:00 UTC → closed.
        assert!(!window_open(&utc(2026, 12, 30, 19, 0), 22, 4));
        // 21:00 UTC+8 = 13:00 UTC → closed.
        assert!(!window_open(&utc(2026, 12, 30, 13, 0), 22, 4));
    }

}