use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use tokio::process::Command;

/// Run a herdr CLI subcommand, optionally scoped to a named session.
/// Returns (success, stdout, stderr).
pub async fn run(
    bin: &str,
    session: Option<&str>,
    args: &[&str],
) -> anyhow::Result<(bool, String, String)> {
    let mut cmd = Command::new(bin);
    if let Some(s) = session {
        if !s.trim().is_empty() {
            cmd.arg("--session").arg(s.trim());
        }
    }
    cmd.args(args);
    let out = cmd
        .output()
        .await
        .map_err(|e| anyhow!("failed to run Still Agent core ({bin}): {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    ))
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

pub fn parse_json(stdout: &str) -> Value {
    serde_json::from_str::<Value>(stdout.trim()).unwrap_or(Value::Null)
}

/// Fetch the live agent object for a herdr target name.
pub async fn agent_get(bin: &str, session: Option<&str>, target: &str) -> anyhow::Result<Value> {
    let (ok, out, err) = run(bin, session, &["agent", "get", target]).await?;
    let v = parse_json(&out);
    let has_error = v.get("error").is_some();
    if !ok || v.is_null() || has_error {
        bail!(
            "Still Agent agent get {target} failed: {}",
            truncate(&format!("{out} {err}").trim(), 400)
        );
    }
    v.pointer("/result/agent")
        .cloned()
        .or_else(|| v.get("result").cloned())
        .ok_or_else(|| anyhow!("Still Agent agent get {target}: no agent in response: {}", truncate(&out, 300)))
}

/// Submit a prompt (non-blocking) to a herdr agent.
pub async fn prompt(
    bin: &str,
    session: Option<&str>,
    target: &str,
    text: &str,
) -> anyhow::Result<Value> {
    let (ok, out, err) = run(bin, session, &["agent", "prompt", target, text]).await?;
    let v = parse_json(&out);
    let has_error = v.get("error").is_some();
    if !ok || v.is_null() || has_error {
        bail!(
            "Still Agent prompt {target} failed: {}",
            truncate(&format!("{out} {err}").trim(), 500)
        );
    }
    Ok(v)
}

pub async fn send_keys(
    bin: &str,
    session: Option<&str>,
    target: &str,
    keys: &[&str],
) -> anyhow::Result<String> {
    let mut args: Vec<&str> = vec!["agent", "send-keys", target];
    args.extend_from_slice(keys);
    let (ok, out, err) = run(bin, session, &args).await?;
    if !ok {
        bail!(
            "Still Agent send-keys {target} {:?} failed: {}",
            keys,
            truncate(&format!("{out} {err}").trim(), 400)
        );
    }
    Ok(out)
}

/// Read recent terminal output for a herdr agent (plain text).
pub async fn read_output(
    bin: &str,
    session: Option<&str>,
    target: &str,
    lines: u32,
) -> anyhow::Result<String> {
    let n = lines.to_string();
    let (ok, out, err) = run(
        bin,
        session,
        &[
            "agent",
            "read",
            target,
            "--source",
            "recent-unwrapped",
            "--lines",
            &n,
        ],
    )
    .await?;
    if !ok {
        bail!(
            "Still Agent read {target} failed: {}",
            truncate(&format!("{out} {err}").trim(), 400)
        );
    }
    Ok(out)
}

/// Strip ANSI escapes and TUI chrome (separator lines / prompt footer lines) from terminal text.
pub fn clean_output(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Drop CSI / OSC escape sequences.
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if n == '\u{7}' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    let mut lines: Vec<&str> = out.lines().collect();
    // Trim trailing TUI footer lines: dividers, prompt line, token/status counters.
    while let Some(last) = lines.last() {
        let t = last.trim();
        let divider = t.chars().count() >= 8
            && t.chars().all(|c| matches!(c, '─' | '━' | '═' | '-' | '–'));
        let chrome = t.is_empty()
            || divider
            || t.starts_with('~')
            || t.starts_with('↑')
            || t.starts_with('↓')
            || t.starts_with("context:")
            || t.starts_with("auto)");
        if chrome {
            lines.pop();
        } else {
            break;
        }
    }
    // Drop inner divider lines too.
    let cleaned: Vec<&str> = lines
        .into_iter()
        .filter(|l| {
            let t = l.trim();
            !(t.chars().count() >= 8 && t.chars().all(|c| matches!(c, '─' | '━' | '═' | '-' | '–')))
        })
        .collect();
    let mut joined = cleaned.join("\n").trim().to_string();
    if joined.chars().count() > 8000 {
        let tail: String = joined
            .chars()
            .rev()
            .take(8000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        joined = format!("…{tail}");
    }
    joined
}


/// Prefer the text after the submitted prompt echo (terminal UI shows history);
/// fall back to the cleaned tail if the prompt can't be located.
pub fn extract_after_prompt(raw: &str, prompt: &str) -> String {
    let p = prompt.trim();
    for take in [40usize, 24, 12] {
        let marker: String = p.chars().take(take).collect();
        if marker.chars().count() < 6 {
            continue;
        }
        if let Some(idx) = raw.rfind(&marker) {
            let after = &raw[idx + marker.len()..];
            let cleaned = clean_output(after);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    clean_output(raw)
}


// ===========================================================================
// Still Agent core management (rebranded upstream herdr release binary).
// The CLI adapter above talks JSON to the Still Agent core socket; the core
// binary lives at `still_agent_bin` and can be updated from the upstream
// release manifest (https://herdr.dev/latest.json) with sha256 verification.
// ===========================================================================

use std::path::PathBuf;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tokio::sync::Mutex;
use std::time::Duration;
use sha2::{Digest, Sha256};

const MANIFEST_URL: &str = "https://herdr.dev/latest.json";

#[derive(Clone)]
pub struct StillAgent {
    pub bin: String,
    cache: Arc<Mutex<StillCache>>,
}

#[derive(Clone, Default)]
struct StillCache {
    latest_version: Option<String>,
    latest_notes: Option<String>,
    checked_at: Option<String>,
    last_error: Option<String>,
    last_update: Option<Value>,
    updating: bool,
}

fn platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        _ => "unsupported",
    }
}

async fn core_version(bin: &str) -> Option<String> {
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

async fn http_get_bytes(url: &str, timeout_secs: u64, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
    let mut proxies: Vec<Option<String>> = Vec::new();
    for key in ["STILL_UPDATE_PROXY", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(p) = std::env::var(key) {
            if !p.trim().is_empty() {
                proxies.push(Some(p));
                break;
            }
        }
    }
    proxies.push(Some("http://127.0.0.1:7897".to_string()));
    proxies.push(None);

    let mut errors: Vec<String> = Vec::new();
    for proxy in proxies {
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .user_agent("PansAgentOS-StillAgent/0.1");
        if let Some(p) = &proxy {
            match reqwest::Proxy::all(p) {
                Ok(pr) => builder = builder.proxy(pr),
                Err(_) => continue,
            }
        }
        let client = match builder.build() {
            Ok(c) => c,
            Err(_) => continue,
        };
        match client.get(url).send().await {
            Ok(resp) => {
                if !resp.status().is_success() {
                    errors.push(format!("HTTP {} via proxy {:?}", resp.status(), proxy));
                    continue;
                }
                match resp.bytes().await {
                    Ok(b) => {
                        if b.len() > max_bytes {
                            bail!("download too large: {} bytes (limit {max_bytes})", b.len());
                        }
                        return Ok(b.to_vec());
                    }
                    Err(e) => errors.push(format!("read body failed: {e}")),
                }
            }
            Err(e) => errors.push(format!("{e} (proxy={proxy:?})")),
        }
    }
    bail!("failed to fetch {url}: {}", errors.join(" | "))
}

async fn fetch_manifest() -> anyhow::Result<Value> {
    let bytes = http_get_bytes(MANIFEST_URL, 25, 2 * 1024 * 1024).await?;
    serde_json::from_slice::<Value>(&bytes).map_err(|e| anyhow!("invalid update manifest: {e}"))
}

impl StillAgent {
    pub fn new(bin: String) -> Self {
        Self {
            bin,
            cache: Arc::new(Mutex::new(StillCache::default())),
        }
    }

    pub fn bin_path(&self) -> &str {
        &self.bin
    }

    pub async fn status(&self) -> Value {
        let core = core_version(&self.bin).await;
        let installed = std::path::Path::new(&self.bin).exists();
        let (latest, notes, checked, last_err, last_update, updating) = {
            let c = self.cache.lock().await;
            (
                c.latest_version.clone(),
                c.latest_notes.clone(),
                c.checked_at.clone(),
                c.last_error.clone(),
                c.last_update.clone(),
                c.updating,
            )
        };
        let update_available = match (&core, &latest) {
            (Some(c), Some(l)) => c != l,
            (None, Some(_)) => true,
            _ => false,
        };
        json!({
            "name": "Still Agent",
            "upstream": "herdrdev/herdr",
            "core_bin": self.bin,
            "core_installed": installed,
            "core_version": core,
            "latest_version": latest,
            "latest_notes": notes,
            "update_available": update_available,
            "checked_at": checked,
            "last_error": last_err,
            "last_update": last_update,
            "updating": updating,
            "platform": platform_key(),
        })
    }

    pub async fn check_update(&self) -> anyhow::Result<Value> {
        let res = fetch_manifest().await;
        match res {
            Ok(manifest) => {
                let version = manifest
                    .get("version")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().trim_start_matches('v').to_string());
                let notes = manifest
                    .get("notes")
                    .and_then(|v| v.as_str())
                    .map(|s| s.chars().take(600).collect::<String>());
                let mut c = self.cache.lock().await;
                c.latest_version = version;
                c.latest_notes = notes;
                c.checked_at = Some(chrono::Utc::now().to_rfc3339());
                c.last_error = None;
                drop(c);
                Ok(self.status().await)
            }
            Err(e) => {
                {
                    let mut c = self.cache.lock().await;
                    c.last_error = Some(e.to_string());
                }
                Err(e)
            }
        }
    }

    pub async fn update(&self, force: bool) -> anyhow::Result<Value> {
        {
            let mut c = self.cache.lock().await;
            if c.updating {
                bail!("Still Agent core update already in progress");
            }
            c.updating = true;
        }
        let res = self.do_update(force).await;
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
                Err(e) => {
                    c.last_error = Some(e.to_string());
                }
            }
        }
        res
    }

    async fn do_update(&self, force: bool) -> anyhow::Result<Value> {
        let manifest = fetch_manifest().await?;
        let latest = manifest
            .get("version")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_start_matches('v').to_string())
            .ok_or_else(|| anyhow!("update manifest missing version"))?;
        let notes = manifest.get("notes").and_then(|v| v.as_str()).map(|s| s.to_string());
        let current = core_version(&self.bin).await;
        if !force && current.as_deref() == Some(latest.as_str()) {
            return Ok(json!({
                "updated": false,
                "already_latest": true,
                "name": "Still Agent",
                "from_version": current,
                "to_version": latest,
                "message": format!("Still Agent core already up to date ({latest})"),
            }));
        }
        let key = platform_key();
        let url = manifest
            .pointer(&format!("/assets/{key}"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("no upstream release asset for platform {key}"))?
            .to_string();
        let expected_sha = manifest
            .pointer(&format!("/sha256/{key}"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_lowercase());

        let bytes = http_get_bytes(&url, 240, 300 * 1024 * 1024).await?;
        let actual_sha = hex::encode(Sha256::digest(&bytes));
        if let Some(exp) = &expected_sha {
            if exp != &actual_sha {
                bail!("sha256 mismatch: expected {exp}, got {actual_sha}");
            }
        }
        let target = PathBuf::from(&self.bin);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let fname = target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("still-agent-core");
        let tmp = target.with_file_name(format!(".{fname}.new-{}", std::process::id()));
        std::fs::write(&tmp, &bytes)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        // Verify the downloaded binary can report a version before swapping it in.
        let new_ver = core_version(tmp.to_string_lossy().as_ref())
            .await
            .ok_or_else(|| anyhow!("downloaded core failed --version check"))?;
        if new_ver != latest {
            let _ = std::fs::remove_file(&tmp);
            bail!("downloaded core reports version {new_ver}, expected {latest}");
        }
        let backup = target.with_file_name(format!("{fname}.prev"));
        if target.exists() {
            let _ = std::fs::remove_file(&backup);
            std::fs::rename(&target, &backup)?;
        }
        if let Err(e) = std::fs::rename(&tmp, &target) {
            // Try to restore the previous binary.
            if backup.exists() {
                let _ = std::fs::rename(&backup, &target);
            }
            let _ = std::fs::remove_file(&tmp);
            return Err(anyhow!("activate downloaded core failed: {e}"));
        }
        Ok(json!({
            "updated": true,
            "already_latest": false,
            "name": "Still Agent",
            "from_version": current,
            "to_version": new_ver,
            "path": target.to_string_lossy(),
            "backup": backup.to_string_lossy(),
            "upstream_url": url,
            "sha256": actual_sha,
            "notes": notes.map(|n| n.chars().take(600).collect::<String>()),
            "message": "Still Agent core updated; restart the core server to apply to existing sessions",
        }))
    }
}
