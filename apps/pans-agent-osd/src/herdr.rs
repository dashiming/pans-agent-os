use anyhow::{anyhow, bail};
use serde_json::{json, Value};
use tokio::process::Command;

/// Test-only override for the herdr-core binary (fake shell script injection).
/// Production always uses the `bin` argument.
#[cfg(test)]
static TEST_BIN: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
    std::sync::OnceLock::new();

#[cfg(test)]
fn override_bin(bin: &str) -> String {
    let cell = TEST_BIN.get_or_init(|| std::sync::Mutex::new(None));
    let guard = cell.lock().unwrap();
    guard
        .as_ref()
        .cloned()
        .unwrap_or_else(|| bin.to_string())
}

/// Run a herdr CLI subcommand, optionally scoped to a named session.
/// Returns (success, stdout, stderr).
pub async fn run(
    bin: &str,
    session: Option<&str>,
    args: &[&str],
) -> anyhow::Result<(bool, String, String)> {
    #[cfg(test)]
    let bin = override_bin(bin);
    let bin_ref: &str = &bin;
    let mut cmd = Command::new(bin_ref);
    if let Some(s) = session {
        if !s.trim().is_empty() {
            cmd.arg("--session").arg(s.trim());
        }
    }
    cmd.args(args);
    let out = cmd
        .output()
        .await
        .map_err(|e| anyhow!("failed to run Herdr core ({bin_ref}): {e}"))?;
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
            "Herdr agent get {target} failed: {}",
            truncate(&format!("{out} {err}").trim(), 400)
        );
    }
    v.pointer("/result/agent")
        .cloned()
        .or_else(|| v.get("result").cloned())
        .ok_or_else(|| anyhow!("Herdr agent get {target}: no agent in response: {}", truncate(&out, 300)))
}

/// Probe whether a herdr target exists and is reachable. Unlike `agent_get`
/// this never treats a busy/blocked status as a failure — existence is all we
/// ask (used to validate the evolution target before queueing the daily task).
pub async fn agent_exists(bin: &str, session: Option<&str>, target: &str) -> anyhow::Result<()> {
    agent_get(bin, session, target).await.map(|_| ())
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
            "Herdr prompt {target} failed: {}",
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
            "Herdr send-keys {target} {:?} failed: {}",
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
            "Herdr read {target} failed: {}",
            truncate(&format!("{out} {err}").trim(), 400)
        );
    }
    Ok(out)
}

/// Strip ANSI escapes and TUI chrome (separator lines / prompt footer lines) from terminal text.
pub fn clean_output(raw: &str) -> String {
    // ANSI stripping is delegated to agent::strip_ansi - the full state machine
    // (CSI plus OSC/DCS/SOS/PM/APC with BEL, ESC-backslash and 0x9C terminators).
    // The old inline version only knew BEL-terminated OSC, so ESC-backslash
    // payloads and DCS/charset sequences leaked into the output as text.
    let mut stripped = crate::agent::strip_ansi(raw);
    // retain() filters CR in place; a second collect() would peak at 2x the
    // capture size in memory for large herdr captures.
    stripped.retain(|c| c != '\r');
    let mut lines: Vec<&str> = stripped.lines().collect();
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
// Herdr core management (rebranded upstream herdr release binary).
// The CLI adapter above talks JSON to the Herdr core socket; the core
// binary lives at `herdr_bin` and can be updated from the upstream
// release manifest (https://herdr.dev/latest.json) with sha256 verification.
// ===========================================================================

use std::path::PathBuf;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tokio::sync::Mutex;
use sha2::{Digest, Sha256};

const MANIFEST_URL: &str = "https://herdr.dev/latest.json";

#[derive(Clone)]
pub struct HerdrCore {
    pub bin: String,
    cache: Arc<Mutex<HerdrCache>>,
}

#[derive(Clone, Default)]
struct HerdrCache {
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

async fn fetch_manifest() -> anyhow::Result<Value> {
    let bytes = crate::http::get_bytes(MANIFEST_URL, 25, 2 * 1024 * 1024).await?;
    serde_json::from_slice::<Value>(&bytes).map_err(|e| anyhow!("invalid update manifest: {e}"))
}

impl HerdrCore {
    pub fn new(bin: String) -> Self {
        Self {
            bin,
            cache: Arc::new(Mutex::new(HerdrCache::default())),
        }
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
            "name": "Herdr",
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
                bail!("Herdr core update already in progress");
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
                "name": "Herdr",
                "from_version": current,
                "to_version": latest,
                "message": format!("Herdr core already up to date ({latest})"),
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

        let bytes = crate::http::get_bytes(&url, 240, 300 * 1024 * 1024).await?;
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
            .unwrap_or("herdr-core");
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
            "name": "Herdr",
            "from_version": current,
            "to_version": new_ver,
            "path": target.to_string_lossy(),
            "backup": backup.to_string_lossy(),
            "upstream_url": url,
            "sha256": actual_sha,
            "notes": notes.map(|n| n.chars().take(600).collect::<String>()),
            "message": "Herdr core updated; restart the core server to apply to existing sessions",
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_output_strips_sgr_colors() {
        assert_eq!(clean_output("\x1b[31mred\x1b[0m"), "red");
    }

    #[test]
    fn clean_output_strips_osc_with_all_st_terminators() {
        // BEL-terminated OSC (window title).
        assert_eq!(clean_output("a\x1b]0;title\x07b"), "ab");
        // ESC-backslash terminated OSC - the old inline stripper only knew BEL
        // and would have swallowed everything after "]0;title" as payload.
        assert_eq!(clean_output("a\x1b]0;title\x1b\\b"), "ab");
    }

    #[test]
    fn clean_output_strips_dcs_and_carriage_returns() {
        // DCS sequence - the old version leaked "P1;2qy" plus the terminator.
        assert_eq!(clean_output("x\x1bP1;2qy\x1b\\z"), "xz");
        assert_eq!(clean_output("line1\rline2"), "line1line2");
    }

    #[test]
    fn clean_output_trims_tui_chrome() {
        let raw = "answer\n────────────\n↑ 1.2k tok\ncontext: 50% used\n";
        assert_eq!(clean_output(raw), "answer");
        // Inner dividers are dropped too.
        assert_eq!(clean_output("a\n────────\nb"), "a\nb");
    }

    #[test]
    fn clean_output_truncates_to_8000_char_tail() {
        // Distinct segments: a head-keeping implementation would keep the x's
        // and fail both the ends_with and the !contains assertions.
        let raw = format!("{}{}", "x".repeat(1000), "y".repeat(8000));
        let out = clean_output(&raw);
        assert!(out.starts_with('…'));
        assert_eq!(out.chars().count(), 8001);
        assert!(out.ends_with('y'));
        assert!(!out.contains('x'));
    }

    #[test]
    fn clean_output_charset_designator_does_not_eat_text() {
        // ESC ( B followed by a quote: the generic-ESC parser must consume
        // exactly intermediate '(' + final 'B' and leave the rest alone.
        assert_eq!(clean_output("x\x1b(B \"hi\""), "x \"hi\"");
    }
}
