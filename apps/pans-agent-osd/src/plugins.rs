use anyhow::bail;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::state::AppState;

#[derive(Clone)]
pub struct PluginManager {
    magpie: Arc<Mutex<MagpieCache>>,
    nanochat: Arc<Mutex<NanochatCache>>,
    autoresearch: Arc<Mutex<NanochatCache>>,
    pi_web: Arc<Mutex<NanochatCache>>,
    pi_web_process: Arc<Mutex<Option<tokio::process::Child>>>,
}

#[derive(Clone, Default)]
struct NanochatCache {
    latest_commit: Option<String>,
    latest_commit_at: Option<String>,
    checked_at: Option<String>,
    last_error: Option<String>,
}

#[derive(Clone, Default)]
struct MagpieCache {
    latest_version: Option<String>,
    checked_at: Option<String>,
    last_error: Option<String>,
    last_update: Option<Value>,
    updating: bool,
}

impl PluginManager {
    pub fn new() -> Self {
        Self {
            magpie: Arc::new(Mutex::new(MagpieCache::default())),
            nanochat: Arc::new(Mutex::new(NanochatCache::default())),
            autoresearch: Arc::new(Mutex::new(NanochatCache::default())),
            pi_web: Arc::new(Mutex::new(NanochatCache::default())),
            pi_web_process: Arc::new(Mutex::new(None)),
        }
    }
}

fn default_manifest(id: &str) -> Value {
    match id {
        "herdr" => json!({
            "id": "herdr", "name": "Herdr", "kind": "terminal-agent-core", "version": "0.9.5",
            "description": "Herdr 终端 Agent 舰队核心", "source": "built-in",
            "upstream": "herdrdev/herdr", "update_url": "https://herdr.dev/latest.json",
            "bin_env": "HERDR_BIN", "capabilities": ["agent-fleet","terminal-session","task-dispatch","core-update"]
        }),
        "obscura" => json!({
            "id": "obscura", "name": "Obscura", "kind": "headless-browser", "version": "0.3.0",
            "description": "Obscura 无头浏览器引擎：为 Agent 提供网页渲染、抓取与截图能力", "source": "built-in",
            "upstream": "h4ckf0r0day/obscura", "update_url": "https://api.github.com/repos/h4ckf0r0day/obscura/releases/latest",
            "bin_env": "OBSCURA_BIN", "capabilities": ["web-fetch","web-screenshot","cdp-endpoint","core-update"]
        }),
        "magpie" => json!({
            "id": "magpie", "name": "Magpie", "kind": "model-gateway", "version": "0.1.6653",
            "description": "Magpie 本地模型网关", "source": "built-in",
            "upstream": "yetone/magpie", "update_url": "https://api.github.com/repos/yetone/magpie/releases/latest",
            "bin_env": "MAGPIE_BIN", "capabilities": ["model-gateway","usage-stats","agent-model-config","core-update"]
        }),
        "nanochat" => json!({
            "id": "nanochat", "name": "Nanochat", "kind": "llm-training-harness", "version": "0.1.0",
            "description": "Karpathy nanochat 最小可改的 LLM 训练/推理 harness（源码管理，训练接口待接入）",
            "source": "built-in",
            "upstream": "karpathy/nanochat", "repo_url": "https://github.com/karpathy/nanochat",
            "update_url": "https://api.github.com/repos/karpathy/nanochat/commits/master",
            "bin_env": "NANOCHAT_DIR",
            "capabilities": ["llm-training-harness","llm-inference-cli","research","source-checkout"]
        }),
        "autoresearch" => json!({
            "id": "autoresearch", "name": "Autoresearch", "kind": "autonomous-research-harness", "version": "0.1.0",
            "description": "Karpathy autoresearch：AI agent 自动修改 train.py、跑固定 5 分钟单 GPU 训练并按 val_bpb 筛选实验（源码管理，训练接口待接入）",
            "source": "built-in",
            "upstream": "karpathy/autoresearch", "repo_url": "https://github.com/karpathy/autoresearch",
            "update_url": "https://api.github.com/repos/karpathy/autoresearch/commits/master",
            "bin_env": "AUTORESEARCH_DIR",
            "capabilities": ["autonomous-research","llm-training-harness","program-md","source-checkout"]
        }),
        "pi-web" => json!({
            "id": "pi-web", "name": "Pi Web", "kind": "coding-agent-web-ui", "version": "0.1.0",
            "description": "Pi Web：Pi coding agent 的本地 Web UI（浏览/恢复会话、运行 agent、配置模型、查看项目文件）",
            "source": "built-in",
            "upstream": "agegr/pi-web", "repo_url": "https://github.com/agegr/pi-web",
            "update_url": "https://api.github.com/repos/agegr/pi-web/commits/main",
            "bin_env": "PI_WEB_BIN",
            "capabilities": ["source-management","web-ui"]
        }),
        // Registered repos (owner/repo or slug): registry-only placeholder.
        // Real catalog metadata is merged in by status() from the registry row.
        _ => {
            let (owner, repo) = id.split_once('/').unwrap_or(("", id));
            json!({
                "id": id, "name": repo, "kind": "registered-repo",
                "description": format!("已登记的开源仓库 {id}(仅登记,不安装代码)"),
                "source": "gitbest-registry", "upstream": id,
                "repo_url": format!("https://github.com/{id}"),
                "owner": owner, "capabilities": ["registry-only"],
            })
        }
    }
}

fn read_manifest(plugin_dir: &str, id: &str) -> Value {
    let path = Path::new(plugin_dir).join(id).join("plugin.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| default_manifest(id))
}

/// Built-in plugin ids with real status plumbing (herdr, magpie). Everything
/// else in the pans_plugins registry is a GitBest-registered repo (or a
/// hand-registered slug): registry-only, no code install.
fn is_builtin_plugin(id: &str) -> bool {
    matches!(id, "herdr" | "magpie" | "nanochat" | "autoresearch" | "pi-web")
}

async fn registry_rows(state: &AppState) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    let rows: Vec<(String, bool, Value, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        // last_checked_at is TIMESTAMPTZ: decode via ::text (sqlx cannot map
        // timestamptz bytes to String directly; the failure used to sink the
        // whole registry and hide registered plugins from the list).
        "SELECT id, enabled, config, installed_version, last_checked_at::text, last_error FROM pans_plugins",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    for (id, enabled, config, installed_version, last_checked_at, last_error) in rows {
        out.insert(id, json!({
            "enabled": enabled,
            "config": config,
            "installed_version": installed_version,
            "last_checked_at": last_checked_at,
            "last_error": last_error,
        }));
    }
    out
}

async fn version_from_bin(bin: &str) -> Option<String> {
    let out = tokio::process::Command::new(bin).arg("--version").output().await.ok()?;
    let text = format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    for tok in text.split_whitespace() {
        let t = tok.trim_start_matches('v');
        if t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
            && t.contains('.')
            && t.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            return Some(t.to_string());
        }
    }
    None
}

async fn magpie_latest(state: &AppState) -> anyhow::Result<String> {
    let repo = state.cfg.magpie_release_repo.trim();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let bytes = crate::http::get_bytes(&url, 25, 2 * 1024 * 1024).await?;
    let v: Value = serde_json::from_slice(&bytes)?;
    v.get("tag_name")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().trim_start_matches('v').to_string())
        .ok_or_else(|| anyhow::anyhow!("magpie release manifest missing tag_name"))
}

fn nanochat_dir(state: &AppState) -> PathBuf {
    std::env::var("NANOCHAT_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&state.cfg.plugin_dir).join("nanochat"))
}

async fn git_head_short(dir: &Path) -> Option<String> {
    let out = tokio::process::Command::new("git")
        .arg("-C").arg(dir)
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .await
        .ok()?;
    if !out.status.success() { return None; }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

async fn git_head_date(dir: &Path) -> Option<String> {
    let out = tokio::process::Command::new("git")
        .arg("-C").arg(dir)
        .args(["log", "-1", "--format=%cI"])
        .output()
        .await
        .ok()?;
    if !out.status.success() { return None; }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

async fn git_remote_head(repo_url: &str, branch: &str) -> anyhow::Result<(String, Option<String>)> {
    // Use git ls-remote instead of the GitHub REST API: no unauthenticated
    // rate limit (60/h) and it honors the caller's git proxy configuration.
    let refspec = format!("refs/heads/{branch}");
    let out = tokio::process::Command::new("git")
        .args(["ls-remote", repo_url, &refspec])
        .output()
        .await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("git ls-remote {repo_url} failed: {}", err.lines().last().unwrap_or("unknown error"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let sha = text
        .split_whitespace()
        .next()
        .filter(|s| s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow::anyhow!("{repo_url} ls-remote returned no {branch} commit"))?;
    Ok((sha, None))
}

async fn nanochat_latest(_state: &AppState) -> anyhow::Result<(String, Option<String>)> {
    git_remote_head("https://github.com/karpathy/nanochat.git", "master").await
}

async fn autoresearch_latest(_state: &AppState) -> anyhow::Result<(String, Option<String>)> {
    git_remote_head("https://github.com/karpathy/autoresearch.git", "master").await
}

fn autoresearch_dir(state: &AppState) -> PathBuf {
    std::env::var("AUTORESEARCH_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&state.cfg.plugin_dir).join("autoresearch"))
}

fn pi_web_dir(state: &AppState) -> PathBuf {
    std::env::var("PI_WEB_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&state.cfg.plugin_dir).join("pi-web"))
}

async fn pi_web_latest(_state: &AppState) -> anyhow::Result<(String, Option<String>)> {
    git_remote_head("https://github.com/agegr/pi-web.git", "main").await
}

fn pi_web_port() -> u16 {
    std::env::var("PI_WEB_PORT")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(30141)
}

fn pi_web_url() -> String {
    format!("http://127.0.0.1:{}", pi_web_port())
}

async fn pi_web_port_open() -> bool {
    tokio::net::TcpStream::connect(("127.0.0.1", pi_web_port())).await.is_ok()
}

/// Running = something serving our port. Prefer that over the managed-child
/// handle: the UI may have been started outside Pans, and a crashed launcher
/// must not report a stale pid as running.
async fn pi_web_running() -> bool {
    pi_web_port_open().await
}

async fn tail_file(path: &Path, max_bytes: usize) -> String {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).to_string(),
        Err(_) => return "(no log)".to_string(),
    };
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

pub async fn pi_web_start(state: &AppState) -> anyhow::Result<Value> {
    let dir = pi_web_dir(state);
    let has_bin = dir.join("package.json").is_file() && dir.join("bin").join("pi-web.js").is_file();
    let built = dir.join("node_modules").is_dir() && dir.join(".next").is_dir();
    if !has_bin || !built {
        bail!("pi-web 未安装依赖或未构建，请在源码目录运行 npm install && npm run build");
    }
    let url = pi_web_url();
    if pi_web_running().await {
        return Ok(json!({
            "started": false,
            "running": true,
            "url": url,
            "message": "Pi Web 已在运行",
        }));
    }
    let log_path = dir.join("pi-web.log");
    let log = std::fs::File::create(&log_path)
        .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", log_path.display()))?;
    let mut cmd = tokio::process::Command::new("node");
    cmd.arg("bin/pi-web.js")
        .arg("--no-open")
        .current_dir(&dir)
        .env("PI_WEB_NO_OPEN", "1")
        .env("PI_WEB_SKIP_VERSION_CHECK", "1")
        .env("PORT", pi_web_port().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log.try_clone()?))
        .stderr(std::process::Stdio::from(log))
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let pid = child.id();
    {
        let mut slot = state.plugins.pi_web_process.lock().await;
        *slot = Some(child);
    }
    // pi-web exits when its IPC channel to the launcher closes (SIGKILL
    // included), so kill_on_drop plus this wait covers the server lifecycle.
    let mut ready = pi_web_running().await;
    for _ in 0..200 {
        if ready { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let exited = {
            let mut slot = state.plugins.pi_web_process.lock().await;
            match slot.as_mut() {
                Some(c) => c.try_wait().ok().flatten().is_some(),
                None => true,
            }
        };
        if exited {
            let tail = tail_file(&log_path, 2000).await;
            *state.plugins.pi_web_process.lock().await = None;
            bail!("pi-web 启动失败，日志末尾：\n{tail}");
        }
        ready = pi_web_running().await;
    }
    if !ready {
        if let Some(mut child) = state.plugins.pi_web_process.lock().await.take() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        let tail = tail_file(&log_path, 2000).await;
        bail!("pi-web 启动超时（20s 未监听端口 {}），日志末尾：\n{tail}", pi_web_port());
    }
    Ok(json!({
        "started": true,
        "running": true,
        "url": url,
        "pid": pid,
        "message": format!("Pi Web 已启动：{url}"),
    }))
}

pub async fn pi_web_stop(state: &AppState) -> anyhow::Result<Value> {
    let dir = pi_web_dir(state);
    let url = pi_web_url();
    if let Some(mut child) = {
        let mut slot = state.plugins.pi_web_process.lock().await;
        slot.take()
    } {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    for _ in 0..80 {
        if !pi_web_port_open().await {
            return Ok(json!({
                "stopped": true,
                "running": false,
                "url": url,
                "message": "Pi Web 已停止",
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    // Port still serving: the server was started outside Pans (no managed
    // child). Ask its own CLI to stop it via the run record.
    if dir.join("bin").join("pi-web.js").is_file() {
        let _ = tokio::process::Command::new("node")
            .arg("bin/pi-web.js")
            .args(["stop", "--port", &pi_web_port().to_string()])
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
        for _ in 0..80 {
            if !pi_web_port_open().await {
                return Ok(json!({
                    "stopped": true,
                    "running": false,
                    "url": url,
                    "message": "Pi Web 已停止（外部进程）",
                }));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    bail!("Pi Web 仍在 {url} 上运行，无法停止");
}

async fn git_harness_update(label: &str, dir: &Path, repo_url: &str, branch: &str, force: bool) -> anyhow::Result<Value> {
    let dir = dir.to_path_buf();
    let is_git = dir.join(".git").exists();
    if !is_git && dir.exists() {
        let non_empty = std::fs::read_dir(&dir).map(|mut it| it.next().is_some()).unwrap_or(false);
        if non_empty {
            bail!("{label} dir {} exists but is not a git checkout", dir.display());
        }
    }
    let before = if is_git { git_head_short(&dir).await } else { None };
    if !is_git {
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let out = tokio::process::Command::new("git")
            .args(["clone", "--depth", "1", "--branch", branch, repo_url])
            .arg(&dir)
            .output()
            .await?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("git clone {label} failed: {}", err.lines().last().unwrap_or("unknown error"));
        }
    } else {
        if !force {
            let st = tokio::process::Command::new("git")
                .arg("-C").arg(&dir)
                .args(["status", "--porcelain"])
                .output()
                .await?;
            if !st.stdout.is_empty() {
                bail!("{label} checkout has local changes; pass force=true to reset");
            }
        }
        let fetch = tokio::process::Command::new("git")
            .arg("-C").arg(&dir)
            .args(["fetch", "--depth", "1", "origin", branch])
            .output()
            .await?;
        if !fetch.status.success() {
            let err = String::from_utf8_lossy(&fetch.stderr);
            bail!("git fetch {label} failed: {}", err.lines().last().unwrap_or("unknown error"));
        }
        let reset = tokio::process::Command::new("git")
            .arg("-C").arg(&dir)
            .args(["reset", "--hard", "FETCH_HEAD"])
            .output()
            .await?;
        if !reset.status.success() {
            let err = String::from_utf8_lossy(&reset.stderr);
            bail!("git reset {label} failed: {}", err.lines().last().unwrap_or("unknown error"));
        }
    }
    let after = git_head_short(&dir).await;
    let updated = before != after;
    Ok(json!({
        "updated": updated,
        "installed": true,
        "from_version": before,
        "to_version": after,
        "dir": dir.display().to_string(),
        "message": if !updated { format!("{label} 源码已是最新") }
            else { format!("{label} 源码已同步：{}", after.clone().unwrap_or_default()) },
    }))
}

pub async fn status(state: &AppState, id: &str) -> anyhow::Result<Value> {
    let registry = registry_rows(state).await;
    let registered = registry.contains_key(id);
    // Registered repos (GitBest or hand-registered) carry their manifest in
    // the registry row's config; built-ins and unknown ids use the
    // on-disk/default manifest.
    // create() stores catalog metadata at config.manifest; surfaces it as the
    // manifest for registered repos. Built-ins keep their real manifests.
    let reg_manifest = registry
        .get(id)
        .and_then(|r| r.get("config"))
        .and_then(|c| c.get("manifest"))
        .filter(|m| m.is_object())
        .cloned();
    let manifest = match reg_manifest {
        Some(cfg) if !is_builtin_plugin(id) => cfg,
        _ => read_manifest(&state.cfg.plugin_dir, id),
    };
    let reg = registry.get(id).cloned().unwrap_or_else(|| json!({"enabled": true, "config": {}}));
    let enabled = reg.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let mut base = json!({
        "id": id,
        "manifest": manifest,
        "enabled": enabled,
        "registered": registered,
        "registry": reg,
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    });
    match id {
        "herdr" => {
            let mut s = state.herdr.status().await;
            if let (Some(obj), true) = (s.as_object_mut(), true) {
                obj.insert("enabled".into(), json!(enabled));
            }
            base["plugin"] = s;
        }
        "magpie" => {
            let mut gateway = crate::models::magpie_status(state).await.unwrap_or_else(|_| json!({"online": false}));
            let cli_version = version_from_bin(&state.cfg.magpie_bin).await;
            let cache = state.plugins.magpie.lock().await;
            let latest = cache.latest_version.clone();
            let checked_at = cache.checked_at.clone();
            let last_error = cache.last_error.clone();
            let last_update = cache.last_update.clone();
            let updating = cache.updating;
            drop(cache);
            let update_available = match (&cli_version, &latest) {
                (Some(c), Some(l)) => c != l,
                (None, Some(_)) => true,
                _ => false,
            };
            if let Some(obj) = gateway.as_object_mut() {
                obj.insert("enabled".into(), json!(enabled));
                obj.insert("cli_bin".into(), json!(state.cfg.magpie_bin));
                obj.insert("cli_version".into(), json!(cli_version));
                obj.insert("latest_version".into(), json!(latest));
                obj.insert("checked_at".into(), json!(checked_at));
                obj.insert("last_error".into(), json!(last_error));
                obj.insert("last_update".into(), json!(last_update));
                obj.insert("updating".into(), json!(updating));
                obj.insert("update_available".into(), json!(update_available));
            }
            base["plugin"] = gateway;
        }
        "obscura" => {
            let mut s = state.obscura.status().await;
            if let Some(obj) = s.as_object_mut() {
                obj.insert("enabled".into(), json!(enabled));
            }
            base["plugin"] = s;
        }
        "nanochat" => {
            let dir = nanochat_dir(state);
            let installed = dir.join("pyproject.toml").is_file()
                && dir.join("scripts").join("base_train.py").is_file();
            let commit = if installed { git_head_short(&dir).await } else { None };
            let commit_date = if installed { git_head_date(&dir).await } else { None };
            let venv = dir.join(".venv").join("bin").join("python").exists();
            let uv_version = version_from_bin("uv").await;
            let cache = state.plugins.nanochat.lock().await;
            let latest = cache.latest_commit.clone();
            let latest_at = cache.latest_commit_at.clone();
            let checked_at = cache.checked_at.clone();
            let last_error = cache.last_error.clone();
            drop(cache);
            let update_available = match (&commit, &latest) {
                (Some(c), Some(l)) => !(l.starts_with(c.as_str()) || c.starts_with(l.as_str())),
                (None, Some(_)) => installed,
                _ => false,
            };
            base["plugin"] = json!({
                "dir": dir.display().to_string(),
                "installed": installed,
                "commit": commit,
                "commit_date": commit_date,
                "venv": venv,
                "uv_version": uv_version,
                "latest_commit": latest,
                "latest_commit_at": latest_at,
                "checked_at": checked_at,
                "last_error": last_error,
                "update_available": update_available,
                "training_available": false,
            });
        }
        "autoresearch" => {
            let dir = autoresearch_dir(state);
            let installed = dir.join("pyproject.toml").is_file()
                && dir.join("train.py").is_file()
                && dir.join("program.md").is_file()
                && dir.join("prepare.py").is_file();
            let commit = if installed { git_head_short(&dir).await } else { None };
            let commit_date = if installed { git_head_date(&dir).await } else { None };
            let venv = dir.join(".venv").join("bin").join("python").exists();
            let uv_version = version_from_bin("uv").await;
            let cache = state.plugins.autoresearch.lock().await;
            let latest = cache.latest_commit.clone();
            let latest_at = cache.latest_commit_at.clone();
            let checked_at = cache.checked_at.clone();
            let last_error = cache.last_error.clone();
            drop(cache);
            let update_available = match (&commit, &latest) {
                (Some(c), Some(l)) => !(l.starts_with(c.as_str()) || c.starts_with(l.as_str())),
                (None, Some(_)) => installed,
                _ => false,
            };
            base["plugin"] = json!({
                "dir": dir.display().to_string(),
                "installed": installed,
                "commit": commit,
                "commit_date": commit_date,
                "venv": venv,
                "uv_version": uv_version,
                "latest_commit": latest,
                "latest_commit_at": latest_at,
                "checked_at": checked_at,
                "last_error": last_error,
                "update_available": update_available,
                "training_available": false,
            });
        }
        "pi-web" => {
            let dir = pi_web_dir(state);
            let installed = dir.join("package.json").is_file()
                && dir.join("app").is_dir()
                && dir.join("lib").is_dir();
            let commit = if installed { git_head_short(&dir).await } else { None };
            let commit_date = if installed { git_head_date(&dir).await } else { None };
            let node_modules = dir.join("node_modules").is_dir();
            let running = pi_web_running().await;
            let cache = state.plugins.pi_web.lock().await;
            let latest = cache.latest_commit.clone();
            let latest_at = cache.latest_commit_at.clone();
            let checked_at = cache.checked_at.clone();
            let last_error = cache.last_error.clone();
            drop(cache);
            let update_available = match (&commit, &latest) {
                (Some(c), Some(l)) => !(l.starts_with(c.as_str()) || c.starts_with(l.as_str())),
                (None, Some(_)) => installed,
                _ => false,
            };
            base["plugin"] = json!({
                "dir": dir.display().to_string(),
                "installed": installed,
                "commit": commit,
                "commit_date": commit_date,
                "node_modules": node_modules,
                "latest_commit": latest,
                "latest_commit_at": latest_at,
                "checked_at": checked_at,
                "last_error": last_error,
                "update_available": update_available,
                "running": running,
                "url": pi_web_url(),
            });
        }
        // Registered repos (GitBest or hand-registered slugs) are
        // registry-only: no code install, so no live plugin status. The
        // manifest + registry state above is the full picture.
        _ if registered => {
            base["plugin"] = json!({"registered_only": true});
        }
        _ => bail!(format!("unknown plugin {id}")),
    }
    Ok(base)
}

pub async fn list(state: &AppState) -> anyhow::Result<Value> {
    // Built-ins first, then everything else in the pans_plugins registry
    // (GitBest-registered repos, hand-registered slugs) so registered repos
    // are visible and manageable instead of silently absent.
    let mut plugins = vec![
        status(state, "herdr").await?,
        status(state, "magpie").await?,
        status(state, "nanochat").await?,
        status(state, "autoresearch").await?,
        status(state, "pi-web").await?,
    ];
    let registry = registry_rows(state).await;
    let mut extra_ids: Vec<String> = registry
        .keys()
        .filter(|id| !is_builtin_plugin(id))
        .cloned()
        .collect();
    extra_ids.sort();
    for id in extra_ids {
        // A row that fails to build (shouldn't happen) must not sink the list.
        if let Ok(s) = status(state, &id).await {
            plugins.push(s);
        }
    }
    Ok(json!({
        "plugins": plugins,
        "checked_at": chrono::Utc::now().to_rfc3339(),
    }))
}

pub async fn check(state: &AppState, id: &str) -> anyhow::Result<Value> {
    match id {
        "herdr" => {
            state.herdr.check_update().await?;
        }
        "magpie" => {
            match magpie_latest(state).await {
                Ok(latest) => {
                    let mut c = state.plugins.magpie.lock().await;
                    c.latest_version = Some(latest);
                    c.checked_at = Some(chrono::Utc::now().to_rfc3339());
                    c.last_error = None;
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'magpie'")
                        .execute(&state.pool).await;
                }
                Err(e) => {
                    let mut c = state.plugins.magpie.lock().await;
                    c.last_error = Some(e.to_string());
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = $1 WHERE id = 'magpie'")
                        .bind(e.to_string()).execute(&state.pool).await;
                    return Err(e);
                }
            }
        }
        "obscura" => {
            match state.obscura.check_update(&state.pool).await {
                Ok(_) => {}
                Err(e) => {
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = $1 WHERE id = 'obscura'")
                        .bind(e.to_string()).execute(&state.pool).await;
                    return Err(e);
                }
            }
        }
        "nanochat" => {
            match nanochat_latest(state).await {
                Ok((sha, at)) => {
                    let mut c = state.plugins.nanochat.lock().await;
                    c.latest_commit = Some(sha);
                    c.latest_commit_at = at;
                    c.checked_at = Some(chrono::Utc::now().to_rfc3339());
                    c.last_error = None;
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'nanochat'")
                        .execute(&state.pool).await;
                }
                Err(e) => {
                    let mut c = state.plugins.nanochat.lock().await;
                    c.last_error = Some(e.to_string());
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = $1 WHERE id = 'nanochat'")
                        .bind(e.to_string()).execute(&state.pool).await;
                    return Err(e);
                }
            }
        }
        "autoresearch" => {
            match autoresearch_latest(state).await {
                Ok((sha, at)) => {
                    let mut c = state.plugins.autoresearch.lock().await;
                    c.latest_commit = Some(sha);
                    c.latest_commit_at = at;
                    c.checked_at = Some(chrono::Utc::now().to_rfc3339());
                    c.last_error = None;
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'autoresearch'")
                        .execute(&state.pool).await;
                }
                Err(e) => {
                    let mut c = state.plugins.autoresearch.lock().await;
                    c.last_error = Some(e.to_string());
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = $1 WHERE id = 'autoresearch'")
                        .bind(e.to_string()).execute(&state.pool).await;
                    return Err(e);
                }
            }
        }
        "pi-web" => {
            match pi_web_latest(state).await {
                Ok((sha, at)) => {
                    let mut c = state.plugins.pi_web.lock().await;
                    c.latest_commit = Some(sha);
                    c.latest_commit_at = at;
                    c.checked_at = Some(chrono::Utc::now().to_rfc3339());
                    c.last_error = None;
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'pi-web'")
                        .execute(&state.pool).await;
                }
                Err(e) => {
                    let mut c = state.plugins.pi_web.lock().await;
                    c.last_error = Some(e.to_string());
                    drop(c);
                    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = $1 WHERE id = 'pi-web'")
                        .bind(e.to_string()).execute(&state.pool).await;
                    return Err(e);
                }
            }
        }
        _ => bail!(format!("unknown plugin {id}")),
    }
    status(state, id).await
}

fn magpie_asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("magpie-cli-darwin-arm64"),
        ("macos", "x86_64") => Some("magpie-cli-darwin-amd64"),
        ("linux", "aarch64") => Some("magpie-cli-linux-arm64"),
        ("linux", "x86_64") => Some("magpie-cli-linux-amd64"),
        _ => None,
    }
}

fn resolve_bin_path(bin: &str) -> anyhow::Result<PathBuf> {
    let p = Path::new(bin);
    if p.is_absolute() || bin.contains('/') {
        return Ok(p.to_path_buf());
    }
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in path.split(':') {
        if dir.trim().is_empty() { continue; }
        let candidate = Path::new(dir).join(bin);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(format!("cannot resolve binary `{bin}` on PATH"))
}

async fn magpie_update(state: &AppState, force: bool) -> anyhow::Result<Value> {
    {
        let mut c = state.plugins.magpie.lock().await;
        if c.updating { bail!("magpie update already in progress"); }
        c.updating = true;
    }
    let res = async {
        let latest = magpie_latest(state).await?;
        let current = version_from_bin(&state.cfg.magpie_bin).await;
        if !force && current.as_deref() == Some(latest.as_str()) {
            return Ok(json!({
                "updated": false,
                "already_latest": true,
                "name": "Magpie",
                "from_version": current,
                "to_version": latest,
                "message": format!("Magpie already up to date ({latest})"),
            }));
        }
        let asset = magpie_asset_name().ok_or_else(|| anyhow::anyhow!("unsupported platform for magpie update"))?;
        let repo = state.cfg.magpie_release_repo.trim();
        let url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let bytes = crate::http::get_bytes(&url, 25, 2 * 1024 * 1024).await?;
        let release: Value = serde_json::from_slice(&bytes)?;
        let download = release
            .get("assets")
            .and_then(|a| a.as_array())
            .and_then(|assets| assets.iter().find(|a| {
                a.get("name").and_then(|n| n.as_str()) == Some(asset)
                    || a.get("browser_download_url").and_then(|n| n.as_str()).map(|u| u.ends_with(asset)).unwrap_or(false)
            }))
            .and_then(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
            .ok_or_else(|| anyhow::anyhow!("no release asset `{asset}`"))?
            .to_string();
        let data = crate::http::get_bytes(&download, 240, 300 * 1024 * 1024).await?;
        let target = resolve_bin_path(&state.cfg.magpie_bin)?;
        if let Some(parent) = target.parent() { std::fs::create_dir_all(parent)?; }
        let fname = target.file_name().and_then(|s| s.to_str()).unwrap_or("magpie").to_string();
        let tmp = target.with_file_name(format!(".{fname}.new-{}", std::process::id()));
        std::fs::write(&tmp, &data)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        let new_ver = version_from_bin(tmp.to_string_lossy().as_ref()).await
            .ok_or_else(|| anyhow::anyhow!("downloaded magpie failed --version check"))?;
        if new_ver != latest {
            let _ = std::fs::remove_file(&tmp);
            bail!("downloaded magpie reports version {new_ver}, expected {latest}");
        }
        let backup = target.with_file_name(format!("{fname}.prev"));
        if target.exists() {
            let _ = std::fs::remove_file(&backup);
            std::fs::rename(&target, &backup)?;
        }
        if let Err(e) = std::fs::rename(&tmp, &target) {
            if backup.exists() { let _ = std::fs::rename(&backup, &target); }
            let _ = std::fs::remove_file(&tmp);
            return Err(anyhow::anyhow!("activate downloaded magpie failed: {e}"));
        }
        Ok(json!({
            "updated": true,
            "already_latest": false,
            "name": "Magpie",
            "from_version": current,
            "to_version": new_ver,
            "path": target.to_string_lossy(),
            "backup": backup.to_string_lossy(),
            "upstream_url": download,
            "message": "Magpie CLI updated; restart the Magpie app/gateway to apply",
        }))
    }.await;
    {
        let mut c = state.plugins.magpie.lock().await;
        c.updating = false;
        match &res {
            Ok(v) => {
                if let Some(t) = v.get("to_version").and_then(|x| x.as_str()) { c.latest_version = Some(t.to_string()); }
                c.last_update = Some(v.clone());
                c.last_error = None;
                c.checked_at = Some(chrono::Utc::now().to_rfc3339());
            }
            Err(e) => c.last_error = Some(e.to_string()),
        }
    }
    let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'magpie'")
        .execute(&state.pool).await;
    res
}

pub async fn update(state: &AppState, id: &str, force: bool) -> anyhow::Result<Value> {
    match id {
        "herdr" => state.herdr.update(force).await,
        "magpie" => magpie_update(state, force).await,
        "obscura" => state.obscura.update(&state.pool, force).await,
        "nanochat" => git_harness_update("nanochat", &nanochat_dir(state), "https://github.com/karpathy/nanochat.git", "master", force).await,
        "autoresearch" => git_harness_update("autoresearch", &autoresearch_dir(state), "https://github.com/karpathy/autoresearch.git", "master", force).await,
        "pi-web" => git_harness_update("pi-web", &pi_web_dir(state), "https://github.com/agegr/pi-web.git", "main", force).await,
        _ => bail!(format!("unknown plugin {id}")),
    }
}

pub async fn patch(state: &AppState, id: &str, enabled: bool) -> anyhow::Result<Value> {
    let res = sqlx::query(
        "INSERT INTO pans_plugins (id, enabled, updated_at) VALUES ($1, $2, now()) \
         ON CONFLICT (id) DO UPDATE SET enabled = EXCLUDED.enabled, updated_at = now()",
    )
    .bind(id)
    .bind(enabled)
    .execute(&state.pool)
    .await?;
    if res.rows_affected() == 0 { bail!(format!("plugin {id} not found")); }
    status(state, id).await
}
/// Validate a plugin id: 1-64 chars of [a-z0-9._-].
fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-')
}

/// Parse "owner/repo" (case-insensitive) from a GitHub URL or bare slug.
/// Returns the lowercase "owner/repo" slug used as the plugin id.
/// GitHub repo names are case-insensitive; uppercase is folded to lowercase.
pub fn repo_to_slug(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    // Bare owner/repo slug (allow uppercase, fold to lowercase).
    if s.contains('/') && !s.contains("://") {
        let parts: Vec<&str> = s.split('/').collect();
        if parts.len() != 2 {
            return None;
        }
        let owner = parts[0].to_lowercase();
        let repo = parts[1].to_lowercase();
        if valid_plugin_id(&owner) && valid_plugin_id(&repo) {
            return Some(format!("{owner}/{repo}"));
        }
        return None;
    }
    // https://github.com/owner/repo[.git]
    let rest = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("http://github.com/"))
        .or_else(|| s.strip_prefix("www.github.com/"))?;
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?.to_lowercase();
    let repo = parts.next()?.to_lowercase();
    if parts.next().is_some() {
        return None;
    }
    if !valid_plugin_id(&owner) || !valid_plugin_id(&repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// Error from input validation in create() — the API layer maps this to
/// 400. Any other error (DB, etc.) stays a 500.
#[derive(Debug)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ValidationError {}

/// Error type for plugins::create: validation failures map to 400 at the API
/// layer; DB failures propagate as 500.
#[derive(Debug)]
pub enum CreateError {
    Validation(ValidationError),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for CreateError {
    fn from(e: sqlx::Error) -> Self {
        CreateError::Db(e)
    }
}

impl std::fmt::Display for CreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateError::Validation(e) => write!(f, "{e}"),
            CreateError::Db(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for CreateError {}

/// Register a repo into pans_plugins (MVP: registry only, no code install).
/// Idempotent: ON CONFLICT DO NOTHING. Returns the registry row state.
/// Input validation failures are `ValidationError`; DB failures are not.
pub async fn create(
    state: &AppState,
    body: &serde_json::Value,
) -> Result<serde_json::Value, CreateError> {
    let raw = body
        .get("repo_url")
        .and_then(|v| v.as_str())
        .or_else(|| body.get("id").and_then(|v| v.as_str()))
        .map(|s| s.to_string())
        .ok_or_else(|| {
            CreateError::Validation(ValidationError("body must contain repo_url or id".into()))
        })?;
    let id = repo_to_slug(&raw).ok_or_else(|| {
        CreateError::Validation(ValidationError(format!(
            "invalid repo: `{raw}` (expected owner/repo or github.com URL)"
        )))
    })?;
    // Catalog metadata (if this repo is in the GitBest catalog) becomes the
    // manifest in the registry row's config, so list/status can show name,
    // description, stars, and repo_url without re-joining the catalog.
    let catalog: Option<Value> = sqlx::query_as::<_, (Value,)>(
        "SELECT jsonb_build_object(
                'id', p.id, 'name', p.name, 'description', p.description,
                'repo_url', p.repo_url, 'language', p.language,
                'homepage', p.homepage, 'install_hint', p.install_hint,
                'featured', p.featured, 'stars', p.stars,
                'source', 'gitbest-catalog')
         FROM pans_gitbest_projects p WHERE p.id = $1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .map(|(v,)| v);
    let config = match &catalog {
        Some(c) => json!({"manifest": c}),
        None => json!({}),
    };
    let res = sqlx::query(
        "INSERT INTO pans_plugins (id, config) VALUES ($1, $2) \
         ON CONFLICT (id) DO UPDATE SET config = COALESCE(NULLIF(pans_plugins.config, '{}'::jsonb), EXCLUDED.config)",
    )
    .bind(&id)
    .bind(&config)
    .execute(&state.pool)
    .await?;
    let created = res.rows_affected() > 0;
    let row: Option<(bool,)> = sqlx::query_as("SELECT enabled FROM pans_plugins WHERE id = $1")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?;
    Ok(json!({
        "ok": true,
        "created": created,
        "id": id,
        "enabled": row.map(|(e,)| e).unwrap_or(true),
        "message": if created {
            format!("已登记插件 {id}(仅登记,不安装代码)")
        } else {
            format!("插件 {id} 已在登记表中")
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_detection() {
        assert!(is_builtin_plugin("herdr"));
        assert!(is_builtin_plugin("magpie"));
        assert!(is_builtin_plugin("nanochat"));
        assert!(is_builtin_plugin("autoresearch"));
        assert!(is_builtin_plugin("pi-web"));
        assert!(!is_builtin_plugin("ollama/ollama"));
        assert!(!is_builtin_plugin("some-slug"));
        assert!(!is_builtin_plugin(""));
    }

    #[test]
    fn nanochat_manifest_is_builtin_harness() {
        let m = default_manifest("nanochat");
        assert_eq!(m["id"], "nanochat");
        assert_eq!(m["upstream"], "karpathy/nanochat");
        assert_eq!(m["bin_env"], "NANOCHAT_DIR");
        assert_eq!(m["kind"], "llm-training-harness");
        assert!(m["capabilities"].as_array().unwrap().iter().any(|c| c == "llm-training-harness"));
    }

    #[test]
    fn autoresearch_manifest_is_builtin_harness() {
        let m = default_manifest("autoresearch");
        assert_eq!(m["id"], "autoresearch");
        assert_eq!(m["upstream"], "karpathy/autoresearch");
        assert_eq!(m["bin_env"], "AUTORESEARCH_DIR");
        assert_eq!(m["kind"], "autonomous-research-harness");
        assert!(m["capabilities"].as_array().unwrap().iter().any(|c| c == "autonomous-research"));
    }

    #[test]
    fn pi_web_manifest_is_builtin_web_ui() {
        let m = default_manifest("pi-web");
        assert_eq!(m["id"], "pi-web");
        assert_eq!(m["upstream"], "agegr/pi-web");
        assert_eq!(m["repo_url"], "https://github.com/agegr/pi-web");
        assert_eq!(m["update_url"], "https://api.github.com/repos/agegr/pi-web/commits/main");
        assert_eq!(m["bin_env"], "PI_WEB_BIN");
        assert_eq!(m["kind"], "coding-agent-web-ui");
        let caps = m["capabilities"].as_array().unwrap();
        assert!(caps.iter().any(|c| c == "source-management"));
        assert!(caps.iter().any(|c| c == "web-ui"));
    }

    #[test]
    fn pi_web_port_env_override_and_default() {
        // Mutating process env in a parallel test would race, so pin this to
        // one thread; the value read must match what we just set.
        use std::sync::{Mutex, OnceLock};
        static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = ENV_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
        let saved = std::env::var("PI_WEB_PORT").ok();
        std::env::remove_var("PI_WEB_PORT");
        assert_eq!(pi_web_port(), 30141);
        assert_eq!(pi_web_url(), "http://127.0.0.1:30141");
        std::env::set_var("PI_WEB_PORT", "39999");
        assert_eq!(pi_web_port(), 39999);
        assert_eq!(pi_web_url(), "http://127.0.0.1:39999");
        std::env::set_var("PI_WEB_PORT", "not-a-port");
        assert_eq!(pi_web_port(), 30141);
        match saved {
            Some(v) => std::env::set_var("PI_WEB_PORT", v),
            None => std::env::remove_var("PI_WEB_PORT"),
        }
    }

    #[test]
    fn registered_repo_manifest_shape() {
        // The fallback manifest for a registered repo must carry the fields
        // the plugins UI renders: id, name, repo_url, source.
        let m = default_manifest("ollama/ollama");
        assert_eq!(m["id"], json!("ollama/ollama"));
        assert_eq!(m["name"], json!("ollama"));
        assert_eq!(m["source"], json!("gitbest-registry"));
        assert_eq!(m["repo_url"], json!("https://github.com/ollama/ollama"));
        assert_eq!(m["kind"], json!("registered-repo"));
        // Built-ins keep their manifests.
        let h = default_manifest("herdr");
        assert_eq!(h["source"], json!("built-in"));
        // A bare slug (no owner/) still produces a usable manifest.
        let s = default_manifest("my-tool");
        assert_eq!(s["id"], json!("my-tool"));
        assert_eq!(s["name"], json!("my-tool"));
    }

    /// Finding #5: create() must distinguish validation failures (API -> 400)
    /// from DB failures (API -> 500). The validation arm is testable without
    /// a database; the Db arm is exercised by the DB-gated tests above.
    #[tokio::test]
    async fn create_validation_errors_are_typed() {
        // No DB needed: validation fails before any query runs.
        let state = AppState {
            cfg: Arc::new(crate::config::Config::from_env()),
            pool: sqlx::postgres::PgPoolOptions::new()
                .max_connections(1)
                .connect_lazy("postgres://invalid/invalid")
                .expect("lazy pool builds"),
            http: reqwest::Client::new(),
            herdr: crate::herdr::HerdrCore::new("/nonexistent/herdr-core".into()),
            plugins: crate::plugins::PluginManager::new(),
            host_monitor: crate::hosts::HostMonitor::new("test-node".into(), vec![]),
            evolution: None,
        };
        let missing = create(&state, &json!({})).await.unwrap_err();
        assert!(matches!(missing, CreateError::Validation(_)), "{missing}");
        assert!(missing.to_string().contains("body must contain"));
        let bad = create(&state, &json!({"repo_url": "not a repo"})).await.unwrap_err();
        assert!(matches!(bad, CreateError::Validation(_)), "{bad}");
        assert!(bad.to_string().contains("invalid repo"));
        // Display passes through the inner message (api.rs client_error path).
        assert_eq!(ValidationError("x".into()).to_string(), "x");
    }

    #[test]
    fn slug_from_github_url() {
        assert_eq!(repo_to_slug("https://github.com/ollama/ollama").as_deref(), Some("ollama/ollama"));
        assert_eq!(repo_to_slug("https://github.com/Ollama/Ollama").as_deref(), Some("ollama/ollama"));
        assert_eq!(repo_to_slug("https://github.com/ollama/ollama.git").as_deref(), Some("ollama/ollama"));
        assert_eq!(repo_to_slug("http://github.com/ollama/ollama/").as_deref(), Some("ollama/ollama"));
        assert_eq!(repo_to_slug("ollama/ollama").as_deref(), Some("ollama/ollama"));
        assert_eq!(repo_to_slug("Ollama/Ollama").as_deref(), Some("ollama/ollama"));
    }

    #[test]
    fn slug_rejects_invalid() {
        assert_eq!(repo_to_slug(""), None);
        assert_eq!(repo_to_slug("   "), None);
        assert_eq!(repo_to_slug("https://gitlab.com/foo/bar"), None);
        assert_eq!(repo_to_slug("owner/repo/extra"), None);
        assert_eq!(repo_to_slug("owner"), None);
        assert_eq!(repo_to_slug("https://github.com/owner/repo/tree/main"), None);
        // Special chars in slug segments are rejected (uppercase folds).
        assert_eq!(repo_to_slug("owner/re po"), None);
        assert_eq!(repo_to_slug("owner/re-po_x.y"), Some("owner/re-po_x.y".to_string()));
        // Overly long segment (>64 chars) rejected.
        let long = "a".repeat(65);
        assert_eq!(repo_to_slug(&format!("owner/{long}")), None);
        let ok_long = "a".repeat(64);
        assert!(repo_to_slug(&format!("owner/{ok_long}")).is_some());
    }
}

// ---------------------------------------------------------------------------
// DB integration test (gated on PANS_TEST_DATABASE_URL; skipped otherwise).
// Exercises the stateful seam the unit tests cannot reach: duplicate
// registration idempotency against a real pans_plugins table. No network.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod db {
    use super::*;
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;

    /// Refuses to run DB integration tests against the production database.
    /// Parses the target dbname out of a postgres URL
    /// (postgres://user:pass@host[:port]/dbname?opts) and returns true if it
    /// matches the production DB name.
    fn prod_db_guard(url: &str) -> bool {
        let after_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
        let after_auth = after_scheme.rsplit_once('@').map(|(_, r)| r).unwrap_or(after_scheme);
        let dbname = after_auth
            .split_once('/')
            .map(|(_, r)| r)
            .unwrap_or("")
            .split(['?', '#'])
            .next()
            .unwrap_or("");
        dbname == "pans_agent_os"
    }

    fn test_url() -> Option<String> {
        let url = std::env::var("PANS_TEST_DATABASE_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())?;
        if prod_db_guard(&url) {
            eprintln!("PANS_TEST_DATABASE_URL 指向生产库 pans_agent_os —— 拒绝运行 DB 集成测试（会污染生产）。请用独立测试库（如 pans_agent_os_test）或干脆不设这个变量。");
            return None;
        }
        Some(url)
    }

    async fn fresh_state() -> AppState {
        let url = test_url().expect("PANS_TEST_DATABASE_URL set (gated module)");
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("connect to test database (migrations applied?)");
        // The test schema under test is pans_plugins only.
        let cfg = crate::config::Config {
            database_url: url,
            ..crate::config::Config::from_env()
        };
        AppState {
            cfg: Arc::new(cfg),
            pool,
            http: reqwest::Client::new(),
            herdr: crate::herdr::HerdrCore::new("/nonexistent/herdr-core".into()),
            plugins: crate::plugins::PluginManager::new(),
            host_monitor: crate::hosts::HostMonitor::new("test-node".into(), vec![]),
            evolution: None,
        }
    }

    /// Explicit skip (finding #12): a silent `return` makes a gated test
    /// indistinguishable from a passing one. Always print why it skipped.
    /// Returns true when the test should run (DB URL set).
    fn skip_unless_db(name: &str) -> bool {
        if test_url().is_none() {
            eprintln!(
                "[skip] plugins::db::{name}: PANS_TEST_DATABASE_URL not set — \
                 DB-gated test skipped (no production DB is ever contacted)"
            );
            return false;
        }
        true
    }

    #[tokio::test]
    async fn create_is_idempotent() {
        if !skip_unless_db("create_is_idempotent") { return; }
        let state = fresh_state().await;
        let id = format!("gitbest-test-{}", uuid::Uuid::new_v4());
        let repo = format!("{id}/repo");
        let body = json!({"repo_url": format!("https://github.com/{repo}")});
        let first = create(&state, &body).await.unwrap();
        assert_eq!(first["created"], json!(true), "{first}");
        assert_eq!(first["id"], json!(repo));
        let second = create(&state, &body).await.unwrap();
        assert_eq!(second["created"], json!(false), "{second}");
        assert_eq!(second["id"], json!(repo));
        // Clean up the rows this test created.
        let _ = sqlx::query("DELETE FROM pans_plugins WHERE id = $1")
            .bind(&repo)
            .execute(&state.pool)
            .await;
    }

    #[tokio::test]
    async fn create_rejects_invalid_repo() {
        if !skip_unless_db("create_rejects_invalid_repo") { return; }
        let state = fresh_state().await;
        let bad = create(&state, &json!({"repo_url": "not a repo"})).await;
        assert!(bad.is_err());
        let missing = create(&state, &json!({})).await;
        assert!(missing.is_err());
    }

    /// Finding #4: a repo registered through the GitBest catalog must show up
    /// in list() and status() with its catalog manifest, not 404 as unknown.
    #[tokio::test]
    async fn registered_repo_visible_in_list_and_status() {
        if !skip_unless_db("registered_repo_visible_in_list_and_status") { return; }
        let state = fresh_state().await;
        let id = format!("gitbest-vis-{}", uuid::Uuid::new_v4());
        let repo = format!("{id}/repo");
        // Ensure a catalog row exists so create() can attach its manifest.
        let _ = sqlx::query(
            "INSERT INTO pans_gitbest_categories (id, name, sort) VALUES ($1, $1, 0) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(format!("{id}-cat"))
        .execute(&state.pool)
        .await;
        let _ = sqlx::query(
            "INSERT INTO pans_gitbest_projects (id, category_id, name, description, repo_url) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (id) DO NOTHING",
        )
        .bind(&repo)
        .bind(format!("{id}-cat"))
        .bind("Vis Test Repo")
        .bind("visibility fixture")
        .bind(format!("https://github.com/{repo}"))
        .execute(&state.pool)
        .await;

        let created = create(&state, &json!({"repo_url": format!("https://github.com/{repo}")}))
            .await
            .unwrap();
        assert_eq!(created["created"], json!(true), "{created}");

        // status() resolves the registered repo with its catalog manifest.
        let s = status(&state, &repo).await.expect("registered repo must not 404");
        assert_eq!(s["id"], json!(repo));
        assert_eq!(s["registered"], json!(true));
        assert_eq!(s["plugin"], json!({"registered_only": true}));
        assert_eq!(s["manifest"]["name"], json!("Vis Test Repo"), "{s}");
        assert_eq!(s["manifest"]["source"], json!("gitbest-catalog"));

        // list() includes it alongside the built-ins.
        let l = list(&state).await.unwrap();
        let ids: Vec<&str> = l["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["id"].as_str())
            .collect();
        assert!(ids.contains(&"herdr"), "built-in herdr missing: {ids:?}");
        assert!(ids.contains(&"magpie"), "built-in magpie missing: {ids:?}");
        assert!(ids.contains(&repo.as_str()), "registered repo missing from list: {ids:?}");

        // Clean up.
        let _ = sqlx::query("DELETE FROM pans_plugins WHERE id = $1").bind(&repo).execute(&state.pool).await;
        let _ = sqlx::query("DELETE FROM pans_gitbest_projects WHERE id = $1").bind(&repo).execute(&state.pool).await;
        let _ = sqlx::query("DELETE FROM pans_gitbest_categories WHERE id = $1")
            .bind(format!("{id}-cat"))
            .execute(&state.pool)
            .await;
    }
}
