// Self-evolution kernel (docs/SELF_EVOLUTION.md §2/§7): daily window scheduler.
// Times are interpreted as a fixed UTC+8 offset (never the server TZ). The whole
// loop is gated by EVOLUTION_ENABLED (default off).

use chrono::{DateTime, FixedOffset, Timelike};
use uuid::Uuid;

use crate::state::AppState;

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
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(e) = tick(&state).await {
            tracing::warn!("evolution tick failed: {e:#}");
        }
    }
}

/// One scheduler tick: create today's evolution task when the window just opened.
pub async fn tick(state: &AppState) -> anyhow::Result<Option<Uuid>> {
    let now = chrono::Utc::now();
    if !window_open(&now, state.cfg.evolution_start_hour, state.cfg.evolution_window_hours) {
        return Ok(None);
    }
    let date = now.with_timezone(&TZ).date_naive().to_string();
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM pans_tasks WHERE agent_id = 'evolution' AND prompt LIKE $1 LIMIT 1",
    )
    .bind(format!("%[%{date}%]"))
    .fetch_optional(&state.pool)
    .await?;
    if existing.is_some() {
        return Ok(None);
    }
    let id = Uuid::new_v4();
    let prompt = format!(
        "[每日进化任务 · {date}]\n\
         你在 pans-agent-os 仓库内工作。目标: 研究并实现一个可审查的小改进（最多 {} 个文件 / {} 行）。\n\
         规则: 在分支 evolve/{date}-<topic> 上开发; cargo check --workspace + 测试全绿后才提交; \
         禁止 push main、禁止合并自己的 PR; 完成后开 PR 等人工审查。\n\
         （完整任务统计/记忆摘要/开放 PR 将在后续版本注入。）",
        state.cfg.evolution_max_files, state.cfg.evolution_max_loc
    );
    sqlx::query(
        "INSERT INTO pans_tasks (id, agent_id, prompt, status) VALUES ($1,$2,$3,'queued')",
    )
    .bind(id)
    .bind("evolution")
    .bind(&prompt)
    .execute(&state.pool)
    .await?;
    crate::events::append_event(
        &state.pool,
        id,
        "task.created",
        "evolution",
        serde_json::json!({"date": date, "source": "evolution.window"}),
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