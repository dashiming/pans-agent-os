use std::collections::{BTreeSet, HashMap};
use std::net::Ipv4Addr;
use std::time::Duration;

use anyhow::anyhow;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::state::AppState;

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}


fn host_from_url(base_url: &str) -> String {
    let rest = base_url
        .split_once("://")
        .map(|x| x.1)
        .unwrap_or(base_url);
    let hostport = rest.split('/').next().unwrap_or(rest);
    // IPv6 not expected in LAN scans; handle [::1]:port minimally
    if let Some(stripped) = hostport.strip_prefix('[') {
        return stripped.split(']').next().unwrap_or("").to_string();
    }
    hostport.split(':').next().unwrap_or("").to_string()
}

fn local_ipv4s() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Ok(txt) = std::process::Command::new("ifconfig").output() {
        let s = String::from_utf8_lossy(&txt.stdout);
        for line in s.lines() {
            let l = line.trim();
            if !l.starts_with("inet ") {
                continue;
            }
            if let Some(ip) = l.split_whitespace().nth(1) {
                out.insert(ip.split('/').next().unwrap_or(ip).to_string());
            }
        }
    }
    if let Ok(txt) = std::process::Command::new("ip").args(["-4", "-o", "addr"]).output() {
        let s = String::from_utf8_lossy(&txt.stdout);
        for tok in s.split_whitespace() {
            if let Some((ip, _)) = tok.split_once('/') {
                if ip.parse::<Ipv4Addr>().is_ok() {
                    out.insert(ip.to_string());
                }
            }
        }
    }
    out
}

fn tailscale_hostname_for(ip: &str) -> Option<String> {
    let candidates = [
        "tailscale".to_string(),
        "/usr/local/bin/tailscale".to_string(),
        "/usr/bin/tailscale".to_string(),
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale".to_string(),
    ];
    for bin in candidates {
        let Ok(out) = std::process::Command::new(&bin)
            .args(["status", "--json"])
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) else {
            continue;
        };
        let mut entries: Vec<&Value> = Vec::new();
        if let Some(s) = v.get("Self") {
            entries.push(s);
        }
        if let Some(obj) = v.get("Peer").and_then(|p| p.as_object()) {
            for peer in obj.values() {
                entries.push(peer);
            }
        }
        for entry in entries {
            let mut ips: Vec<String> = Vec::new();
            if let Some(arr) = entry.get("TailscaleIPs").and_then(|x| x.as_array()) {
                for x in arr {
                    if let Some(s) = x.as_str() {
                        ips.push(s.to_string());
                    }
                }
            }
            for key in ["CurAddr", "Addr"] {
                if let Some(s) = entry.get(key).and_then(|x| x.as_str()) {
                    let ip_only = s.split(':').next().unwrap_or(s);
                    ips.push(ip_only.to_string());
                }
            }
            if ips.iter().any(|x| x == ip) {
                let hn = entry
                    .get("HostName")
                    .and_then(|x| x.as_str())
                    .or_else(|| entry.get("DNSName").and_then(|x| x.as_str()))
                    .unwrap_or("");
                if !hn.trim().is_empty() {
                    return Some(hn.trim().trim_end_matches('.').to_string());
                }
            }
        }
        return None;
    }
    None
}

fn reverse_dns_name(ip: &str) -> Option<String> {
    if ip.parse::<Ipv4Addr>().is_err() {
        return None;
    }
    let try_cmds: Vec<(&str, Vec<String>)> = vec![
        ("/usr/bin/dig", vec!["+short".into(), "-x".into(), ip.into()]),
        ("/usr/bin/host", vec![ip.into()]),
        ("/usr/bin/getent", vec!["hosts".into(), ip.into()]),
    ];
    for (bin, args) in try_cmds {
        let Ok(out) = std::process::Command::new(bin).args(&args).output() else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.contains("in-addr.arpa") {
                continue;
            }
            let candidate = if let Some(idx) = l.to_ascii_lowercase().find("pointer ") {
                l[idx + 8..].trim().split_whitespace().next().unwrap_or("")
            } else {
                l.split_whitespace().next().unwrap_or("")
            };
            let h = candidate.trim_end_matches('.').to_string();
            if !h.is_empty() && h != ip {
                return Some(h);
            }
        }
    }
    None
}

fn friendly_machine(raw: &str, fallback_node: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('.');
    let host = trimmed.split('.').next().unwrap_or("").trim();
    if host.is_empty() {
        return fallback_node.to_string();
    }
    if trimmed.parse::<std::net::IpAddr>().is_ok() {
        return fallback_node.to_string();
    }
    let lower = host.to_lowercase();
    if lower.contains("spark") {
        return "DGX Spark".to_string();
    }
    if lower.contains("macbook") {
        return "Mac M5".to_string();
    }
    if lower.contains("mac mini") || lower.contains("mac-mini") || lower.contains("macmin") || lower.contains("hiscene") {
        return "Mac mini".to_string();
    }
    host.to_string()
}

/// Human label for this machine, as it should appear in host/machine columns.
pub fn local_machine_label(cfg: &crate::config::Config) -> String {
    let node = cfg.node_name.trim();
    if node.parse::<std::net::IpAddr>().is_ok() {
        if let Some(name) = os_computer_name() {
            let trimmed = name.trim();
            if !trimmed.is_empty() && trimmed.parse::<std::net::IpAddr>().is_err() {
                return friendly_machine(trimmed, node);
            }
        }
    }
    friendly_machine(node, node)
}

#[cfg(target_os = "macos")]
fn os_computer_name() -> Option<String> {
    let out = std::process::Command::new("scutil")
        .arg("--get")
        .arg("ComputerName")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() {
        let fallback = std::process::Command::new("scutil")
            .arg("--get")
            .arg("LocalHostName")
            .output()
            .ok()?;
        if fallback.status.success() {
            let h = String::from_utf8_lossy(&fallback.stdout).trim().to_string();
            if !h.is_empty() {
                return Some(h);
            }
        }
    }
    Some(name)
}

#[cfg(not(target_os = "macos"))]
fn os_computer_name() -> Option<String> {
    std::fs::read_to_string("/etc/hostname").ok()
}

/// Auto-detect a human machine label for a model server host.
/// Priority: explicit MODEL_MACHINE_LABELS map -> local machine -> Tailscale peer names -> reverse DNS.
pub fn resolve_machine_label(state: &AppState, host: &str) -> String {
    let h = host.trim();
    if h.is_empty() {
        return String::new();
    }
    for pair in std::env::var("MODEL_MACHINE_LABELS").unwrap_or_default().split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.trim() == h && !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    if h == "127.0.0.1" || h == "localhost" || h == "::1" || local_ipv4s().contains(h) {
        return local_machine_label(&state.cfg);
    }
    if let Some(hn) = tailscale_hostname_for(h) {
        return friendly_machine(&hn, &state.cfg.node_name);
    }
    if let Some(hn) = reverse_dns_name(h) {
        return friendly_machine(&hn, &state.cfg.node_name);
    }
    String::new()
}

/// Normalize an endpoint URL: trim whitespace/trailing slash, keep `/v1` if the user included it.
pub fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

fn openai_root(base_url: &str) -> String {
    let b = base_url.trim_end_matches('/');
    if b.ends_with("/v1") {
        b.to_string()
    } else {
        format!("{b}/v1")
    }
}

/// Strip a trailing `/v1` to get the server origin (for /metrics, /slots).
fn origin(base_url: &str) -> String {
    let b = base_url.trim_end_matches('/');
    b.strip_suffix("/v1").unwrap_or(b).to_string()
}

fn num_opt(v: &Value, keys: &[&str]) -> Option<i64> {
    for k in keys {
        if let Some(n) = v.get(*k).and_then(|x| x.as_i64()) {
            if n > 0 {
                return Some(n);
            }
        }
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            if let Ok(n) = s.replace('_', "").parse::<i64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

struct ProbeData {
    protocol: String,
    models: Value,
    active_requests: i64,
}

async fn fetch_json(
    http: &reqwest::Client,
    url: &str,
    api_key: &str,
    timeout_ms: u64,
) -> Option<Value> {
    let mut req = http.get(url).timeout(Duration::from_millis(timeout_ms));
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let text = resp.text().await.ok()?;
    serde_json::from_str::<Value>(&text).ok()
}

async fn fetch_text(
    http: &reqwest::Client,
    url: &str,
    api_key: &str,
    timeout_ms: u64,
) -> Option<String> {
    let mut req = http.get(url).timeout(Duration::from_millis(timeout_ms));
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

/// Parse active requests from Prometheus /metrics or llama.cpp /slots.
async fn probe_active_requests(http: &reqwest::Client, base_url: &str, api_key: &str) -> i64 {
    let root = origin(base_url);
    if let Some(text) = fetch_text(http, &format!("{root}/metrics"), api_key, 900).await {
        let mut sum = 0f64;
        let mut found = false;
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let mut parts = l.split_whitespace();
            let Some(metric) = parts.next() else { continue };
            let name = metric.split('{').next().unwrap_or(metric);
            let lower = name.to_ascii_lowercase();
            let active_metric = lower.contains("num_running_reqs")
                || lower.contains("num_requests_running")
                || lower.contains("requests_processing")
                || lower.contains("request_running")
                || lower.contains("num_running");
            if active_metric {
                if let Some(v) = parts.last().and_then(|x| x.parse::<f64>().ok()) {
                    sum += v;
                    found = true;
                }
            }
        }
        if found {
            return sum.round() as i64;
        }
    }
    if let Some(v) = fetch_json(http, &format!("{root}/slots"), api_key, 900).await {
        if let Some(arr) = v.as_array() {
            let busy = arr
                .iter()
                .filter(|s| s.get("is_processing").and_then(|x| x.as_bool()).unwrap_or(false))
                .count();
            return busy as i64;
        }
    }
    0
}

async fn probe_http(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> Option<ProbeData> {
    let started = std::time::Instant::now();
    let oa = openai_root(base_url);
    if let Some(v) = fetch_json(http, &format!("{oa}/models"), api_key, 1500).await {
        if let Some(arr) = v.get("data").and_then(|x| x.as_array()) {
            if !arr.is_empty() {
                let mut models = Vec::new();
                for m in arr.iter().take(50) {
                    let id = m
                        .get("id")
                        .or_else(|| m.get("name"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    if id.is_empty() {
                        continue;
                    }
                    let ctx = num_opt(
                        m,
                        &[
                            "context_length",
                            "context_window",
                            "max_context_length",
                            "max_model_len",
                            "max_input_tokens",
                            "n_ctx",
                        ],
                    );
                    let mut obj = json!({"id": id});
                    if let Some(c) = ctx {
                        obj["context_length"] = json!(c);
                    }
                    if let Some(dn) = m.get("display_name").and_then(|x| x.as_str()) {
                        obj["display_name"] = json!(dn);
                    }
                    if let Some(ow) = m.get("owned_by").and_then(|x| x.as_str()) {
                        obj["owned_by"] = json!(ow);
                    }
                    models.push(obj);
                }
                if !models.is_empty() {
                    let active = probe_active_requests(http, base_url, api_key).await;
                    tracing::debug!(
                        "probe {}: {} models, active={}, {}ms",
                        base_url,
                        models.len(),
                        active,
                        started.elapsed().as_millis()
                    );
                    return Some(ProbeData {
                        protocol: "openai".to_string(),
                        models: Value::Array(models),
                        active_requests: active,
                    });
                }
            }
        }
    }
    // Ollama native discovery fallback.
    if let Some(v) = fetch_json(
        http,
        &format!("{}/api/tags", origin(base_url)),
        api_key,
        1200,
    )
    .await
    {
        if let Some(arr) = v.get("models").and_then(|x| x.as_array()) {
            let models: Vec<Value> = arr
                .iter()
                .take(50)
                .filter_map(|m| {
                    m.get("name")
                        .or_else(|| m.get("model"))
                        .and_then(|x| x.as_str())
                        .map(|id| json!({"id": id}))
                })
                .collect();
            if !models.is_empty() {
                let active = probe_active_requests(http, base_url, api_key).await;
                return Some(ProbeData {
                    protocol: "ollama".to_string(),
                    models: Value::Array(models),
                    active_requests: active,
                });
            }
        }
    }
    None
}

/// Probe all saved endpoints and update their status/models/active counts.
pub async fn refresh_all(state: &AppState) -> anyhow::Result<()> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT id, base_url, api_key, machine FROM pans_model_endpoints ORDER BY created_at",
    )
    .fetch_all(&state.pool)
    .await?;
    for (id, base_url, api_key, machine) in rows {
        let started = std::time::Instant::now();
        match probe_http(&state.http, &base_url, &api_key).await {
            Some(p) => {
                let ms = started.elapsed().as_millis() as i32;
                sqlx::query(
                    "UPDATE pans_model_endpoints SET status='online', latency_ms=$2, models=$3, \
                     protocol=$4, active_requests=$5, last_seen=now(), last_error=NULL, updated_at=now() \
                     WHERE id=$1",
                )
                .bind(id)
                .bind(ms)
                .bind(&p.models)
                .bind(&p.protocol)
                .bind(p.active_requests)
                .execute(&state.pool)
                .await?;
                if machine.trim().is_empty() {
                    let label = resolve_machine_label(state, &host_from_url(&base_url));
                    if !label.is_empty() {
                        let _ = sqlx::query(
                            "UPDATE pans_model_endpoints SET machine = $2 WHERE id = $1 AND machine = ''",
                        )
                        .bind(id)
                        .bind(label)
                        .execute(&state.pool)
                        .await;
                    }
                }
            }
            None => {
                sqlx::query(
                    "UPDATE pans_model_endpoints SET status='offline', active_requests=0, \
                     last_error='model probe failed (/v1/models, /api/tags)', updated_at=now() \
                     WHERE id=$1",
                )
                .bind(id)
                .execute(&state.pool)
                .await?;
            }
        }
    }
    Ok(())
}

/// Collect candidate hosts for LAN scan from env subnets/hosts, optional request override,
/// plus local IPv4 /24 subnets and 127.0.0.1.
fn candidate_hosts(state: &AppState, body: &Value) -> Vec<String> {
    let mut subnets: Vec<String> = Vec::new();
    if let Some(arr) = body.get("subnets").and_then(|v| v.as_array()) {
        for s in arr {
            if let Some(s) = s.as_str() {
                if !s.trim().is_empty() {
                    subnets.push(s.trim().to_string());
                }
            }
        }
    }
    if subnets.is_empty() && !state.cfg.model_scan_subnets.trim().is_empty() {
        for s in state.cfg.model_scan_subnets.split(',') {
            if !s.trim().is_empty() {
                subnets.push(s.trim().to_string());
            }
        }
    }
    if subnets.is_empty() {
        subnets = detect_local_subnets();
    }

    let mut hosts: BTreeSet<String> = BTreeSet::new();
    hosts.insert("127.0.0.1".to_string());
    for s in subnets {
        for h in expand_cidr(&s) {
            hosts.insert(h);
        }
    }
    for list in [&state.cfg.model_scan_hosts, body.get("hosts").and_then(|v| v.as_str()).unwrap_or("")] {
        for h in list.split(',') {
            let h = h.trim();
            if !h.is_empty() {
                hosts.insert(h.to_string());
            }
        }
    }
    hosts.into_iter().collect()
}

fn detect_local_subnets() -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if let Ok(txt) = std::process::Command::new("ifconfig").output() {
        let s = String::from_utf8_lossy(&txt.stdout);
        for line in s.lines() {
            let l = line.trim();
            if !l.starts_with("inet ") {
                continue;
            }
            let parts: Vec<&str> = l.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let ip = parts[1].split('/').next().unwrap_or("");
            let Ok(v4) = ip.parse::<Ipv4Addr>() else { continue };
            if v4.is_loopback() || v4.is_link_local() {
                continue;
            }
            // /24 assumption covers typical home/office LANs; skip tailnet /32-ish ranges by only keeping private RFC1918.
            let o = v4.octets();
            if o[0] == 10 || (o[0] == 192 && o[1] == 168) || (o[0] == 172 && (16..=31).contains(&o[1])) {
                let sub = format!("{}.{}.{}.0/24", o[0], o[1], o[2]);
                if seen.insert(sub.clone()) {
                    out.push(sub);
                }
            }
        }
    }
    if out.is_empty() {
        if let Ok(txt) = std::process::Command::new("ip").args(["-4", "-o", "addr"]).output() {
            let s = String::from_utf8_lossy(&txt.stdout);
            for tok in s.split_whitespace() {
                if let Some(ip) = tok.split('/').next() {
                    if let Ok(v4) = ip.parse::<Ipv4Addr>() {
                        let o = v4.octets();
                        if o[0] == 10 || (o[0] == 192 && o[1] == 168) || (o[0] == 172 && (16..=31).contains(&o[1])) {
                            let sub = format!("{}.{}.{}.0/24", o[0], o[1], o[2]);
                            if seen.insert(sub.clone()) {
                                out.push(sub);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn expand_cidr(cidr: &str) -> Vec<String> {
    let s = cidr.trim();
    if let Ok(ip) = s.parse::<Ipv4Addr>() {
        return vec![ip.to_string()];
    }
    let Some((base, bits_str)) = s.split_once('/') else {
        return vec![s.to_string()];
    };
    let Ok(ip) = base.parse::<Ipv4Addr>() else {
        return Vec::new();
    };
    let Ok(bits) = bits_str.parse::<u32>() else {
        return Vec::new();
    };
    if !(16..=32).contains(&bits) {
        return Vec::new();
    }
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    let start = u32::from(ip) & mask;
    let size = 1u32 << (32 - bits);
    let cap = 1024u32;
    let end = start.saturating_add(size);
    let mut out = Vec::new();
    let mut x = start;
    while x < end && out.len() < cap as usize {
        let v = Ipv4Addr::from(x);
        // skip network/broadcast for typical /24s except /31,/32
        let o = v.octets();
        let is_edge = bits < 31 && (x == start || x == end - 1);
        if !is_edge && !v.is_loopback() {
            out.push(format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3]));
        }
        x += 1;
    }
    out
}

/// Scan the LAN for OpenAI-compatible / Ollama model servers and upsert them.
pub async fn scan(state: &AppState, body: &Value) -> anyhow::Result<()> {
    let hosts = candidate_hosts(state, body);
    let ports: Vec<u16> = state
        .cfg
        .model_scan_ports
        .split(',')
        .filter_map(|p| p.trim().parse::<u16>().ok())
        .collect();
    tracing::info!(
        "model scan: {} hosts x {} ports",
        hosts.len(),
        ports.len()
    );
    // Probe explicitly configured hosts (e.g. Tailscale peers) directly first so a busy
    // LAN sweep cannot starve their TCP handshake.
    let mut extra_hosts: Vec<String> = Vec::new();
    for list in [
        state.cfg.model_scan_hosts.as_str(),
        body.get("hosts").and_then(|v| v.as_str()).unwrap_or(""),
    ] {
        for h in list.split(',') {
            let h = h.trim();
            if !h.is_empty() && !extra_hosts.iter().any(|x| x == h) {
                extra_hosts.push(h.to_string());
            }
        }
    }
    for host in &extra_hosts {
        for &port in &ports {
            let addr = format!("{host}:{port}");
            let ok = tokio::time::timeout(
                Duration::from_millis(700),
                tokio::net::TcpStream::connect(&addr),
            )
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false);
            if ok {
                let base_url = format!("http://{host}:{port}");
                upsert_and_probe(state, &base_url, "", "", "scan", None).await.ok();
            }
        }
    }

    let sem = std::sync::Arc::new(Semaphore::new(256));
    let mut set = tokio::task::JoinSet::new();
    for host in hosts {
        for &port in &ports {
            let sem = sem.clone();
            let host = host.clone();
            set.spawn(async move {
                let _permit = sem.acquire().await.ok()?;
                let addr = format!("{host}:{port}");
                let ok = tokio::time::timeout(
                    Duration::from_millis(280),
                    tokio::net::TcpStream::connect(&addr),
                )
                .await
                .map(|r| r.is_ok())
                .unwrap_or(false);
                if ok {
                    Some((host, port))
                } else {
                    None
                }
            });
        }
    }
    let mut open: Vec<(String, u16)> = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(x)) = res {
            open.push(x);
        }
    }
    tracing::info!("model scan: {} open tcp ports", open.len());
    for (host, port) in open {
        let base_url = format!("http://{host}:{port}");
        upsert_and_probe(state, &base_url, "", "", "scan", None).await.ok();
    }
    // Re-probe every saved endpoint so offline/online state stays fresh.
    refresh_all(state).await?;
    Ok(())
}

/// Upsert one endpoint and probe it immediately. Returns endpoint id if it looks like a model server.
async fn upsert_and_probe(
    state: &AppState,
    base_url: &str,
    name: &str,
    api_key_new: &str,
    source: &str,
    explicit_id: Option<Uuid>,
) -> anyhow::Result<Option<Uuid>> {
    let started = std::time::Instant::now();
    let probe = probe_http(&state.http, base_url, api_key_new).await;
    let Some(p) = probe else {
        return Ok(None);
    };
    let ms = started.elapsed().as_millis() as i32;
    let id = explicit_id.unwrap_or_else(Uuid::new_v4);
    let detected_machine = resolve_machine_label(state, &host_from_url(base_url));
    let row: Uuid = sqlx::query_scalar(
        "INSERT INTO pans_model_endpoints \
         (id, name, base_url, api_key, protocol, source, status, latency_ms, models, active_requests, last_seen, machine) \
         VALUES ($1,$2,$3,$4,$5,$6,'online',$7,$8,$9,now(),$10) \
         ON CONFLICT (base_url) DO UPDATE SET \
           status='online', latency_ms=EXCLUDED.latency_ms, models=EXCLUDED.models, \
           protocol=EXCLUDED.protocol, active_requests=EXCLUDED.active_requests, \
           last_seen=now(), last_error=NULL, updated_at=now(), \
           source=CASE WHEN pans_model_endpoints.source='manual' THEN 'manual' ELSE EXCLUDED.source END, \
           name=CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE pans_model_endpoints.name END, \
           api_key=CASE WHEN EXCLUDED.api_key <> '' THEN EXCLUDED.api_key ELSE pans_model_endpoints.api_key END, \
           machine=CASE WHEN pans_model_endpoints.machine = '' THEN EXCLUDED.machine ELSE pans_model_endpoints.machine END \
         RETURNING id",
    )
    .bind(id)
    .bind(name)
    .bind(base_url)
    .bind(api_key_new)
    .bind(&p.protocol)
    .bind(source)
    .bind(ms)
    .bind(&p.models)
    .bind(p.active_requests)
    .bind(&detected_machine)
    .fetch_one(&state.pool)
    .await?;
    Ok(Some(row))
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            for c in chars.by_ref() {
                if c == 'm' { break; }
            }
        } else {
            out.push(ch);
        }
    }
    let mut clean = String::with_capacity(out.len());
    let mut prev = '\0';
    for ch in out.chars() {
        if prev == '[' && ch.is_ascii_digit() {
            // drop trailing ANSI-ish fragments like "[1m]"
            continue;
        }
        clean.push(ch);
        prev = ch;
    }
    clean.replace("[1m]", "").replace("[0m", "")
}

fn magpie_agents_from_ls(stdout: &str) -> Vec<Value> {
    let mut agents = Vec::new();
    for raw in strip_ansi(stdout).lines() {
        if !raw.starts_with("  ") { continue; }
        let body = raw.trim_end();
        let body = body.trim_start();
        let spaces = body.find("  ").unwrap_or(usize::MAX);
        if spaces == usize::MAX { continue; }
        let name = body[..spaces].trim();
        let rest = body[spaces..].trim();
        if name.is_empty() || rest.is_empty() { continue; }
        let mut it = rest.split_whitespace();
        let model = it.next().unwrap_or("").replace("[m]", "").replace("[0m", "");
        if model.is_empty() || model == "—" || !model.contains('/') { continue; }
        let detail = rest[model.len()..].trim();
        agents.push(serde_json::json!({ "name": name, "model": model, "detail": detail }));
    }
    agents
}

pub async fn magpie_status(state: &AppState) -> anyhow::Result<Value> {
    let url = state.cfg.magpie_url.trim().trim_end_matches('/').to_string();
    let empty = Value::Null;
    let models_url = format!("{url}/v1/models");
    let usage_url = format!("{url}/v1/magpie/usage");
    let accounts_url = format!("{url}/v1/magpie/accounts");
    let quotas_url = format!("{url}/v1/magpie/quotas");
    let models_fut = fetch_json(&state.http, &models_url, "", 1200);
    let usage_fut = fetch_json(&state.http, &usage_url, "", 1200);
    let accounts_fut = fetch_json(&state.http, &accounts_url, "", 1200);
    let quotas_fut = fetch_json(&state.http, &quotas_url, "", 1200);
    let (models, usage, accounts, quotas) = tokio::join!(models_fut, usage_fut, accounts_fut, quotas_fut);
    let online = models.is_some();
    let model_list = models.as_ref().and_then(|v| v.get("data")).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let magpie_agents: Vec<Value> = if online {
        let bin = state.cfg.magpie_bin.clone();
        let out = tokio::task::spawn_blocking(move || std::process::Command::new(&bin).arg("ls").output())
            .await
            .ok()
            .and_then(|r| r.ok())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        magpie_agents_from_ls(&out)
    } else { Vec::new() };
    Ok(serde_json::json!({
        "url": url,
        "online": online,
        "models": model_list,
        "model_count": model_list.len(),
        "usage": usage.unwrap_or(empty),
        "accounts": accounts.and_then(|v| v.get("data").cloned()).unwrap_or(serde_json::json!([])),
        "quotas": quotas.and_then(|v| v.get("data").cloned()).unwrap_or(serde_json::json!([])),
        "agents": magpie_agents,
        "checked_at": chrono::Utc::now().to_rfc3339(),
    }))
}

pub async fn list_models(state: &AppState) -> anyhow::Result<Value> {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ( \
           SELECT e.id, e.name, e.machine, e.base_url, e.protocol, e.source, e.status, e.latency_ms, \
                  e.models, e.active_requests, e.last_seen, e.last_error, e.created_at, e.updated_at, \
                  (SELECT COALESCE(jsonb_agg(jsonb_build_object( \
                       'task_id', t.id, 'agent_id', t.agent_id, 'agent_host', a.host, \
                       'model_name', a.model_name, 'status', t.status, \
                       'prompt', left(t.prompt, 160), 'created_at', t.created_at, \
                       'parent_task_id', t.parent_task_id \
                   ) ORDER BY t.created_at), '[]'::jsonb) \
                   FROM pans_tasks t JOIN pans_agent_profiles a ON a.id = t.agent_id \
                   WHERE a.model_endpoint_id = e.id AND t.finished_at IS NULL \
                     AND t.status IN ('queued','running','waiting_approval','cancelling')) AS active_calls, \
                  (SELECT COALESCE(jsonb_agg(jsonb_build_object( \
                       'id', a.id, 'name', a.name, 'kind', a.kind, 'status', a.status, \
                       'host', a.host, 'model_name', a.model_name, 'current_task_id', a.current_task_id \
                   ) ORDER BY a.id), '[]'::jsonb) \
                   FROM pans_agent_profiles a WHERE a.model_endpoint_id = e.id) AS assigned_agents \
           FROM pans_model_endpoints e \
           ORDER BY (e.status = 'online') DESC, e.name, e.base_url \
         ) t",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(rows)
}

pub async fn update_endpoint(
    state: &AppState,
    id: Uuid,
    body: &Value,
) -> anyhow::Result<Option<Value>> {
    let name = body.get("name").and_then(|v| v.as_str());
    let machine = body.get("machine").and_then(|v| v.as_str());
    if name.is_none() && machine.is_none() {
        return Ok(None);
    }
    let n = sqlx::query(
        "UPDATE pans_model_endpoints SET \
           name = COALESCE($2, name), machine = COALESCE($3, machine), updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(machine)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(None);
    }
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM ( \
           SELECT id, name, machine, base_url, protocol, source, status, latency_ms, models, \
                  active_requests, last_seen, last_error, created_at, updated_at \
           FROM pans_model_endpoints WHERE id = $1) t",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(row)
}

pub async fn add_endpoint(
    state: &AppState,
    body: &Value,
) -> anyhow::Result<Result<Value, String>> {
    let raw_url = body.get("base_url").and_then(|v| v.as_str()).unwrap_or("");
    let base_url = normalize_base_url(raw_url);
    if base_url.is_empty() || !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Ok(Err("base_url must start with http:// or https://".to_string()));
    }
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let api_key = body.get("api_key").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let existing: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, api_key FROM pans_model_endpoints WHERE base_url = $1",
    )
    .bind(&base_url)
    .fetch_optional(&state.pool)
    .await?;
    let id = existing.as_ref().map(|x| x.0).unwrap_or_else(Uuid::new_v4);
    let key = if !api_key.trim().is_empty() {
        api_key
    } else {
        existing.map(|x| x.1).unwrap_or_default()
    };
    let found = upsert_and_probe(state, &base_url, &name, &key, "manual", Some(id)).await?;
    if found.is_some() {
        if let Some(machine) = body.get("machine").and_then(|v| v.as_str()) {
            if !machine.trim().is_empty() {
                let _ = sqlx::query("UPDATE pans_model_endpoints SET machine = $2 WHERE id = $1")
                    .bind(id)
                    .bind(machine.trim())
                    .execute(&state.pool)
                    .await;
            }
        }
    }
    if found.is_none() {
        return Ok(Err(format!(
            "no model server detected at {} (/v1/models and /api/tags failed)",
            base_url
        )));
    }
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(t) FROM ( \
           SELECT id, name, machine, base_url, protocol, source, status, latency_ms, models, \
                  active_requests, last_seen, last_error, created_at, updated_at \
           FROM pans_model_endpoints WHERE id = $1) t",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(Ok(row.unwrap_or_else(|| json!({"id": id}))))
}

pub async fn delete_endpoint(state: &AppState, id: Uuid) -> anyhow::Result<bool> {
    let n = sqlx::query("DELETE FROM pans_model_endpoints WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n > 0 {
        let _ = sqlx::query(
            "UPDATE pans_agent_profiles SET model_name = '' WHERE model_endpoint_id IS NULL",
        )
        .execute(&state.pool)
        .await;
    }
    Ok(n > 0)
}

/// Assign a discovered model to an existing agent (or clear with endpoint_id null/empty).
pub async fn assign_model(
    state: &AppState,
    agent_id: &str,
    body: &Value,
) -> anyhow::Result<Result<Value, String>> {
    let ep_raw = body.get("endpoint_id").and_then(|v| v.as_str()).unwrap_or("").trim();
    let model = body.get("model").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let agent_exists: Option<bool> =
        sqlx::query_scalar("SELECT enabled FROM pans_agent_profiles WHERE id = $1")
            .bind(agent_id)
            .fetch_optional(&state.pool)
            .await?;
    if agent_exists.is_none() {
        return Ok(Err("agent not found".to_string()));
    }
    if ep_raw.is_empty() || model.is_empty() {
        sqlx::query(
            "UPDATE pans_agent_profiles SET model_endpoint_id = NULL, model_name = '' WHERE id = $1",
        )
        .bind(agent_id)
        .execute(&state.pool)
        .await?;
        return Ok(Ok(json!({"agent_id": agent_id, "endpoint_id": null, "model": ""})));
    }
    let Ok(ep_id) = ep_raw.parse::<Uuid>() else {
        return Ok(Err("invalid endpoint_id".to_string()));
    };
    let models: Option<Value> =
        sqlx::query_scalar("SELECT models FROM pans_model_endpoints WHERE id = $1")
            .bind(ep_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some(models) = models else {
        return Ok(Err("model endpoint not found".to_string()));
    };
    let exists = models
        .as_array()
        .map(|arr| {
            arr.iter()
                .any(|m| m.get("id").and_then(|x| x.as_str()) == Some(model.as_str()))
        })
        .unwrap_or(false);
    if !exists {
        return Ok(Err(format!(
            "model '{model}' not advertised by endpoint (run scan/refresh first)"
        )));
    }
    sqlx::query(
        "UPDATE pans_agent_profiles SET model_endpoint_id = $2, model_name = $3 WHERE id = $1",
    )
    .bind(agent_id)
    .bind(ep_id)
    .bind(&model)
    .execute(&state.pool)
    .await?;
    Ok(Ok(json!({"agent_id": agent_id, "endpoint_id": ep_id, "model": model})))
}

/// Minimal helper used by the Pi adapter when injecting a LAN model provider.
pub async fn endpoint_for_agent(
    pool: &PgPool,
    agent_id: &str,
) -> anyhow::Result<Option<(Uuid, String, String, String, Value)>> {
    let row: Option<(Uuid, String, String, String, Value)> = sqlx::query_as(
        "SELECT p.model_endpoint_id, p.model_name, e.base_url, e.api_key, e.models \
         FROM pans_agent_profiles p JOIN pans_model_endpoints e ON e.id = p.model_endpoint_id \
         WHERE p.id = $1 AND p.model_endpoint_id IS NOT NULL AND p.model_name <> ''",
    )
    .bind(agent_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub fn model_context_length(models: &Value, model_id: &str) -> Option<i64> {
    models.as_array().and_then(|arr| {
        arr.iter()
            .find(|m| m.get("id").and_then(|x| x.as_str()) == Some(model_id))
            .and_then(|m| m.get("context_length").and_then(|x| x.as_i64()))
    })
}

/// Validate base_url helper for tests / errors.
pub fn validate_url(raw: &str) -> Result<String, anyhow::Error> {
    let u = normalize_base_url(raw);
    if u.is_empty() {
        return Err(anyhow!("base_url is empty"));
    }
    Ok(truncate(&u, 200))
}

#[cfg(test)]
mod tests {
    use super::friendly_machine;

    #[test]
    fn friendly_machine_maps_known_hosts() {
        assert_eq!(friendly_machine("DGX-SPARK-01", "fb"), "DGX Spark");
        assert_eq!(friendly_machine("MacBook-Pro.local", "fb"), "Mac M5");
        assert_eq!(friendly_machine("mac-mini-1", "fb"), "Mac mini");
        assert_eq!(friendly_machine("Mac mini", "fb"), "Mac mini");
        assert_eq!(friendly_machine("hiscene-node", "fb"), "Mac mini");
        assert_eq!(friendly_machine("macmini.local", "fb"), "Mac mini");
        assert_eq!(friendly_machine("workstation", "fb"), "workstation");
        assert_eq!(friendly_machine("", "fallback"), "fallback");
        assert_eq!(friendly_machine("192.168.18.18", "fallback"), "fallback");
        assert_eq!(friendly_machine("192.168.18.18", "192.168.18.18"), "192.168.18.18");
    }
}
