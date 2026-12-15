use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub host: HostConfig,
    pub defaults: DefaultsConfig,
    pub categories: BTreeMap<String, CategoryRule>,
    pub peers: BTreeMap<String, PeerConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HostConfig {
    pub name: String,
    /// Optional TCP bind address for Tailscale/LAN peer communication (e.g. "0.0.0.0:9741").
    pub listen: String,
    /// Localhost HTTP address for AtockBar / local tray / local agents (e.g. "127.0.0.1:9742").
    pub local_http: String,
    /// Path to cluster bearer token file.
    pub token_file: PathBuf,
    /// Path to local Unix socket for CLI exec & IPC.
    pub socket_path: PathBuf,
    /// Path to SQLite state/history database.
    pub db_path: PathBuf,
    /// Path to directory for background task logs.
    pub log_dir: PathBuf,
    /// Total concurrent CPU slot budget on this host.
    pub cpu_slots: u32,
    /// Default stall detection threshold in seconds (0 = disabled).
    pub stall_timeout_secs: u64,
    /// Optional capability tags for this host (e.g. ["arm64", "macos"]).
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub category: String,
    pub priority: String,
    pub fallback_eta_secs: u64,
    pub cooldown_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CategoryRule {
    /// If true, runs strictly alone — drains all active work and blocks all new tasks.
    pub exclusive: bool,
    /// Optional named exclusion group (e.g. "timing"): at most 1 task in this group runs at a time,
    /// while non-conflicting categories can still run concurrently.
    pub exclusive_group: Option<String>,
    /// Slot cost against `host.cpu_slots` (0 = unlimited when not blocked by exclusive).
    pub slot_cost: u32,
    /// Optional hard cap on simultaneous tasks in this category.
    pub max_concurrent: Option<u32>,
    /// Default settle cooldown before this category starts after prior tasks finish.
    pub cooldown_secs: u64,
    /// Pause daemon telemetry sampling while running (zero jitter for benchmarks).
    pub quiet_telemetry: bool,
    /// Optional stall timeout override in seconds (0 = inherit host default).
    pub stall_timeout_secs: Option<u64>,
}

impl Default for CategoryRule {
    fn default() -> Self {
        Self {
            exclusive: false,
            exclusive_group: None,
            slot_cost: 1,
            max_concurrent: None,
            cooldown_secs: 0,
            quiet_telemetry: false,
            stall_timeout_secs: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerConfig {
    /// Direct HTTP base URL over Tailscale / LAN (e.g. "http://100.91.101.55:9741").
    pub direct: Option<String>,
    /// SSH target for tunnel fallback and `--on <peer>` stdio execution (e.g. "root@remote").
    pub ssh: Option<String>,
    /// Remote TCP port that the peer's `atockd` listens on (default 9741).
    pub remote_port: u16,
    /// Optional tags (e.g. ["x86_64", "linux", "5950x"]).
    pub tags: Vec<String>,
    /// Optional display label (e.g. "remote (5950X)").
    pub label: Option<String>,
}

impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            direct: None,
            ssh: None,
            remote_port: 9741,
            tags: Vec::new(),
            label: None,
        }
    }
}

impl Default for HostConfig {
    fn default() -> Self {
        let state_dir = default_state_dir();
        let cfg_dir = default_config_dir();
        let hostname = detect_hostname();
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4);
        // Sensible slot budget: ~4 on laptops/desktops, ~8 on 16c/32t workstations
        let cpu_slots = if cpus >= 24 { 8 } else if cpus >= 12 { 6 } else { 4 };

        Self {
            name: hostname,
            listen: "0.0.0.0:9741".to_string(),
            local_http: "127.0.0.1:9742".to_string(),
            token_file: cfg_dir.join("cluster.token"),
            socket_path: state_dir.join("atockd.sock"),
            db_path: state_dir.join("atock.db"),
            log_dir: state_dir.join("logs"),
            cpu_slots,
            stall_timeout_secs: 300,
            tags: default_host_tags(),
        }
    }
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            category: "general".to_string(),
            priority: "normal".to_string(),
            fallback_eta_secs: 180,
            cooldown_secs: 0,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: HostConfig::default(),
            defaults: DefaultsConfig::default(),
            categories: builtin_categories(),
            peers: BTreeMap::new(),
        }
    }
}

pub fn builtin_categories() -> BTreeMap<String, CategoryRule> {
    let mut map = BTreeMap::new();
    map.insert(
        "bench".to_string(),
        CategoryRule {
            exclusive: true,
            exclusive_group: Some("timing".to_string()),
            slot_cost: 999,
            max_concurrent: Some(1),
            cooldown_secs: 0,
            quiet_telemetry: true,
            stall_timeout_secs: None,
        },
    );
    map.insert(
        "timing".to_string(),
        CategoryRule {
            exclusive: false,
            exclusive_group: Some("timing".to_string()),
            slot_cost: 1,
            max_concurrent: Some(1),
            cooldown_secs: 0,
            quiet_telemetry: true,
            stall_timeout_secs: None,
        },
    );
    map.insert(
        "build".to_string(),
        CategoryRule {
            exclusive: false,
            exclusive_group: None,
            slot_cost: 2,
            max_concurrent: None,
            cooldown_secs: 0,
            quiet_telemetry: false,
            stall_timeout_secs: None,
        },
    );
    map.insert(
        "test".to_string(),
        CategoryRule {
            exclusive: false,
            exclusive_group: None,
            slot_cost: 2,
            max_concurrent: None,
            cooldown_secs: 0,
            quiet_telemetry: false,
            stall_timeout_secs: None,
        },
    );
    map.insert(
        "io".to_string(),
        CategoryRule {
            exclusive: false,
            exclusive_group: None,
            slot_cost: 1,
            max_concurrent: Some(2),
            cooldown_secs: 0,
            quiet_telemetry: false,
            stall_timeout_secs: None,
        },
    );
    map.insert(
        "general".to_string(),
        CategoryRule {
            exclusive: false,
            exclusive_group: None,
            slot_cost: 1,
            max_concurrent: None,
            cooldown_secs: 0,
            quiet_telemetry: false,
            stall_timeout_secs: None,
        },
    );
    map.insert(
        "light".to_string(),
        CategoryRule {
            exclusive: false,
            exclusive_group: None,
            slot_cost: 0,
            max_concurrent: None,
            cooldown_secs: 0,
            quiet_telemetry: false,
            stall_timeout_secs: None,
        },
    );
    map
}

/// Normalize category aliases (`misc` -> `general`).
pub fn normalize_category(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "misc" | "default" | "" => "general".to_string(),
        "benchmark" | "benchmarks" => "bench".to_string(),
        "tests" => "test".to_string(),
        "builds" => "build".to_string(),
        _ => lower,
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        if let Ok(p) = std::env::var("ATOCK_CONFIG") {
            return PathBuf::from(p);
        }
        default_config_dir().join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::config_path();
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let mut cfg = Config::default();
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("failed reading config {}", path.display()))?;
            let user: UserConfigOverlay = toml::from_str(&text)
                .with_context(|| format!("failed parsing config {}", path.display()))?;
            if let Some(h) = user.host {
                cfg.host = h;
            }
            if let Some(d) = user.defaults {
                cfg.defaults = d;
            }
            if let Some(cats) = user.categories {
                for (k, v) in cats {
                    cfg.categories.insert(normalize_category(&k), v);
                }
            }
            if let Some(peers) = user.peers {
                cfg.peers = peers;
            }
        }
        cfg.host.token_file = expand_tilde(&cfg.host.token_file);
        cfg.host.socket_path = expand_tilde(&cfg.host.socket_path);
        cfg.host.db_path = expand_tilde(&cfg.host.db_path);
        cfg.host.log_dir = expand_tilde(&cfg.host.log_dir);
        Ok(cfg)
    }

    pub fn category_rule(&self, category: &str) -> CategoryRule {
        let norm = normalize_category(category);
        self.categories
            .get(&norm)
            .cloned()
            .unwrap_or_else(|| self.categories.get("general").cloned().unwrap_or_default())
    }

    pub fn load_or_create_token(&self) -> Result<String> {
        if let Ok(t) = std::env::var("ATOCK_TOKEN_AUTH") {
            if !t.trim().is_empty() {
                return Ok(t.trim().to_string());
            }
        }
        if self.host.token_file.exists() {
            let tok = std::fs::read_to_string(&self.host.token_file)?.trim().to_string();
            if !tok.is_empty() {
                return Ok(tok);
            }
        }
        if let Some(parent) = self.host.token_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tok = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&self.host.token_file)?;
            writeln!(f, "{tok}")?;
        }
        #[cfg(not(unix))]
        {
            std::fs::write(&self.host.token_file, format!("{tok}\n"))?;
        }
        Ok(tok)
    }
}

#[derive(Debug, Deserialize)]
struct UserConfigOverlay {
    host: Option<HostConfig>,
    defaults: Option<DefaultsConfig>,
    categories: Option<BTreeMap<String, CategoryRule>>,
    peers: Option<BTreeMap<String, PeerConfig>>,
}

pub fn default_config_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("atock")
}

pub fn default_state_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local")
        .join("state")
        .join("atock")
}

pub fn expand_tilde(path: &Path) -> PathBuf {
    if let Ok(stripped) = path.strip_prefix("~") {
        if let Some(home) = dirs::home_dir() {
            return home.join(stripped);
        }
    }
    path.to_path_buf()
}

fn detect_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        if !h.is_empty() {
            return h.split('.').next().unwrap_or(&h).to_string();
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").arg("-s").output() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "local".to_string()
}

fn default_host_tags() -> Vec<String> {
    vec![
        std::env::consts::OS.to_string(),
        std::env::consts::ARCH.to_string(),
    ]
}
