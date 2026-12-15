use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Task priority: numeric 0..=100 with named aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Priority(pub u8);

impl Priority {
    pub const BG: Priority = Priority(10);
    pub const LOW: Priority = Priority(30);
    pub const NORMAL: Priority = Priority(50);
    pub const HIGH: Priority = Priority(70);
    pub const URGENT: Priority = Priority(90);

    pub fn parse(s: &str) -> anyhow::Result<Self> {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "bg" | "background" => Ok(Self::BG),
            "low" | "l" => Ok(Self::LOW),
            "normal" | "norm" | "n" | "med" | "medium" => Ok(Self::NORMAL),
            "high" | "h" => Ok(Self::HIGH),
            "urgent" | "u" | "crit" | "critical" => Ok(Self::URGENT),
            _ => {
                let n: u8 = lower
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid priority '{s}' (use bg|low|normal|high|urgent or 0-100)"))?;
                if n > 100 {
                    anyhow::bail!("priority must be 0..=100, got {n}");
                }
                Ok(Priority(n))
            }
        }
    }

    pub fn label(self) -> String {
        match self.0 {
            10 => "bg".to_string(),
            30 => "low".to_string(),
            50 => "normal".to_string(),
            70 => "high".to_string(),
            90 => "urgent".to_string(),
            n => n.to_string(),
        }
    }
}

impl Default for Priority {
    fn default() -> Self {
        Self::NORMAL
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// Local CLI process holds a Unix socket and executes the command directly (full native stdio/TTY).
    ClientExec,
    /// Daemon spawns the command itself and writes stdout/stderr to a log file (`-bg`).
    DaemonBg,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSpec {
    pub command: Vec<String>,
    pub cwd: String,
    pub git_root: Option<String>,
    pub category: String,
    pub priority: Priority,
    pub description: Option<String>,
    pub eta_hint_secs: Option<u64>,
    pub cooldown_secs: Option<u64>,
    pub resources: Vec<String>,
    pub after: Vec<u64>,
    #[serde(default)]
    pub before: Vec<u64>,
    #[serde(default)]
    pub exclusive_override: Option<bool>,
    pub mode: ExecutionMode,
    pub client_pid: Option<u32>,
    pub stall_timeout_secs: Option<u64>,
    #[serde(default)]
    pub agent: Option<String>,
    pub env: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StallInfo {
    pub stalled: bool,
    pub stalled_since: Option<DateTime<Utc>>,
    pub idle_secs: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub token: String,
    pub host: String,
    pub command: Vec<String>,
    pub signature: String,
    pub cwd: String,
    pub git_root: Option<String>,
    pub category: String,
    pub priority: Priority,
    #[serde(default)]
    pub manual_order: Option<u64>,
    pub description: Option<String>,
    pub resources: Vec<String>,
    pub after: Vec<u64>,
    #[serde(default)]
    pub exclusive_override: Option<bool>,
    pub mode: ExecutionMode,
    pub state: TaskState,
    pub est_duration_secs: u64,
    pub eta_source: EtaSource,
    pub cooldown_secs: u64,
    pub stall_timeout_secs: u64,
    #[serde(default)]
    pub agent: Option<String>,
    pub enqueued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub status_note: Option<String>,
    pub client_pid: Option<u32>,
    pub child_pid: Option<u32>,
    pub child_pgid: Option<u32>,
    pub child_start_time: Option<u64>,
    pub boot_id: String,
    pub log_path: Option<String>,
    /// Live runtime telemetry (best-effort; skipped during quiet_telemetry benchmarks).
    pub cpu_pct: Option<f32>,
    pub rss_mb: Option<f32>,
    pub stall: Option<StallInfo>,
}

impl Task {
    pub fn display_name(&self) -> String {
        if let Some(ref desc) = self.description {
            if !desc.trim().is_empty() {
                return desc.clone();
            }
        }
        self.command.join(" ")
    }

    pub fn project_key(&self) -> &str {
        self.git_root.as_deref().unwrap_or(&self.cwd)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EtaSource {
    Explicit,
    History,
    Default,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedEstimate {
    pub task_id: u64,
    pub position: usize,
    pub effective_priority: i32,
    pub wait_secs: u64,
    pub est_start_at: DateTime<Utc>,
    pub est_finish_at: DateTime<Utc>,
    pub backfilled: bool,
    pub blocked_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningEstimate {
    pub task_id: u64,
    pub elapsed_secs: u64,
    pub remaining_secs: u64,
    pub overrun_secs: u64,
    pub est_finish_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostVitals {
    pub cpu_pct: f32,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub load_avg_1m: f32,
    pub telemetry_paused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseState {
    pub paused: bool,
    pub reason: Option<String>,
    pub since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub host: String,
    pub label: Option<String>,
    pub tags: Vec<String>,
    pub online: bool,
    pub transport: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub boot_id: String,
    pub pause: PauseState,
    pub vitals: Option<HostVitals>,
    pub running: Vec<Task>,
    pub running_estimates: BTreeMap<u64, RunningEstimate>,
    pub queued: Vec<Task>,
    pub queued_estimates: BTreeMap<u64, QueuedEstimate>,
    pub recent: Vec<Task>,
    /// Wait time (seconds) if a brand-new task of the given category is submitted right now at normal priority.
    pub next_slot_eta: BTreeMap<String, u64>,
    /// Headline wait time (seconds) for the default topbar indicator (bench wait time).
    pub headline_wait_secs: u64,
    pub cooldown_remaining_secs: u64,
    pub recovered_on_boot: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterSnapshot {
    pub local_host: String,
    pub generated_at: DateTime<Utc>,
    pub hosts: Vec<HostSnapshot>,
}
