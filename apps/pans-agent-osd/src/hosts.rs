//! Host memory monitor: samples memory usage of this node and optional remote
//! hosts over SSH, keeping a rolling history for the Dashboard charts.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::Mutex;

const SAMPLE_INTERVAL_SECS: u64 = 3;
const MAX_POINTS: usize = 300;

#[derive(Clone)]
pub struct HostMonitor {
    inner: Arc<Mutex<HostState>>,
}

struct HostState {
    hosts: Vec<HostSeries>,
}

#[derive(Clone)]
struct HostSeries {
    name: String,
    target: Option<String>,
    online: bool,
    total_bytes: u64,
    used_bytes: u64,
    available_bytes: u64,
    swap_total_bytes: u64,
    swap_used_bytes: u64,
    used_percent: f64,
    error: Option<String>,
    updated_at: i64,
    points: VecDeque<MemoryPoint>,
}

#[derive(Clone)]
struct MemoryPoint {
    t: i64,
    used_percent: f64,
    used_bytes: u64,
    total_bytes: u64,
}

struct MemSample {
    total_bytes: u64,
    used_bytes: u64,
    available_bytes: u64,
    swap_total_bytes: u64,
    swap_used_bytes: u64,
}

impl HostSeries {
    fn new(name: String, target: Option<String>) -> Self {
        Self {
            name,
            target,
            online: false,
            total_bytes: 0,
            used_bytes: 0,
            available_bytes: 0,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            used_percent: 0.0,
            error: None,
            updated_at: 0,
            points: VecDeque::new(),
        }
    }

    fn to_json(&self) -> Value {
        let pct = if self.total_bytes > 0 {
            (self.used_bytes as f64 / self.total_bytes as f64 * 100.0 * 10.0).round() / 10.0
        } else {
            0.0
        };
        let points: Vec<Value> = self
            .points
            .iter()
            .map(|p| {
                json!({
                    "t": p.t,
                    "used_percent": (p.used_percent * 10.0).round() / 10.0,
                    "used_bytes": p.used_bytes,
                    "total_bytes": p.total_bytes,
                })
            })
            .collect();
        json!({
            "name": self.name,
            "target": self.target,
            "online": self.online,
            "total_bytes": self.total_bytes,
            "used_bytes": self.used_bytes,
            "available_bytes": self.available_bytes,
            "swap_total_bytes": self.swap_total_bytes,
            "swap_used_bytes": self.swap_used_bytes,
            "used_percent": pct,
            "error": self.error,
            "updated_at": self.updated_at,
            "history": points,
        })
    }
}

impl HostMonitor {
    pub fn new(node_name: String, targets: Vec<(String, String)>) -> Self {
        let mut hosts = vec![HostSeries::new(node_name, None)];
        for (name, target) in targets {
            if !hosts.iter().any(|h| h.name == name) && !target.trim().is_empty() {
                hosts.push(HostSeries::new(name, Some(target)));
            }
        }
        Self {
            inner: Arc::new(Mutex::new(HostState { hosts })),
        }
    }

    pub fn spawn_sampler(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                me.sample_once().await;
                tokio::time::sleep(Duration::from_secs(SAMPLE_INTERVAL_SECS)).await;
            }
        });
    }

    async fn sample_once(&self) {
        let targets: Vec<(String, Option<String>)> = {
            let st = self.inner.lock().await;
            st.hosts
                .iter()
                .map(|h| (h.name.clone(), h.target.clone()))
                .collect()
        };
        let mut set = tokio::task::JoinSet::new();
        for (name, target) in targets {
            set.spawn(async move {
                let res = match target {
                    None => collect_local().await,
                    Some(t) => collect_remote(&t).await,
                };
                (name, res)
            });
        }
        let mut results = Vec::new();
        while let Some(r) = set.join_next().await {
            if let Ok(x) = r {
                results.push(x);
            }
        }
        let now = chrono::Utc::now().timestamp_millis();
        let mut st = self.inner.lock().await;
        for (name, res) in results {
            let Some(host) = st.hosts.iter_mut().find(|h| h.name == name) else {
                continue;
            };
            host.updated_at = now;
            match res {
                Ok(s) => {
                    host.online = true;
                    host.error = None;
                    host.total_bytes = s.total_bytes;
                    host.used_bytes = s.used_bytes;
                    host.available_bytes = s.available_bytes;
                    host.swap_total_bytes = s.swap_total_bytes;
                    host.swap_used_bytes = s.swap_used_bytes;
                    host.used_percent = if s.total_bytes > 0 {
                        s.used_bytes as f64 / s.total_bytes as f64 * 100.0
                    } else {
                        0.0
                    };
                    host.points.push_back(MemoryPoint {
                        t: now,
                        used_percent: host.used_percent,
                        used_bytes: s.used_bytes,
                        total_bytes: s.total_bytes,
                    });
                    while host.points.len() > MAX_POINTS {
                        host.points.pop_front();
                    }
                }
                Err(e) => {
                    host.online = false;
                    host.error = Some(e);
                }
            }
        }
    }

    pub async fn snapshot(&self) -> Value {
        let st = self.inner.lock().await;
        let hosts: Vec<Value> = st.hosts.iter().map(|h| h.to_json()).collect();
        json!({
            "sampled_at": chrono::Utc::now().timestamp_millis(),
            "interval_secs": SAMPLE_INTERVAL_SECS,
            "hosts": hosts,
        })
    }
}

fn run_metric_command(target: Option<&str>) -> tokio::process::Command {
    // Portable probe: Linux /proc/meminfo first, macOS sysctl+vm_stat fallback.
    const SH_CMD: &str = "if [ -r /proc/meminfo ]; then echo __MEMINFO__; cat /proc/meminfo; echo __SWAP__; cat /proc/swaps 2>/dev/null; else echo __MAC__; sysctl -n hw.memsize 2>/dev/null; vm_stat 2>/dev/null; echo __SWAP__; sysctl -n vm.swapusage 2>/dev/null; fi";
    match target {
        None => {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", SH_CMD]);
            cmd
        }
        Some(t) => {
            let mut cmd = tokio::process::Command::new("ssh");
            cmd.args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=4",
                "-o",
                "StrictHostKeyChecking=no",
                t,
                SH_CMD,
            ]);
            cmd
        }
    }
}

async fn collect_local() -> Result<MemSample, String> {
    // sysinfo: cross-platform memory sampling without spawning a shell or
    // parsing /proc/meminfo|vm_stat text. Linux semantics match the old
    // parser exactly (used = total - available; swap_used = total - free).
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let total = sys.total_memory();
    if total == 0 {
        return Err("sysinfo returned no memory data".to_string());
    }
    let available = sys.available_memory().min(total);
    let used = total.saturating_sub(available);
    let swap_total = sys.total_swap();
    let swap_used = swap_total.saturating_sub(sys.free_swap());
    Ok(MemSample {
        total_bytes: total,
        used_bytes: used,
        available_bytes: available,
        swap_total_bytes: swap_total,
        swap_used_bytes: swap_used,
    })
}

async fn collect_remote(target: &str) -> Result<MemSample, String> {
    collect_with(Some(target)).await
}

async fn collect_with(target: Option<&str>) -> Result<MemSample, String> {
    let mut cmd = run_metric_command(target);
    cmd.stdin(std::process::Stdio::null());
    let out = tokio::time::timeout(Duration::from_secs(7), cmd.output())
        .await
        .map_err(|_| "ssh/metrics timeout".to_string())?
        .map_err(|e| format!("run metrics command failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "metrics command exited {}: {}",
            out.status,
            err.trim().chars().take(200).collect::<String>()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_metrics(&text)
}

fn parse_metrics(text: &str) -> Result<MemSample, String> {
    if text.contains("__MEMINFO__") {
        parse_linux(text)
    } else if text.contains("__MAC__") {
        parse_macos(text)
    } else {
        Err("unrecognized metrics output".to_string())
    }
}

fn parse_linux(text: &str) -> Result<MemSample, String> {
    let mut total = 0u64;
    let mut available = 0u64;
    let mut free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    let mut swap_total = 0u64;
    let mut swap_free = 0u64;
    let mut in_meminfo = false;
    for line in text.lines() {
        let l = line.trim();
        if l == "__MEMINFO__" {
            in_meminfo = true;
            continue;
        }
        if l == "__SWAP__" {
            in_meminfo = false;
            continue;
        }
        if !in_meminfo {
            continue;
        }
        let mut parts = l.split_whitespace();
        let key = parts.next().unwrap_or("");
        let val: u64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        match key {
            "MemTotal:" => total = val * 1024,
            "MemAvailable:" => available = val * 1024,
            "MemFree:" => free = val * 1024,
            "Buffers:" => buffers = val * 1024,
            "Cached:" => cached = val * 1024,
            "SwapTotal:" => swap_total = val * 1024,
            "SwapFree:" => swap_free = val * 1024,
            _ => {}
        }
    }
    if total == 0 {
        return Err("MemTotal missing".to_string());
    }
    if available == 0 {
        available = free + buffers + cached;
    }
    let available = available.min(total);
    let used = total.saturating_sub(available);
    let swap_used = swap_total.saturating_sub(swap_free);
    Ok(MemSample {
        total_bytes: total,
        used_bytes: used,
        available_bytes: available,
        swap_total_bytes: swap_total,
        swap_used_bytes: swap_used,
    })
}

fn parse_macos(text: &str) -> Result<MemSample, String> {
    let mut total = 0u64;
    let mut page_size = 16384u64;
    let mut active = 0u64;
    let mut wired = 0u64;
    let mut compressed = 0u64;
    let mut free = 0u64;
    let mut inactive = 0u64;
    let mut speculative = 0u64;
    let mut swap_total = 0u64;
    let mut swap_used = 0u64;
    let mut in_swap = false;
    for line in text.lines() {
        let l = line.trim();
        if l == "__MAC__" {
            continue;
        }
        if l == "__SWAP__" {
            in_swap = true;
            continue;
        }
        if in_swap {
            // "total = 2048.00M  used = 1024.00M  free = 1024.00M  (encrypted)"
            if l.starts_with("total =") {
                swap_total = parse_mac_size(l.split("total =").nth(1).and_then(|s| s.trim().split_whitespace().next()));
                swap_used = parse_mac_size(l.split("used =").nth(1).and_then(|s| s.trim().split_whitespace().next()));
            }
            continue;
        }
        if l.contains("page size of") {
            if let Some(idx) = l.find("page size of") {
                let tail = &l[idx + "page size of".len()..];
                if let Some(num) = tail.split_whitespace().next() {
                    if let Ok(v) = num.parse::<u64>() {
                        page_size = v;
                    }
                }
            }
        }
        if let Ok(v) = l.trim().parse::<u64>() {
            if total == 0 {
                total = v;
                continue;
            }
        }
        let pages = |key: &str| -> Option<u64> {
            l.strip_prefix(key)
                .map(|rest| rest.trim().trim_end_matches('.').trim().parse::<u64>().unwrap_or(0))
        };
        if let Some(v) = pages("Pages active:") {
            active = v;
        } else if let Some(v) = pages("Pages wired down:") {
            wired = v;
        } else if let Some(v) = pages("Pages occupied by compressor:") {
            compressed = v;
        } else if let Some(v) = pages("Pages free:") {
            free = v;
        } else if let Some(v) = pages("Pages inactive:") {
            inactive = v;
        } else if let Some(v) = pages("Pages speculative:") {
            speculative = v;
        }
    }
    if total == 0 {
        return Err("hw.memsize missing".to_string());
    }
    let mut used = (active + wired + compressed) * page_size;
    if used > total {
        used = total;
    }
    let available = total.saturating_sub(used).max((free + inactive + speculative) * page_size);
    Ok(MemSample {
        total_bytes: total,
        used_bytes: used,
        available_bytes: available.min(total),
        swap_total_bytes: swap_total,
        swap_used_bytes: swap_used,
    })
}

fn parse_mac_size(tok: Option<&str>) -> u64 {
    let Some(tok) = tok else { return 0 };
    let (num, mult) = if let Some(v) = tok.strip_suffix('G') {
        (v, 1024u64 * 1024 * 1024)
    } else if let Some(v) = tok.strip_suffix('M') {
        (v, 1024u64 * 1024)
    } else if let Some(v) = tok.strip_suffix('K') {
        (v, 1024u64)
    } else if let Some(v) = tok.strip_suffix('B') {
        (v, 1u64)
    } else {
        (tok, 1u64)
    };
    let num = num.trim();
    if let Ok(f) = num.parse::<f64>() {
        (f * mult as f64) as u64
    } else if let Ok(v) = num.parse::<u64>() {
        v * mult
    } else {
        0
    }
}
