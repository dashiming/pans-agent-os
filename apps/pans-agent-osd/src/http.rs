use anyhow::bail;
use std::time::Duration;

/// Fetch a URL as bytes, trying proxy env vars (plus a local fallback proxy)
/// before a direct connection. Enforces `timeout_secs` per attempt and caps
/// the response size at `max_bytes`.
pub(crate) async fn get_bytes(url: &str, timeout_secs: u64, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
    let mut proxies: Vec<Option<String>> = Vec::new();
    for key in ["HERDR_UPDATE_PROXY", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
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
            .user_agent("PansAgentOS-HerdrCore/0.1");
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