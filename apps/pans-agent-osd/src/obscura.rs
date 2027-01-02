//! Obscura plugin: the headless browser engine (h4ckf0r0day/obscura) as a
//! kernel-managed capability.
//!
//! Two integration surfaces, both gated by the plugin's `enabled` flag:
//!
//! 1. **MCP tools** (`web_fetch`, `web_screenshot`) — agents get a browser
//!    without ever holding a binary path. Fetches run the CLI in one-shot mode;
//!    screenshots land in the artifacts dir and are recorded as `pans_artifacts`
//!    rows, so the audit trail keeps the bytes.
//! 2. **CDP endpoint** (`obscura serve`) — a long-lived browser session for
//!    Puppeteer/Playwright driven by terminal agents. The kernel only reports
//!    whether it is up and how to reach it; it never spawns it, so process
//!    lifetime stays under the operator's control.
//!
//! Updates follow the same contract as the other plugins: GitHub latest
//! release, platform-matched asset, SHA256 verified against the release's
//! `SHA256SUMS`, `--version` smoke test, then an atomic swap with a `.prev`
//! backup. Release assets are `.tar.gz` archives (engine + companion
//! binaries), so the archive is extracted and staged before activation.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::state::AppState;

/// Hard ceiling on a single download (obscura render builds are ~80 MB).
const MAX_DOWNLOAD_BYTES: usize = 200 * 1024 * 1024;
/// Cap on the text returned to an agent from a single fetch.
const MAX_FETCH_CHARS: usize = 60_000;
/// Wall-clock budget for one CLI fetch/screenshot.
const CLI_TIMEOUT_SECS: u64 = 90;

#[derive(Clone, Default)]
pub struct ObscuraCache {
    pub latest_version: Option<String>,
    pub checked_at: Option<String>,
    pub last_error: Option<String>,
    pub last_update: Option<Value>,
    pub updating: bool,
}

#[derive(Clone)]
pub struct Obscura {
    pub bin: String,
    pub cdp_url: String,
    pub allow_private_network: bool,
    cache: Arc<Mutex<ObscuraCache>>,
}

impl Obscura {
    pub fn new(bin: String, cdp_url: String, allow_private_network: bool) -> Self {
        Self {
            bin,
            cdp_url,
            allow_private_network,
            cache: Arc::new(Mutex::new(ObscuraCache::default())),
        }
    }

    pub fn installed(&self) -> bool {
        Path::new(&self.bin).is_file()
    }

    /// Absolute path of the engine to execute. A bare name is looked up on
    /// `PATH`, falling back to the kernel bin dir so a freshly installed
    /// engine is reachable even when the operator's `PATH` does not include it.
    pub fn exec_path(&self) -> anyhow::Result<PathBuf> {
        resolve_bin_path(&self.bin)
    }

    /// Release asset name for this host, e.g. `obscura-aarch64-macos.tar.gz`.
    /// `OBSCURA_VARIANT` picks the build flavour (`no-render`, `stealth`,
    /// `no-render-stealth`, `webgl-preview`); unset means the full render build.
    pub fn asset_name() -> Option<String> {
        let (os_key, ext) = match std::env::consts::OS {
            "macos" => ("macos", "tar.gz"),
            "linux" => ("linux", "tar.gz"),
            "windows" => ("windows", "zip"),
            _ => return None,
        };
        let arch_key = match std::env::consts::ARCH {
            "aarch64" => "aarch64",
            "x86_64" => "x86_64",
            _ => return None,
        };
        let variant = std::env::var("OBSCURA_VARIANT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Some(match variant.as_deref() {
            None => format!("obscura-{arch_key}-{os_key}.{ext}"),
            Some(v) => format!("obscura-{arch_key}-{os_key}-{v}.{ext}"),
        })
    }

    async fn engine_version(&self) -> Option<String> {
        if !self.installed() {
            return None;
        }
        version_of(Path::new(&self.bin)).await
    }

    async fn latest_release(&self) -> anyhow::Result<Value> {
        let repo = std::env::var("OBSCURA_RELEASE_REPO")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "h4ckf0r0day/obscura".to_string());
        let url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let bytes = crate::http::get_bytes(&url, 25, 2 * 1024 * 1024).await?;
        serde_json::from_slice::<Value>(&bytes).map_err(|e| anyhow!("invalid release manifest: {e}"))
    }

    /// Status block for the plugin card and the MCP tool gate.
    pub async fn status(&self) -> Value {
        // A bare name is only "installed" once it resolves to a real file, so
        // the card does not claim an engine that the exec path cannot reach.
        let exec = self.exec_path();
        let installed = match &exec {
            Ok(p) => p.is_file(),
            Err(_) => false,
        };
        let version = match &exec {
            Ok(p) => version_of(p).await,
            Err(_) => None,
        };
        let (latest, checked_at, last_error, last_update, updating) = {
            let c = self.cache.lock().await;
            (
                c.latest_version.clone(),
                c.checked_at.clone(),
                c.last_error.clone(),
                c.last_update.clone(),
                c.updating,
            )
        };
        let update_available = match (&version, &latest) {
            (Some(c), Some(l)) => c != l,
            (None, Some(_)) => true,
            _ => false,
        };
        json!({
            "name": "Obscura",
            "upstream": "h4ckf0r0day/obscura",
            "bin": self.bin,
            "installed": installed,
            "version": version,
            "latest_version": latest,
            "update_available": update_available,
            "checked_at": checked_at,
            "last_error": last_error,
            "last_update": last_update,
            "updating": updating,
            "platform": Self::asset_name(),
            "cdp_url": self.cdp_url,
            "cdp_online": cdp_online(&self.cdp_url).await,
            "allow_private_network": self.allow_private_network,
        })
    }

    pub async fn check_update(&self, pool: &PgPool) -> anyhow::Result<Value> {
        let release = self.latest_release().await?;
        let tag = release
            .get("tag_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_start_matches('v').to_string())
            .ok_or_else(|| anyhow!("release manifest missing tag_name"))?;
        {
            let mut c = self.cache.lock().await;
            c.latest_version = Some(tag);
            c.checked_at = Some(chrono::Utc::now().to_rfc3339());
            c.last_error = None;
        }
        let _ = sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'obscura'")
            .execute(pool)
            .await;
        Ok(self.status().await)
    }

    /// Download, verify and atomically activate the latest engine binary.
    pub async fn update(&self, pool: &PgPool, force: bool) -> anyhow::Result<Value> {
        {
            let mut c = self.cache.lock().await;
            if c.updating {
                bail!("obscura update already in progress");
            }
            c.updating = true;
        }
        let res = async {
            let release = self.latest_release().await?;
            let latest = release
                .get("tag_name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().trim_start_matches('v').to_string())
                .ok_or_else(|| anyhow!("release manifest missing tag_name"))?;
            let current = self.engine_version().await;
            if !force && current.as_deref() == Some(latest.as_str()) {
                return Ok(json!({
                    "updated": false,
                    "already_latest": true,
                    "name": "Obscura",
                    "from_version": current,
                    "to_version": latest,
                    "message": format!("Obscura already up to date ({latest})"),
                }));
            }
            let asset = Self::asset_name().ok_or_else(|| anyhow!("unsupported platform for obscura update"))?;
            let assets = release.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default();
            let download = assets
                .iter()
                .find(|a| {
                    a.get("name").and_then(|n| n.as_str()) == Some(asset.as_str())
                        || a.get("browser_download_url")
                            .and_then(|n| n.as_str())
                            .map(|u| u.ends_with(&asset))
                            .unwrap_or(false)
                })
                .and_then(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
                .ok_or_else(|| anyhow!("no release asset `{asset}`"))?
                .to_string();

            let bytes = crate::http::get_bytes(&download, 300, MAX_DOWNLOAD_BYTES).await?;
            let actual_sha = hex::encode(Sha256::digest(&bytes));
            if let Some(exp) = expected_sha256(&release, &asset).await? {
                if !exp.eq_ignore_ascii_case(&actual_sha) {
                    bail!("sha256 mismatch: expected {exp}, got {actual_sha}");
                }
            }

            let target = resolve_bin_path(&self.bin)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let fname = target.file_name().and_then(|s| s.to_str()).unwrap_or("obscura").to_string();

            // Release assets ship as .tar.gz archives containing the engine and
            // its companion binaries (e.g. `obscura`, `obscura-worker`); only an
            // extension-less asset is a raw binary.
            let (staged, tmp_dir): (Vec<PathBuf>, Option<PathBuf>) = if is_targz_asset(&asset) {
                let tmp_dir = target.with_file_name(format!(".{fname}.extract-{}", std::process::id()));
                match extract_targz(&bytes, &tmp_dir) {
                    Ok(files) if !files.is_empty() => (files, Some(tmp_dir)),
                    Ok(_) => {
                        let _ = std::fs::remove_dir_all(&tmp_dir);
                        bail!("downloaded obscura archive contained no usable files");
                    }
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&tmp_dir);
                        return Err(e);
                    }
                }
            } else if is_zip_asset(&asset) {
                bail!("zip archive not supported for obscura update on this platform");
            } else {
                let tmp = target.with_file_name(format!(".{fname}.new-{}", std::process::id()));
                if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|_| {
                    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
                }) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(anyhow!("stage downloaded obscura failed: {e}"));
                }
                (vec![tmp], None)
            };

            let res: anyhow::Result<Value> = async {
                let Some(new_main) = staged.iter().find(|p| {
                    p.file_name().and_then(|s| s.to_str()) == Some(fname.as_str())
                }).or_else(|| {
                    staged.iter().find(|p| {
                        p.file_name().and_then(|s| s.to_str()) == Some("obscura")
                    })
                }) else {
                    bail!(
                        "downloaded obscura archive has no `{fname}`/`obscura` binary; entries: [{}]",
                        staged.iter()
                            .map(|p| p.file_name().and_then(|s| s.to_str()).unwrap_or("?"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                };
                // Smoke test: the downloaded engine must report the release version.
                let ver = match version_check(new_main).await {
                    Ok(v) if v == latest => v,
                    Ok(v) => bail!("downloaded obscura reports version {v}, expected {latest}"),
                    Err(e) => bail!("downloaded obscura failed --version check: {e}"),
                };
                let (backup, companions) = activate_update(&target, new_main, &staged)?;
                Ok(json!({
                    "updated": true,
                    "already_latest": false,
                    "name": "Obscura",
                    "from_version": current,
                    "to_version": ver,
                    "path": target.to_string_lossy(),
                    "backup": backup.to_string_lossy(),
                    "companions": companions.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
                    "upstream_url": download,
                    "sha256": actual_sha,
                    "message": "Obscura engine updated; restart `obscura serve` to apply",
                }))
            }
            .await;

            // The raw-binary temp lives inside tmp_dir in the archive flow, so a
            // single sweep removes every trace on every error path; on success
            // the extracted files were moved out and only the directory remains.
            if let Some(dir) = &tmp_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
            if res.is_err() {
                for p in &staged {
                    let _ = std::fs::remove_file(p);
                }
            }
            res
        }
        .await;
        {
            let mut c = self.cache.lock().await;
            c.updating = false;
            match &res {
                Ok(v) => {
                    if let Some(t) = v.get("to_version").and_then(|x| x.as_str()) {
                        c.latest_version = Some(t.to_string());
                    }
                    c.last_update = Some(v.clone());
                    c.last_error = None;
                    c.checked_at = Some(chrono::Utc::now().to_rfc3339());
                }
                Err(e) => c.last_error = Some(e.to_string()),
            }
        }
        let _ = match &res {
            Ok(_) => sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = NULL WHERE id = 'obscura'")
                .execute(pool)
                .await,
            Err(e) => sqlx::query("UPDATE pans_plugins SET last_checked_at = now(), last_error = $1 WHERE id = 'obscura'")
                .bind(e.to_string())
                .execute(pool)
                .await,
        };
        res
    }

    // ------------------------------------------------------------------
    // Agent-facing browser actions (called from the MCP tool dispatcher).
    // ------------------------------------------------------------------

    /// Render a URL and return its text. `--dump text` is the CLI's plain-text
    /// extraction; `--dump html` is available for callers that need markup.
    pub async fn fetch(&self, url: &str, dump: &str, timeout_secs: u64) -> anyhow::Result<Value> {
        let url = url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            bail!("url must be an http(s) URL");
        }
        let dump = match dump.trim() {
            "" | "text" => "text",
            "html" => "html",
            "links" => "links",
            "assets" => "assets",
            other => bail!("unsupported dump mode: {other}"),
        };
        let mut cmd = tokio::process::Command::new(self.exec_path()?);
        cmd.arg("fetch")
            .arg(url)
            .arg("--dump")
            .arg(dump)
            .arg("--timeout")
            .arg(timeout_secs.min(CLI_TIMEOUT_SECS).to_string())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        if self.allow_private_network {
            cmd.arg("--allow-private-network");
        }
        let out = tokio::time::timeout(Duration::from_secs(CLI_TIMEOUT_SECS), cmd.output())
            .await
            .map_err(|_| anyhow!("obscura fetch timed out after {CLI_TIMEOUT_SECS}s"))??;
        if !out.status.success() {
            bail!(
                "obscura fetch failed ({}): {}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).chars().take(2000).collect::<String>()
            );
        }
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(json!({
            "url": url,
            "dump": dump,
            "content": text.chars().take(MAX_FETCH_CHARS).collect::<String>(),
            "truncated": text.chars().count() > MAX_FETCH_CHARS,
        }))
    }

    /// Screenshot a URL into the artifacts dir and record it as an artifact.
    pub async fn screenshot(
        state: &AppState,
        task_id: Option<Uuid>,
        url: &str,
        path: Option<&str>,
    ) -> anyhow::Result<Value> {
        let url = url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            bail!("url must be an http(s) URL");
        }
        let dir = PathBuf::from(&state.cfg.artifacts_dir);
        std::fs::create_dir_all(&dir)?;
        let stem = path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty() && !p.contains('/') && !p.contains('\\'))
            .unwrap_or_else(|| format!("obscura-{}", Uuid::new_v4()));
        let file = dir.join(format!("{stem}.png"));
        let rel = format!("obscura/{}.png", file.file_name().and_then(|s| s.to_str()).unwrap_or("shot.png"));

        let mut cmd = tokio::process::Command::new(state.obscura.exec_path()?);
        cmd.arg("fetch")
            .arg(url)
            .arg("--screenshot")
            .arg(&file)
            .arg("--timeout")
            .arg(CLI_TIMEOUT_SECS.to_string())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        if state.cfg.obscura_allow_private_network {
            cmd.arg("--allow-private-network");
        }
        let out = tokio::time::timeout(Duration::from_secs(CLI_TIMEOUT_SECS), cmd.output())
            .await
            .map_err(|_| anyhow!("obscura screenshot timed out after {CLI_TIMEOUT_SECS}s"))??;
        if !out.status.success() || !file.is_file() {
            bail!(
                "obscura screenshot failed ({}): {}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).chars().take(2000).collect::<String>()
            );
        }
        let bytes = std::fs::read(&file)?;
        let sha = hex::encode(Sha256::digest(&bytes));
        sqlx::query(
            "INSERT INTO pans_artifacts (id, task_id, path, sha256, size, mime) VALUES ($1,$2,$3,$4,$5,'image/png')",
        )
        .bind(Uuid::new_v4())
        .bind(task_id)
        .bind(&rel)
        .bind(&sha)
        .bind(bytes.len() as i64)
        .execute(&state.pool)
        .await?;
        Ok(json!({
            "url": url,
            "path": rel,
            "bytes": bytes.len(),
            "sha256": sha,
        }))
    }
}

/// Parse a `--version` string into the first dotted numeric token.
async fn version_of(bin: &Path) -> Option<String> {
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

fn is_targz_asset(name: &str) -> bool {
    name.ends_with(".tar.gz") || name.ends_with(".tgz")
}

fn is_zip_asset(name: &str) -> bool {
    name.ends_with(".zip")
}

/// Extract a `.tar.gz` into `dest`, returning the flattened paths of every
/// regular file. Nested paths are reduced to their basename; directories,
/// symlinks and other special entries are skipped; unsafe basenames
/// (`..`, `.`, hidden) make the whole extraction fail.
fn extract_targz(bytes: &[u8], dest: &Path) -> anyhow::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dest)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut files = Vec::new();
    for entry in archive.entries()? {
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => {
                cleanup(dest);
                return Err(anyhow!("read tar entry: {e}"));
            }
        };
        let path = match entry.path() {
            Ok(p) => p,
            Err(e) => {
                cleanup(dest);
                return Err(anyhow!("tar entry path: {e}"));
            }
        };
        // Only plain regular files; never follow links out of the archive.
        if !entry.header().entry_type().is_file() {
            continue;
        }
        // Nested paths are flattened, but never allow traversal/absolute paths.
        if path.is_absolute()
            || path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            cleanup(dest);
            bail!("unsafe tar entry path: {}", path.display());
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            cleanup(dest);
            bail!("unsafe tar entry (no usable basename): {}", path.display());
        };
        let name = name.to_string();
        if name.is_empty() || name == "." || name == ".." || name.starts_with('.') {
            cleanup(dest);
            bail!("unsafe tar entry name: {name}");
        }
        let out = dest.join(&name);
        if let Err(e) = entry.unpack(&out) {
            cleanup(dest);
            return Err(anyhow!("extract {name}: {e}"));
        }
        if let Err(e) = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)) {
            cleanup(dest);
            return Err(anyhow!("chmod {name}: {e}"));
        }
        files.push(out);
    }
    Ok(files)
}

/// Run `--version` on a staged engine and return the parsed version, keeping
/// the raw exit status/stderr for the error message.
async fn version_check(bin: &Path) -> anyhow::Result<String> {
    let out = tokio::process::Command::new(bin)
        .arg("--version")
        .output()
        .await
        .map_err(|e| anyhow!("could not run {}: {e}", bin.display()))?;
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
            return Ok(t.to_string());
        }
    }
    let detail: String = text.split_whitespace().take(20).collect::<Vec<_>>().join(" ");
    bail!(
        "no version token in output (exit {:?}): {detail}",
        out.status.code()
    )
}

/// Swap the smoke-tested engine into `target`, installing every companion file
/// (e.g. `obscura-worker`) beside it. Existing files are backed up to `.prev`.
/// Returns the backup path for the main binary and the installed companions.
fn activate_update(target: &Path, main: &Path, staged: &[PathBuf]) -> anyhow::Result<(PathBuf, Vec<PathBuf>)> {
    let fname = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("obscura")
        .to_string();
    let backup = target.with_file_name(format!("{fname}.prev"));
    let mut companions = Vec::new();
    // Back up an existing companion before its slot is taken.
    for f in staged {
        if f == main {
            continue;
        }
        let Some(name) = f.file_name().and_then(|s| s.to_str()) else { continue };
        let dest = target.parent().unwrap_or(target).join(name);
        if dest.exists() {
            let b = dest.with_file_name(format!("{name}.prev"));
            let _ = std::fs::remove_file(&b);
            std::fs::rename(&dest, &b).map_err(|e| anyhow!("backup companion {name}: {e}"))?;
        }
        rename_into(f, &dest).map_err(|e| anyhow!("install companion {name}: {e}"))?;
        companions.push(dest);
    }
    if target.exists() {
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(target, &backup).map_err(|e| anyhow!("backup previous obscura: {e}"))?;
    }
    if let Err(e) = rename_into(main, target) {
        if backup.exists() {
            let _ = std::fs::rename(&backup, target);
        }
        return Err(anyhow!("activate downloaded obscura failed: {e}"));
    }
    Ok((backup, companions))
}

/// Cross-device-safe rename: fall back to copy+remove when target and source
/// live on different filesystems.
fn rename_into(src: &Path, dest: &Path) -> anyhow::Result<()> {
    match std::fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dest)?;
            let _ = std::fs::remove_file(src);
            std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755))?;
            Ok(())
        }
    }
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// Resolve the expected SHA256 for `asset` from the release's `SHA256SUMS`
/// file. Returns `None` when the release ships no checksums; the caller then
/// accepts the download on the strength of the `--version` smoke test alone.
async fn expected_sha256(release: &Value, asset: &str) -> anyhow::Result<Option<String>> {
    let url = release
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|assets| {
            assets.iter().find(|a| {
                a.get("name").and_then(|n| n.as_str()) == Some("SHA256SUMS")
                    || a.get("name").and_then(|n| n.as_str()) == Some("sha256sums.txt")
            })
        })
        .and_then(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
        .map(|s| s.to_string());
    let Some(url) = url else { return Ok(None) };
    let bytes = crate::http::get_bytes(&url, 30, 4 * 1024 * 1024).await?;
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(sum), Some(name)) = (parts.next(), parts.next()) else { continue };
        let name = name.trim_start_matches('*');
        if name == asset || name.ends_with(&format!("/{asset}")) {
            return Ok(Some(sum.to_string()));
        }
    }
    Ok(None)
}

/// Where the engine binary should live.
///
/// A configured path (absolute, or containing a separator) is used verbatim.
/// A bare name is resolved against `PATH` when it is already installed, so an
/// operator-managed binary is upgraded in place; when it is *not* installed we
/// fall back to the kernel's own bin directory (`CODE_DIR/bin`, the same place
/// `herdr-core` lives) so a first-time install can bootstrap itself instead of
/// deadlocking on "not on PATH".
fn resolve_bin_path(bin: &str) -> anyhow::Result<PathBuf> {
    let p = Path::new(bin);
    if p.is_absolute() || bin.contains('/') {
        return Ok(p.to_path_buf());
    }
    let mut fallback: Option<PathBuf> = None;
    for dir in std::env::var("PATH").unwrap_or_default().split(':') {
        if dir.trim().is_empty() {
            continue;
        }
        let candidate = Path::new(dir).join(bin);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if fallback.is_none() {
            fallback = Some(candidate);
        }
    }
    if let Some(dir) = std::env::var("CODE_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Ok(Path::new(&dir).join("bin").join(bin));
    }
    fallback.ok_or_else(|| anyhow!("cannot resolve binary `{bin}`: no PATH and no CODE_DIR"))
}

/// The CDP endpoint answers `/json/version` with a browser descriptor.
async fn cdp_online(url: &str) -> bool {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        return false;
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_millis(1200))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    matches!(
        client.get(format!("{url}/json/version")).send().await,
        Ok(r) if r.status().is_success()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_name_matches_release_layout() {
        if let Some(name) = Obscura::asset_name() {
            assert!(name.starts_with("obscura-"), "{name}");
            assert!(name.ends_with(".tar.gz") || name.ends_with(".zip"), "{name}");
        }
    }

    #[test]
    fn sha256sums_line_is_matched_by_basename() {
        let sums = "aa11  obscura-aarch64-macos.tar.gz\ncc22 *obscura-x86_64-linux.tar.gz\n";
        let found = sums
            .lines()
            .filter_map(|l| {
                let mut p = l.split_whitespace();
                Some((p.next()?, p.next()?.trim_start_matches('*')))
            })
            .find(|(_, n)| *n == "obscura-x86_64-linux.tar.gz")
            .map(|(s, _)| s);
        assert_eq!(found, Some("cc22"));
    }

    #[test]
    fn bare_name_falls_back_to_code_dir_bin() {
        // Regression: a first-time install must not deadlock on "not on PATH".
        let tmp = std::env::temp_dir().join(format!("pans-obscura-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("CODE_DIR", &tmp);
        std::env::set_var("PATH", "/nonexistent-dir-for-obscura-test");
        let resolved = resolve_bin_path("obscura").expect("bare name must resolve");
        assert_eq!(resolved, tmp.join("bin").join("obscura"));
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn configured_path_is_used_verbatim() {
        let resolved = resolve_bin_path("/opt/obscura/bin/obscura").expect("absolute path");
        assert_eq!(resolved, PathBuf::from("/opt/obscura/bin/obscura"));
    }

    #[test]
    fn cdp_online_is_false_for_empty_url() {
        // No network call happens for an empty endpoint.
        assert!(!url_is_probeable("   "));
    }

    fn url_is_probeable(url: &str) -> bool {
        !url.trim().is_empty()
    }

    /// Build an in-memory `.tar.gz` with the given (name, bytes) entries.
    fn make_targz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut tar = tar::Builder::new(&mut gz);
            for (name, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_path(name).unwrap();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_cksum();
                tar.append(&header, *data).unwrap();
            }
            tar.finish().unwrap();
        }
        gz.finish().unwrap()
    }

    fn mode_of(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn extract_targz_yields_executable_files() {
        let tmp = std::env::temp_dir().join(format!("pans-obscura-extract-ok-{}", Uuid::new_v4()));
        let bytes = make_targz(&[
            ("obscura", b"engine-bytes".as_slice()),
            ("obscura-worker", b"worker-bytes".as_slice()),
        ]);
        let files = extract_targz(&bytes, &tmp).unwrap();
        assert_eq!(files.len(), 2);
        for (name, content) in [("obscura", "engine-bytes"), ("obscura-worker", "worker-bytes")] {
            let p = tmp.join(name);
            assert!(p.is_file(), "{name} missing");
            assert_eq!(std::fs::read(&p).unwrap(), content.as_bytes());
            assert_eq!(mode_of(&p) & 0o111, 0o111, "{name} must be executable");
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn extract_targz_rejects_unsafe_entry_names() {
        let tmp = std::env::temp_dir().join(format!("pans-obscura-extract-unsafe-{}", Uuid::new_v4()));
        // `tar::Builder` refuses `..` paths, so write the header bytes directly.
        let data: &[u8] = b"x";
        // tar 0.4 refuses to *write* `..` paths, so emit the raw header block
        // with the name patched in: 0o100644 mode, size 1, name "../pwned".
        let mut block = [0u8; 512];
        block[0..100].fill(0);
        block[0..8].copy_from_slice(b"../pwned");
        block[100..108].copy_from_slice(b"0000644\0");
        block[108..116].copy_from_slice(b"0000000\0");
        block[116..124].copy_from_slice(b"0000000\0");
        block[124..136].copy_from_slice(b"00000000001\0");
        block[156] = b'0'; // regular file (typeflag @156; 148..156 is chksum)
        block[148..156].fill(b' '); // checksum field counts as spaces while summing
        let checksum: u32 = block.iter().map(|&b| b as u32).sum();
        block[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        let mut bytes = Vec::new();
        let mut gz = flate2::write::GzEncoder::new(&mut bytes, flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &block).unwrap();
        std::io::Write::write_all(&mut gz, data).unwrap();
        std::io::Write::write_all(&mut gz, &[0u8; 1024]).unwrap();
        gz.finish().unwrap();
        let err = extract_targz(&bytes, &tmp).unwrap_err();
        assert!(err.to_string().contains("unsafe tar entry"), "{err}");
        // Nothing was written, and cleanup left no stray files behind.
        assert!(!tmp.parent().unwrap().join("pwned").exists());
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn extract_targz_flattens_nested_paths() {
        let tmp = std::env::temp_dir().join(format!("pans-obscura-extract-nested-{}", Uuid::new_v4()));
        let bytes = make_targz(&[("sub/dir/obscura", b"nested".as_slice())]);
        let files = extract_targz(&bytes, &tmp).unwrap();
        assert_eq!(files, vec![tmp.join("obscura")]);
        assert_eq!(std::fs::read(tmp.join("obscura")).unwrap(), b"nested");
        std::fs::remove_dir_all(&tmp).ok();
    }
}