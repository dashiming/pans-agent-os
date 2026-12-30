// Self-evolution kernel (docs/SELF_EVOLUTION.md §2/§7): daily window scheduler.
// Times are interpreted as a fixed UTC+8 offset (never the server TZ). The whole
// loop is gated by EVOLUTION_ENABLED (default off).

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, Timelike};
use serde_json::json;
use uuid::Uuid;

use crate::state::AppState;

/// Source of open evolution PRs (GitHub API). Stubbed for now — task 3/4 wire
/// the real client; tests inject `StaticPrSource`.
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

pub struct NoPrSource;

#[async_trait::async_trait]
impl PrSource for NoPrSource {
    async fn open_prs(&self) -> anyhow::Result<Vec<OpenPr>> {
        Ok(Vec::new())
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
    let prs: Arc<dyn PrSource> = Arc::new(NoPrSource);
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(e) = tick(&state, prs.as_ref()).await {
            tracing::warn!("evolution tick failed: {e:#}");
        }
    }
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
pub async fn ensure_evolution_agent(state: &AppState) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO pans_agent_profiles (id, name, kind, config, enabled) \
         VALUES ($1,$2,$3,$4,true) ON CONFLICT (id) DO NOTHING",
    )
    .bind(AGENT_ID)
    .bind("每日进化")
    .bind("session")
    .bind(json!({"agent": "evolution", "auto": true}))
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
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pans_tasks (id, agent_id, prompt, status) VALUES ($1,$2,$3,'queued')",
    )
    .bind(id)
    .bind(AGENT_ID)
    .bind(&prompt)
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
        // 12:00 UTC+8 == 04:00 UTC → open.
        assert!(window_open(&utc(2026, 12, 30, 4, 0), 12, 8));
        // 19:59 UTC+8 → still open; 20:00 UTC+8 → closed.
        assert!(window_open(&utc(2026, 12, 30, 11, 59), 12, 8));
        assert!(!window_open(&utc(2026, 12, 30, 12, 0), 12, 8));
    }

    #[test]
    fn window_open_outside_window() {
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

    #[tokio::test]
    async fn pr_source_stub_returns_open_prs() {
        let src = StaticPrSource(vec![OpenPr {
            number: 1,
            title: "t".into(),
            url: "u".into(),
            state: "open".into(),
        }]);
        let prs = src.open_prs().await.unwrap();
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[0].number, 1);
        let none = NoPrSource.open_prs().await.unwrap();
        assert!(none.is_empty());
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