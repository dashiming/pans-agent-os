use anyhow::{anyhow, bail};
use serde_json::Value;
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
        .map_err(|e| anyhow!("failed to run herdr ({bin}): {e}"))?;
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
            "herdr agent get {target} failed: {}",
            truncate(&format!("{out} {err}").trim(), 400)
        );
    }
    v.pointer("/result/agent")
        .cloned()
        .or_else(|| v.get("result").cloned())
        .ok_or_else(|| anyhow!("herdr agent get {target}: no agent in response: {}", truncate(&out, 300)))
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
            "herdr prompt {target} failed: {}",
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
            "herdr send-keys {target} {:?} failed: {}",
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
            "herdr read {target} failed: {}",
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
