use anyhow::{anyhow, bail};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::state::AppState;

#[derive(Clone)]
pub struct PluginManager {
    magpie: Arc<Mutex<MagpieCache>>,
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
        Self { magpie: Arc::new(Mutex::new(MagpieCache::default())) }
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
        "magpie" => json!({
            "id": "magpie", "name": "Magpie", "kind": "model-gateway", "version": "0.1.6653",
            "description": "Magpie 本地模型网关", "source": "built-in",
            "upstream": "yetone/magpie", "update_url": "https://api.github.com/repos/yetone/magpie/releases/latest",
            "bin_env": "MAGPIE_BIN", "capabilities": ["model-gateway","usage-stats","agent-model-config","core-update"]
        }),
        _ => json!({"id": id, "name": id, "source": "unknown"}),
    }
}

fn read_manifest(plugin_dir: &str, id: &str) -> Value {
    let path = Path::new(plugin_dir).join(id).join("plugin.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| default_manifest(id))
}

async fn registry_rows(state: &AppState) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    let rows: Vec<(String, bool, Value, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, enabled, config, installed_version, last_checked_at, last_error FROM pans_plugins",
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
    let bytes = crate::herdr::http_get_bytes(&url, 25, 2 * 1024 * 1024).await?;
    let v: Value = serde_json::from_slice(&bytes)?;
    v.get("tag_name")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().trim_start_matches('v').to_string())
        .ok_or_else(|| anyhow::anyhow!("magpie release manifest missing tag_name"))
}

pub async fn status(state: &AppState, id: &str) -> anyhow::Result<Value> {
    let registry = registry_rows(state).await;
    let manifest = read_manifest(&state.cfg.plugin_dir, id);
    let reg = registry.get(id).cloned().unwrap_or_else(|| json!({"enabled": true, "config": {}}));
    let enabled = reg.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let mut base = json!({
        "id": id,
        "manifest": manifest,
        "enabled": enabled,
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
        _ => bail!(format!("unknown plugin {id}")),
    }
    Ok(base)
}

pub async fn list(state: &AppState) -> anyhow::Result<Value> {
    Ok(json!({
        "plugins": [
            status(state, "herdr").await?,
            status(state, "magpie").await?,
        ],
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
        let bytes = crate::herdr::http_get_bytes(&url, 25, 2 * 1024 * 1024).await?;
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
        let data = crate::herdr::http_get_bytes(&download, 240, 300 * 1024 * 1024).await?;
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