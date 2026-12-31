//! GitBest — curated open-source project catalog.
//!
//! Categories and project entries are seeded from the embedded
//! `gitbest_seed.json` (idempotent on startup). Star counts are refreshed
//! daily by the background loop via the GitHub API; every fetch failure is
//! fail-open (keep the previous value, log, never panic). The refresh path
//! goes through the `StarFetcher` trait so tests inject fakes and never
//! touch the network (same pattern as evolution.rs GitPrSource / gitguard MockGit).

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Timelike as _;
use serde_json::{json, Value};

use crate::state::AppState;

/// Embedded seed data (categories + projects). Stars are always 0 here; the
/// refresher fills real values.
pub const SEED_JSON: &str = include_str!("gitbest_seed.json");

/// Refresh schedule: once per day at 04:00 UTC+8. Fixed offset, same
/// convention as evolution::TZ so the daily slot never drifts.
pub const REFRESH_TZ: chrono::FixedOffset = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
pub const REFRESH_HOUR: u32 = 4;

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SeedCategory {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub sort: i32,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SeedProject {
    pub id: String,
    pub category_id: String,
    pub name: String,
    pub description: String,
    pub repo_url: String,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub install_hint: Option<String>,
    #[serde(default)]
    pub featured: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SeedData {
    pub categories: Vec<SeedCategory>,
    pub projects: Vec<SeedProject>,
}

impl SeedData {
    /// Parse the embedded seed JSON. Panics only on a malformed compile-time
    /// asset; the unit tests assert validity up front.
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(raw)?)
    }
}

/// Validate seed integrity: unique owner/repo ids, every category known,
/// no pre-filled star counts, repo_url matches the id.
pub fn validate_seed(seed: &SeedData) -> Result<(), String> {
    let cats: std::collections::HashSet<&str> =
        seed.categories.iter().map(|c| c.id.as_str()).collect();
    let mut ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for p in &seed.projects {
        // Finding #9: ids must be clean — no leading/trailing whitespace or
        // inner spaces. The old check only required two non-empty segments,
        // so `" EbookFoundation/free-programming-books"` slipped through and
        // would ship as a DB primary key with a leading space.
        if p.id != p.id.trim() || p.id.chars().any(char::is_whitespace) {
            return Err(format!("project id `{}` contains whitespace", p.id));
        }
        let parts: Vec<&str> = p.id.split('/').collect();
        if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
            return Err(format!("project id `{}` is not owner/repo", p.id));
        }
        if !ids.insert(p.id.as_str()) {
            return Err(format!("duplicate project id `{}`", p.id));
        }
        if !cats.contains(p.category_id.as_str()) {
            return Err(format!("project `{}` references unknown category `{}`", p.id, p.category_id));
        }
        let repo = p.id.split('/').nth(1).unwrap_or("");
        if !p.repo_url.to_lowercase().ends_with(&format!("/{}", repo.to_lowercase())) {
            return Err(format!("project `{}` repo_url does not match id", p.id));
        }
    }
    Ok(())
}

/// Apply the seed to the database. Idempotent: INSERT ... ON CONFLICT DO
/// NOTHING never overwrites an existing row (stars refreshed later survive
/// restarts). Safe to run on every startup.
pub async fn apply_seed(pool: &sqlx::PgPool, seed: &SeedData) -> anyhow::Result<usize> {
    let mut inserted = 0usize;
    for c in &seed.categories {
        let res = sqlx::query(
            "INSERT INTO pans_gitbest_categories (id, name, sort) VALUES ($1, $2, $3) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&c.id)
        .bind(&c.name)
        .bind(c.sort)
        .execute(pool)
        .await?;
        inserted += res.rows_affected() as usize;
    }
    for p in &seed.projects {
        let res = sqlx::query(
            "INSERT INTO pans_gitbest_projects \
             (id, category_id, name, description, repo_url, homepage, language, install_hint, featured) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&p.id)
        .bind(&p.category_id)
        .bind(&p.name)
        .bind(&p.description)
        .bind(&p.repo_url)
        .bind(p.homepage.as_deref())
        .bind(p.language.as_deref())
        .bind(p.install_hint.as_deref())
        .bind(p.featured)
        .execute(pool)
        .await?;
        inserted += res.rows_affected() as usize;
    }
    Ok(inserted)
}

/// Fetch a repository's star count. Returns None on any failure (no token,
/// network error, 404, bad JSON) — callers keep the previous value.
#[async_trait]
pub trait StarFetcher: Send + Sync {
    async fn fetch_stars(&self, repo: &str) -> Option<u64>;
}

/// Real implementation: GitHub GET /repos/{owner}/{repo} -> stargazers_count.
/// Token from GITHUB_TOKEN (same env as evolution.rs); never hardcoded.
/// Tests point `api` at a wiremock server; production never does.
pub struct GitHubStarFetcher {
    http: reqwest::Client,
    token: String,
    api: String,
}

impl GitHubStarFetcher {
    /// Build from the environment. Returns None when GITHUB_TOKEN is unset —
    /// the refresh loop stays disabled (fail-open, log-only).
    pub fn from_env() -> Option<Self> {
        let token = std::env::var("GITHUB_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        let api = std::env::var("GITHUB_API_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://api.github.com".to_string());
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .ok()?;
        Some(Self::new(http, token, api))
    }

    pub fn new(http: reqwest::Client, token: String, api: String) -> Self {
        Self { http, token, api: api.trim_end_matches('/').to_string() }
    }
}

#[async_trait]
impl StarFetcher for GitHubStarFetcher {
    async fn fetch_stars(&self, repo: &str) -> Option<u64> {
        let url = format!("{}/repos/{repo}", self.api);
        let resp = self
            .http
            .get(&url)
            .header("User-Agent", "pans-agent-osd")
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(&self.token)
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            tracing::warn!("gitbest refresh: {repo} returned {}", resp.status());
            return None;
        }
        let v: Value = resp.json().await.ok()?;
        v.get("stargazers_count").and_then(|x| x.as_u64())
    }
}

/// In-flight guard: a refresh pass (daily loop or manual POST) holds this
/// for its duration. A second concurrent pass is refused instead of
/// interleaving — overlapping passes could write stale star values over
/// fresher ones with a newer stars_updated_at (finding #7).
///
/// The guard is an AtomicBool rather than a Mutex<()> so a refused pass
/// never waits on the running one: the background-task caller must be able
/// to bail out immediately (and report 409) instead of blocking a worker
/// until the in-flight pass finishes.
static REFRESH_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True when a refresh pass is currently running.
pub fn refresh_in_flight() -> bool {
    REFRESH_RUNNING.load(std::sync::atomic::Ordering::Acquire)
}

/// Try to take the in-flight guard. Returns false when a refresh is already
/// running; the caller must not start a second pass in that case.
///
/// Safety: every acquire site pairs this with a `release_refresh_guard()`
/// on all exit paths (sync match arm in refresh_all_guarded; the spawned
/// task in api::gitbest_refresh releases after refresh_all returns).
pub fn try_acquire_refresh_guard() -> bool {
    REFRESH_RUNNING
        .compare_exchange(false, true, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire)
        .is_ok()
}

/// Release the in-flight guard (call when a pass finishes, however it ended).
pub fn release_refresh_guard() {
    REFRESH_RUNNING.store(false, std::sync::atomic::Ordering::Release);
}

/// Run `refresh_all` unless another refresh is already running. Returns
/// false when the call was skipped because a pass is in flight.
pub async fn refresh_all_guarded(pool: &sqlx::PgPool, fetcher: &dyn StarFetcher) -> bool {
    if !try_acquire_refresh_guard() {
        tracing::info!("gitbest refresh skipped: another refresh is in flight");
        return false;
    }
    let res = refresh_all(pool, fetcher).await;
    release_refresh_guard();
    match res {
        Ok(n) => tracing::info!("gitbest refresh: updated stars for {n} projects"),
        Err(e) => tracing::warn!("gitbest refresh failed: {e:#}"),
    }
    true
}

/// Refresh star counts for every project. Fail-open per repo: a failed fetch
/// keeps the stored value untouched. Returns the number updated.
pub async fn refresh_all(pool: &sqlx::PgPool, fetcher: &dyn StarFetcher) -> anyhow::Result<usize> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT id FROM pans_gitbest_projects")
        .fetch_all(pool)
        .await?;
    let mut updated = 0usize;
    for (id,) in rows {
        match fetcher.fetch_stars(&id).await {
            Some(stars) => {
                sqlx::query(
                    "UPDATE pans_gitbest_projects SET stars = $2, stars_updated_at = now(), updated_at = now() \
                     WHERE id = $1",
                )
                .bind(&id)
                // pans_gitbest_projects.stars is INT4 (migration 0019): bind as
                // i32 (sqlx Postgres mapping) and saturate implausibly huge
                // counts at i32::MAX instead of failing the whole refresh.
                .bind(i32::try_from(stars).unwrap_or(i32::MAX))
                .execute(pool)
                .await?;
                updated += 1;
            }
            None => {
                tracing::warn!("gitbest refresh: skipped {id} (fetch failed; keeping previous value)");
            }
        }
    }
    Ok(updated)
}

/// Pure scheduling helper: should the daily refresh run at `now_utc`?
/// True only inside the hour starting at REFRESH_HOUR UTC+8.
pub fn refresh_due(now_utc: &chrono::DateTime<chrono::Utc>) -> bool {
    now_utc.with_timezone(&REFRESH_TZ).hour() == REFRESH_HOUR
}

/// Background loop: refresh star counts once per day at 04:00 UTC+8.
/// Without a GITHUB_TOKEN the loop stays idle (logs once, fail-open).
pub async fn run(state: AppState) {
    let fetcher = match GitHubStarFetcher::from_env() {
        Some(f) => Arc::new(f),
        None => {
            tracing::info!("gitbest star refresh disabled (GITHUB_TOKEN not set)");
            return;
        }
    };
    tracing::info!("gitbest star refresh enabled: daily {:02}:00 UTC+8", REFRESH_HOUR);
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_refresh_day: Option<chrono::NaiveDate> = None;
    loop {
        ticker.tick().await;
        let now = chrono::Utc::now();
        if !refresh_due(&now) {
            continue;
        }
        let day = now.with_timezone(&REFRESH_TZ).date_naive();
        if last_refresh_day == Some(day) {
            continue;
        }
        // Only mark the day done after a refresh pass actually ran: a failed
        // pass leaves last_refresh_day unset so the loop retries on the next
        // tick (within the same 04:00 hour window) instead of waiting a day.
        // A pass skipped because another refresh is in flight also leaves the
        // day unmarked — the running pass owns this tick's refresh.
        if refresh_all_guarded(&state.pool, fetcher.as_ref()).await {
            last_refresh_day = Some(day);
        }
    }
}

// ---------------------------------------------------------------------------
// Query API
// ---------------------------------------------------------------------------

/// GET /pans/api/gitbest/categories — categories with per-category project counts.
pub async fn categories(state: &AppState) -> anyhow::Result<Value> {
    let rows: Vec<(String, String, i32, Option<i64>)> = sqlx::query_as(
        "SELECT c.id, c.name, c.sort, COUNT(p.id) \
         FROM pans_gitbest_categories c \
         LEFT JOIN pans_gitbest_projects p ON p.category_id = c.id \
         GROUP BY c.id, c.name, c.sort ORDER BY c.sort, c.id",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(json!({
        "categories": rows.into_iter().map(|(id, name, sort, count)| json!({
            "id": id, "name": name, "sort": sort, "project_count": count.unwrap_or(0),
        })).collect::<Vec<_>>(),
    }))
}

/// GET /pans/api/gitbest/projects?category=&q=&sort=stars|name&order=asc|desc
/// Defaults: all categories, sort=stars desc.
pub async fn projects(
    state: &AppState,
    category: Option<&str>,
    q: Option<&str>,
    sort: Option<&str>,
    order: Option<&str>,
) -> anyhow::Result<Value> {
    let (sort_col, dir) = project_sort_order(sort, order);
    let sql = format!(
        "SELECT p.id, p.category_id, p.name, p.description, p.repo_url, p.homepage, \
                p.language, p.stars, p.stars_updated_at, p.install_hint, p.featured, \
                c.name AS category_name \
         FROM pans_gitbest_projects p \
         JOIN pans_gitbest_categories c ON c.id = p.category_id \
         WHERE ($1::text IS NULL OR p.category_id = $1) \
           AND ($2::text IS NULL OR p.name ILIKE '%' || $2 || '%' \
                OR p.description ILIKE '%' || $2 || '%' \
                OR p.id ILIKE '%' || $2 || '%' \
                OR p.language ILIKE '%' || $2 || '%') \
         ORDER BY {sort_col} {dir}, p.id ASC"
    );
    let rows: Vec<(String, String, String, String, String, Option<String>, Option<String>, i32, Option<chrono::DateTime<chrono::Utc>>, Option<String>, bool, String)> =
        sqlx::query_as(&sql)
            .bind(category.map(|s| s.trim()).filter(|s| !s.is_empty()))
            .bind(q.map(|s| s.trim()).filter(|s| !s.is_empty()))
            .fetch_all(&state.pool)
            .await?;
    Ok(json!({
        "projects": rows.into_iter().map(|(id, category_id, name, description, repo_url, homepage, language, stars, stars_updated_at, install_hint, featured, category_name)| json!({
            "id": id,
            "category_id": category_id,
            "category_name": category_name,
            "name": name,
            "description": description,
            "repo_url": repo_url,
            "homepage": homepage,
            "language": language,
            "stars": stars,
            "stars_updated_at": stars_updated_at.map(|t| t.to_rfc3339()),
            "install_hint": install_hint,
            "featured": featured,
        })).collect::<Vec<_>>(),
    }))
}

/// Pure sort/order resolution (SQL-injectable columns are whitelisted).
pub fn project_sort_order(sort: Option<&str>, order: Option<&str>) -> (&'static str, &'static str) {
    let sort_col = match sort.unwrap_or("stars") {
        "name" => "p.name",
        _ => "p.stars",
    };
    let dir = match order.unwrap_or("desc") {
        "asc" => "ASC",
        _ => "DESC",
    };
    (sort_col, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> SeedData {
        SeedData::parse(SEED_JSON).expect("embedded seed parses")
    }

    #[test]
    fn seed_is_valid() {
        let s = seed();
        assert!(validate_seed(&s).is_ok(), "{:?}", validate_seed(&s));
        assert!(s.categories.len() >= 10, "need >= 10 categories");
        assert!(s.projects.len() >= 40, "need >= 40 projects");
    }

    #[test]
    fn seed_ids_are_owner_repo_and_unique() {
        let s = seed();
        let mut ids = std::collections::HashSet::new();
        for p in &s.projects {
            let parts: Vec<&str> = p.id.split('/').collect();
            assert_eq!(parts.len(), 2, "id {} not owner/repo", p.id);
            assert!(!parts[0].is_empty() && !parts[1].is_empty(), "empty segment in {}", p.id);
            assert!(ids.insert(p.id.clone()), "duplicate id {}", p.id);
        }
    }

    #[test]
    fn seed_categories_all_covered() {
        let s = seed();
        let cats: std::collections::HashSet<&str> = s.categories.iter().map(|c| c.id.as_str()).collect();
        for p in &s.projects {
            assert!(cats.contains(p.category_id.as_str()), "unknown category for {}", p.id);
        }
        // Every category has at least one project.
        for c in &s.categories {
            assert!(s.projects.iter().any(|p| p.category_id == c.id), "empty category {}", c.id);
        }
    }

    #[test]
    fn seed_has_no_star_numbers() {
        // Stars must stay 0 in seed data (refresh fills real values).
        let raw: Value = serde_json::from_str(SEED_JSON).unwrap();
        let projects = raw["projects"].as_array().unwrap();
        for p in projects {
            assert!(p.get("stars").is_none(), "seed must not carry stars: {}", p["id"]);
        }
    }

    #[test]
    fn validate_seed_rejects_bad_category() {
        let mut s = seed();
        s.projects[0].category_id = "nope".into();
        assert!(validate_seed(&s).is_err());
    }

    #[test]
    fn validate_seed_rejects_duplicate_ids() {
        let mut s = seed();
        let dup = s.projects[0].clone();
        s.projects.push(dup);
        assert!(validate_seed(&s).is_err());
    }

    /// Finding #9: whitespace in ids must be rejected — the seed once carried
    /// `" EbookFoundation/free-programming-books"` (leading space) past the
    /// old two-non-empty-segments check.
    #[test]
    fn validate_seed_rejects_whitespace_in_ids() {
        let mut s = seed();
        s.projects[0].id = " owner/repo".into();
        assert!(validate_seed(&s).is_err(), "leading space must be rejected");
        s.projects[0].id = "owner/repo ".into();
        assert!(validate_seed(&s).is_err(), "trailing space must be rejected");
        s.projects[0].id = "own er/repo".into();
        assert!(validate_seed(&s).is_err(), "inner space must be rejected");
        s.projects[0].id = "owner/re po".into();
        assert!(validate_seed(&s).is_err(), "inner space in repo must be rejected");
        // Sanity: the clean embedded seed still validates.
        assert!(validate_seed(&seed()).is_ok());
    }

    /// Finding #9 regression: the embedded seed must not carry any id with
    /// leading/trailing whitespace (the shipped bug was exactly that).
    #[test]
    fn seed_ids_have_no_stray_whitespace() {
        for p in seed().projects {
            assert_eq!(p.id, p.id.trim(), "id has stray whitespace: {:?}", p.id);
            assert!(!p.id.chars().any(char::is_whitespace), "id has inner whitespace: {:?}", p.id);
            assert_eq!(p.repo_url, p.repo_url.trim(), "repo_url has stray whitespace: {:?}", p.repo_url);
        }
    }

    #[test]
    fn refresh_due_hits_only_four_am_utc8() {
        // 2026-12-31 20:00 UTC = 2027-01-01 04:00 UTC+8 -> due.
        let due = chrono::DateTime::parse_from_rfc3339("2026-12-31T20:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(refresh_due(&due));
        // 2026-12-31 12:00 UTC = 20:00 UTC+8 -> not due.
        let not_due = chrono::DateTime::parse_from_rfc3339("2026-12-31T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(!refresh_due(&not_due));
        // 2026-12-31 21:59 UTC = 05:59 UTC+8 next day -> not due.
        let late = chrono::DateTime::parse_from_rfc3339("2026-12-31T21:59:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(!refresh_due(&late));
    }

    // --- refresh fail-open paths (fake fetcher, no network) ---------------

    struct FakeFetcher {
        stars: std::collections::HashMap<String, u64>,
    }

    #[async_trait]
    impl StarFetcher for FakeFetcher {
        async fn fetch_stars(&self, repo: &str) -> Option<u64> {
            self.stars.get(repo).copied()
        }
    }

    struct AlwaysFailFetcher;

    #[async_trait]
    impl StarFetcher for AlwaysFailFetcher {
        async fn fetch_stars(&self, _repo: &str) -> Option<u64> {
            None
        }
    }

    /// Fetcher-level fail-open: a fetcher returning None everywhere never
    /// yields stars; a partial map only answers known repos.
    #[tokio::test]
    async fn fetcher_fail_open_returns_none() {
        let f = AlwaysFailFetcher;
        assert_eq!(f.fetch_stars("any/repo").await, None);
        let f2 = FakeFetcher { stars: [("a/b".to_string(), 5u64)].into_iter().collect() };
        assert_eq!(f2.fetch_stars("a/b").await, Some(5));
        assert_eq!(f2.fetch_stars("x/y").await, None);
    }

    /// Finding #11: the fail-open contract must be exercised through
    /// refresh_all itself, not just the fakes. Two paths, no network:
    /// 1. Guard-held skip: with the in-flight guard already taken,
    ///    refresh_all_guarded refuses the pass (returns false) and leaves
    ///    the running pass's guard untouched.
    /// 2. Error-path release: with a lazy (unconnectable) pool,
    ///    refresh_all surfaces the DB error; the guarded wrapper must
    ///    still release the guard so a failed pass never deadlocks the
    ///    next one.
    #[tokio::test]
    async fn refresh_all_fail_open_through_guarded_wrapper() {
        let _serial = GUARD_TEST_LOCK.lock().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://invalid/invalid")
            .expect("lazy pool builds");

        // (1) Skip path — deterministic: we hold the guard ourselves, so no
        // other test can interfere with the assertion.
        while !try_acquire_refresh_guard() {
            tokio::task::yield_now().await;
        }
        assert!(!refresh_all_guarded(&pool, &AlwaysFailFetcher).await, "must skip while a pass is in flight");
        assert!(refresh_in_flight(), "the running pass still owns the guard");
        release_refresh_guard();

        // (2) Error-path release.
        assert!(refresh_all_guarded(&pool, &AlwaysFailFetcher).await, "pass ran (and failed) on the broken pool");
        assert!(!refresh_in_flight(), "guard must be released after a failed pass");
        // Direct refresh_all on the same broken pool errors (no panic).
        assert!(refresh_all(&pool, &AlwaysFailFetcher).await.is_err());
        assert!(!refresh_in_flight());
    }

    // --- GitHubStarFetcher against wiremock (no real network) --------------

    #[tokio::test]
    async fn fetcher_parses_stargazers_count() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/repos/ollama/ollama"))
            .and(wiremock::matchers::header("authorization", "Bearer ghp_test"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "id": 1, "name": "ollama", "stargazers_count": 42000u64,
            })))
            .mount(&server)
            .await;
        let fetcher = GitHubStarFetcher::new(
            reqwest::Client::new(),
            "ghp_test".into(),
            server.uri(),
        );
        assert_eq!(fetcher.fetch_stars("ollama/ollama").await, Some(42000));
    }

    #[test]
    fn project_sort_order_defaults_and_whitelist() {
        assert_eq!(project_sort_order(None, None), ("p.stars", "DESC"));
        assert_eq!(project_sort_order(Some("name"), Some("asc")), ("p.name", "ASC"));
        // Unknown values fall back to the defaults (no SQL injection surface).
        assert_eq!(project_sort_order(Some("stars; DROP TABLE"), Some("desc'--")), ("p.stars", "DESC"));
        assert_eq!(project_sort_order(Some("name"), Some("bogus")), ("p.name", "DESC"));
    }

    /// Serialize the guard-mutating tests: they share the process-global
    /// in-flight guard, so concurrent runs would race each other's
    /// acquire/release. Each test holds this mutex for its whole body.
    static GUARD_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Finding #7: the in-flight guard refuses a concurrent second pass and
    /// releases cleanly after a pass ends (no leaked lock, no deadlock).
    #[tokio::test]
    async fn refresh_guard_refuses_concurrent_passes() {
        let _serial = GUARD_TEST_LOCK.lock().await;
        // Reset to a known-free state (serialized by GUARD_TEST_LOCK).
        while !try_acquire_refresh_guard() {
            tokio::task::yield_now().await;
        }
        // A second acquire while held must fail fast (no await, no block).
        assert!(!try_acquire_refresh_guard(), "concurrent pass must be refused");
        assert!(refresh_in_flight());
        release_refresh_guard();
        assert!(!refresh_in_flight());
        // Re-acquire after release works (guard is not poisoned).
        assert!(try_acquire_refresh_guard());
        release_refresh_guard();
    }

    /// pans_gitbest_projects.stars is INT4; the refresh binds i32 and
    /// saturates values beyond i32::MAX instead of erroring the refresh.
    #[test]
    fn stars_bind_is_i32_with_saturation() {
        let bound = |stars: u64| -> i32 { i32::try_from(stars).unwrap_or(i32::MAX) };
        assert_eq!(bound(0), 0);
        assert_eq!(bound(42_000), 42_000);
        assert_eq!(bound(i32::MAX as u64), i32::MAX);
        // Absurd counts (beyond i32) saturate rather than wrap or fail.
        assert_eq!(bound((i32::MAX as u64) + 1), i32::MAX);
        assert_eq!(bound(u64::MAX), i32::MAX);
    }

    #[tokio::test]
    async fn fetcher_fail_open_on_404_and_bad_json() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/repos/o/missing"))
            .respond_with(wiremock::ResponseTemplate::new(404).set_body_string("not found"))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/repos/o/badjson"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let fetcher = GitHubStarFetcher::new(
            reqwest::Client::new(),
            "ghp_test".into(),
            server.uri(),
        );
        assert_eq!(fetcher.fetch_stars("o/missing").await, None);
        assert_eq!(fetcher.fetch_stars("o/badjson").await, None);
    }
}