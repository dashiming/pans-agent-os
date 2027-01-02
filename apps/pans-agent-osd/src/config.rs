use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: String,
    pub database_url: String,
    pub api_token: String,
    pub mcp_token: String,
    pub hermes_api_url: String,
    pub hermes_api_key: String,
    pub workspace_dir: String,
    pub artifacts_dir: String,
    pub frontend_dir: String,
    pub code_dir: String,
    pub auto_approve_prefix: String,
    pub pi_bin: String,
    pub pi_agent_dir: String,
    pub pi_session_dir: String,
    pub pi_provider: String,
    pub pi_model: String,
    pub max_active_tasks: i64,
    pub task_timeout_secs: u64,
    pub max_tool_calls_per_task: i64,
    pub max_chain_depth: i32,
    pub herdr_bin: String,
    pub plugin_dir: String,
    pub magpie_release_repo: String,
    pub model_scan_subnets: String,
    pub model_scan_hosts: String,
    pub model_scan_ports: String,
    pub magpie_url: String,
    pub magpie_bin: String,
    /// Obscura headless-browser engine binary (plugin `obscura`).
    pub obscura_bin: String,
    /// CDP endpoint of a running `obscura serve`, for Puppeteer/Playwright clients.
    pub obscura_cdp_url: String,
    /// Let the engine reach loopback/RFC1918 targets (local dev servers).
    pub obscura_allow_private_network: bool,
    pub node_name: String,
    pub host_monitors: Vec<(String, String)>,
    /// Serve the semantic memory-search leg from the half-precision mirror
    /// column (2x smaller index, ~lossless). Off by default; flip on when
    /// memory volume grows past ~50k rows.
    pub memory_quantized: bool,
    /// Daily self-evolution loop (docs/SELF_EVOLUTION.md). Off by default;
    /// flip on with EVOLUTION_ENABLED=1.
    pub evolution_enabled: bool,
    pub evolution_start_hour: u32,
    pub evolution_window_hours: u32,
    pub evolution_report_hour: u32,
    pub evolution_max_files: i64,
    pub evolution_max_loc: i64,
    /// Herdr target name the evolution session profile drives (must exist on
    /// the worker host; validated before the daily task is queued).
    pub evolution_herdr_target: String,
    /// Real checkout the kernel ships evolution branches from (EVOLUTION_REPO_DIR).
    pub evolution_repo_dir: String,
}

impl Config {
    pub fn from_env() -> Self {
        let database_url = env::var("DATABASE_URL")
            .unwrap_or_else(|_| "postgres://localhost:5432/pans_agent_os".to_string());
        let user = env::var("USER").unwrap_or_else(|_| "postgres".to_string());
        // If DATABASE_URL has no user part (postgres://localhost...), default to the OS user (peer/trust).
        let database_url = if database_url.starts_with("postgres://localhost") {
            database_url.replacen("postgres://", &format!("postgres://{}@", user), 1)
        } else {
            database_url
        };
        let code_dir = env::var("CODE_DIR").unwrap_or_else(|_| ".".to_string());
        let herdr_bin = env::var("HERDR_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}/bin/herdr-core", code_dir.trim_end_matches('/')));
        let plugin_dir = env::var("PLUGIN_DIR").unwrap_or_else(|_| format!("{}/plugins", code_dir.trim_end_matches('/')));
        Self {
            bind: env::var("PANS_AGENT_OS_BIND").unwrap_or_else(|_| "127.0.0.1:8790".to_string()),
            database_url,
            api_token: env::var("PANS_API_TOKEN").unwrap_or_else(|_| "pans-dev-api-token".to_string()),
            mcp_token: env::var("PANS_MCP_TOKEN").unwrap_or_else(|_| "pans-dev-mcp-token".to_string()),
            hermes_api_url: env::var("HERMES_API_URL").unwrap_or_default(),
            hermes_api_key: env::var("HERMES_API_KEY").unwrap_or_default(),
            workspace_dir: env::var("WORKSPACE_DIR").unwrap_or_else(|_| "./data/workspace".to_string()),
            artifacts_dir: env::var("ARTIFACTS_DIR").unwrap_or_else(|_| "./data/artifacts".to_string()),
            frontend_dir: env::var("FRONTEND_DIR").unwrap_or_else(|_| "./frontend/dist".to_string()),
            code_dir,
            auto_approve_prefix: env::var("AUTO_APPROVE_MCP_PREFIX")
                .unwrap_or_else(|_| "mcp_pans".to_string()),
            pi_bin: env::var("PI_BIN").unwrap_or_else(|_| "pi".to_string()),
            pi_agent_dir: env::var("PI_AGENT_DIR").unwrap_or_else(|_| "./pi-agent".to_string()),
            pi_session_dir: env::var("PI_SESSION_DIR").unwrap_or_else(|_| "./pi-sessions".to_string()),
            pi_provider: env::var("PI_PROVIDER").unwrap_or_else(|_| "deepseek".to_string()),
            pi_model: env::var("PI_MODEL").unwrap_or_else(|_| "deepseek-flash".to_string()),
            max_active_tasks: env::var("MAX_ACTIVE_TASKS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1),
            task_timeout_secs: env::var("TASK_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3600),
            max_tool_calls_per_task: env::var("MAX_TOOL_CALLS_PER_TASK")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(50),
            max_chain_depth: env::var("MAX_CHAIN_DEPTH")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3),
            herdr_bin,
            plugin_dir,
            magpie_release_repo: env::var("MAGPIE_RELEASE_REPO").unwrap_or_else(|_| "yetone/magpie".to_string()),
            model_scan_subnets: env::var("MODEL_SCAN_SUBNETS").unwrap_or_default(),
            model_scan_hosts: env::var("MODEL_SCAN_HOSTS").unwrap_or_default(),
            model_scan_ports: env::var("MODEL_SCAN_PORTS").unwrap_or_else(|_| {
                "3425,8000,8001,8080,8081,8082,8083,11434,1234,5000,9000,64187,30000".to_string()
            }),
            magpie_url: env::var("MAGPIE_URL").unwrap_or_else(|_| "http://127.0.0.1:3425".to_string()),
            magpie_bin: env::var("MAGPIE_BIN").unwrap_or_else(|_| "magpie".to_string()),
            obscura_bin: env::var("OBSCURA_BIN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "obscura".to_string()),
            obscura_cdp_url: env::var("OBSCURA_CDP_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "http://127.0.0.1:9222".to_string()),
            obscura_allow_private_network: matches!(
                env::var("OBSCURA_ALLOW_PRIVATE_NETWORK").ok().as_deref(),
                Some("1") | Some("on") | Some("true") | Some("yes")
            ),
            host_monitors: parse_host_monitors(&env::var("HOST_MONITORS").unwrap_or_default()),
            memory_quantized: matches!(
                env::var("MEMORY_QUANTIZED").ok().as_deref(),
                Some("1") | Some("on") | Some("true") | Some("yes")
            ),
            node_name: env::var("PANS_NODE_NAME")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(default_hostname),
            evolution_enabled: matches!(
                env::var("EVOLUTION_ENABLED").ok().as_deref(),
                Some("1") | Some("on") | Some("true") | Some("yes")
            ),
            evolution_start_hour: env::var("EVOLUTION_START_HOUR")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            evolution_window_hours: env::var("EVOLUTION_WINDOW_HOURS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8),
            evolution_report_hour: env::var("EVOLUTION_REPORT_HOUR")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8),
            evolution_max_files: env::var("EVOLUTION_MAX_FILES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8),
            evolution_max_loc: env::var("EVOLUTION_MAX_LOC")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(400),
            evolution_herdr_target: env::var("EVOLUTION_HERDR_TARGET")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "evolution".to_string()),
            evolution_repo_dir: env::var("EVOLUTION_REPO_DIR")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{}/pans-agent-os", env::var("HOME").unwrap_or_default())),
        }
    }
}

fn default_hostname() -> String {
    if let Ok(out) = std::process::Command::new("hostname").output() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    env::var("HOSTNAME").unwrap_or_else(|_| "unknown-host".to_string())
}


/// Parse HOST_MONITORS: "DGX Spark=dashi@100.82.102.7,Mac mini=Hiscene@192.168.18.19".
fn parse_host_monitors(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((name, target)) = part.split_once('=') {
            let name = name.trim();
            let target = target.trim();
            if !name.is_empty() && !target.is_empty() {
                out.push((name.to_string(), target.to_string()));
            }
        }
    }
    out
}
