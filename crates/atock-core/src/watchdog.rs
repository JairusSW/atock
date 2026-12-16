use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const MAX_WATCHDOG_NOTES: usize = 40;
pub const MAX_WATCHDOG_NOTES_BYTES: usize = 12 * 1024;
pub const MAX_WATCHDOG_MEMORY: usize = 25;
pub const MAX_WATCHDOG_MEMORY_BYTES: usize = 12 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogLease {
    pub holder: String,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// "llm" or "fallback"
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "llm".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogNote {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub host: String,
    #[serde(default)]
    pub task_id: Option<u64>,
    #[serde(default)]
    pub task_host: Option<String>,
    /// "watch" | "kill" | "ping" | "fallback-watch" | "fallback-kill" | "info"
    #[serde(default = "default_note_kind")]
    pub kind: String,
    /// Optional short fingerprint (e.g. log tail hash/length) for 2-check stall confirmation.
    #[serde(default)]
    pub fingerprint: Option<String>,
    pub text: String,
}

fn default_note_kind() -> String {
    "info".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogMemory {
    pub key: String,
    pub updated_at: DateTime<Utc>,
    pub author_host: String,
    pub text: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchdogState {
    pub lease: Option<WatchdogLease>,
    /// Newest-first rolling operational notes (hard-capped).
    pub notes: Vec<WatchdogNote>,
    /// Durable learned patterns/quirks keyed by `key` (hard-capped).
    pub memory: Vec<WatchdogMemory>,
}

impl WatchdogState {
    pub fn push_note(&mut self, note: WatchdogNote) {
        self.notes.retain(|n| n.id != note.id);
        self.notes.push(note);
        self.enforce_caps();
    }

    pub fn upsert_memory(&mut self, entry: WatchdogMemory) {
        if let Some(existing) = self.memory.iter_mut().find(|m| m.key == entry.key) {
            if entry.updated_at >= existing.updated_at {
                *existing = entry;
            }
        } else {
            self.memory.push(entry);
        }
        self.enforce_caps();
    }

    pub fn active_memory(&self) -> Vec<&WatchdogMemory> {
        self.memory.iter().filter(|m| !m.deleted).collect()
    }

    /// Merge another peer's watchdog state into ours (idempotent, commutative).
    pub fn merge(&mut self, other: &WatchdogState) {
        // Lease: newest updated_at wins.
        match (&self.lease, &other.lease) {
            (None, Some(o)) => self.lease = Some(o.clone()),
            (Some(s), Some(o)) if o.updated_at > s.updated_at => self.lease = Some(o.clone()),
            _ => {}
        }

        // Notes: union by id, keep newest-first within cap.
        let mut by_id: HashMap<String, WatchdogNote> = HashMap::new();
        for n in self.notes.drain(..).chain(other.notes.iter().cloned()) {
            by_id
                .entry(n.id.clone())
                .and_modify(|cur| {
                    if n.created_at > cur.created_at {
                        *cur = n.clone();
                    }
                })
                .or_insert(n);
        }
        self.notes = by_id.into_values().collect();

        // Memory: latest updated_at per key wins (preserving tombstones so deletes propagate).
        let mut mem_by_key: BTreeMap<String, WatchdogMemory> = BTreeMap::new();
        for m in self.memory.drain(..).chain(other.memory.iter().cloned()) {
            mem_by_key
                .entry(m.key.clone())
                .and_modify(|cur| {
                    if m.updated_at > cur.updated_at {
                        *cur = m.clone();
                    }
                })
                .or_insert(m);
        }
        self.memory = mem_by_key.into_values().collect();

        self.enforce_caps();
    }

    pub fn enforce_caps(&mut self) {
        // Sort notes newest-first, prune by count and total byte budget.
        self.notes.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        if self.notes.len() > MAX_WATCHDOG_NOTES {
            self.notes.truncate(MAX_WATCHDOG_NOTES);
        }
        let mut bytes = 0usize;
        let mut keep = 0usize;
        for n in &self.notes {
            let cost = n.text.len() + n.kind.len() + n.host.len() + 48;
            if keep > 0 && bytes + cost > MAX_WATCHDOG_NOTES_BYTES {
                break;
            }
            bytes += cost;
            keep += 1;
        }
        self.notes.truncate(keep);

        // Sort memory newest-first; cap active entries by count + bytes, keep recent tombstones bounded.
        self.memory.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        let mut active_count = 0usize;
        let mut active_bytes = 0usize;
        let mut tombstone_count = 0usize;
        let mut kept = Vec::with_capacity(self.memory.len());
        for m in self.memory.drain(..) {
            if m.deleted {
                if tombstone_count < 20 {
                    tombstone_count += 1;
                    kept.push(m);
                }
            } else {
                let cost = m.key.len() + m.text.len() + 32;
                if active_count < MAX_WATCHDOG_MEMORY
                    && (active_count == 0 || active_bytes + cost <= MAX_WATCHDOG_MEMORY_BYTES)
                {
                    active_count += 1;
                    active_bytes += cost;
                    kept.push(m);
                }
            }
        }
        self.memory = kept;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DurationStats {
    pub count: usize,
    pub mean_secs: f64,
    pub stddev_secs: f64,
    pub max_seen_secs: u64,
    /// max(mean + 2*stddev, max_seen * 1.25, 300)
    pub threshold_2sigma_secs: u64,
    /// max(mean + 3*stddev, max_seen * 1.5, 900)
    pub threshold_3sigma_secs: u64,
}

impl DurationStats {
    pub fn from_samples(samples: &[u64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let n = samples.len() as f64;
        let sum: f64 = samples.iter().map(|&v| v as f64).sum();
        let mean = sum / n;
        let variance = if samples.len() > 1 {
            samples
                .iter()
                .map(|&v| {
                    let d = v as f64 - mean;
                    d * d
                })
                .sum::<f64>()
                / (n - 1.0)
        } else {
            0.0
        };
        let stddev = variance.sqrt();
        let max_seen = samples.iter().copied().max().unwrap_or(0);

        let two_sigma = (mean + 2.0 * stddev).ceil().max(0.0) as u64;
        let three_sigma = (mean + 3.0 * stddev).ceil().max(0.0) as u64;

        let threshold_2sigma_secs = two_sigma
            .max(((max_seen as f64) * 1.25).ceil() as u64)
            .max(300);
        let threshold_3sigma_secs = three_sigma
            .max(((max_seen as f64) * 1.5).ceil() as u64)
            .max(900);

        Some(Self {
            count: samples.len(),
            mean_secs: (mean * 10.0).round() / 10.0,
            stddev_secs: (stddev * 10.0).round() / 10.0,
            max_seen_secs: max_seen,
            threshold_2sigma_secs,
            threshold_3sigma_secs,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcNode {
    pub pid: u32,
    pub state: String,
    pub cpu_pct: f32,
    pub rss_mb: f32,
    pub comm: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessTreeStats {
    pub process_count: usize,
    pub total_cpu_pct: f32,
    pub total_rss_mb: f32,
    pub top_procs: Vec<ProcNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogSuspect {
    pub host: String,
    pub task_id: u64,
    pub category: String,
    pub description: String,
    pub command: Vec<String>,
    pub cwd: String,
    pub agent: Option<String>,
    #[serde(default)]
    pub agent_session_id: Option<String>,
    pub elapsed_secs: u64,
    pub est_duration_secs: u64,
    pub max_duration_secs: Option<u64>,
    pub kill_after_secs: Option<u64>,
    pub cpu_pct: Option<f32>,
    pub rss_mb: Option<f32>,
    #[serde(default)]
    pub tree: Option<ProcessTreeStats>,
    #[serde(default)]
    pub host_cpu_pct: Option<f32>,
    #[serde(default)]
    pub host_load_1m: Option<f32>,
    #[serde(default)]
    pub host_mem_used_mb: Option<u64>,
    #[serde(default)]
    pub host_mem_total_mb: Option<u64>,
    pub stalled: bool,
    pub stall_idle_secs: u64,
    pub process_stopped: bool,
    pub stats: Option<DurationStats>,
    pub reasons: Vec<String>,
    #[serde(default)]
    pub log_size_bytes: u64,
    #[serde(default)]
    pub log_age_secs: Option<u64>,
    /// Compact fingerprint of the current log tail (`"<len>:<hash>"`) to detect zero progress across ticks.
    pub log_fingerprint: String,
    /// Last ~80 lines of captured terminal output (capped).
    pub log_tail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogCheckResponse {
    pub checked_hosts: Vec<String>,
    pub total_running: usize,
    pub suspects: Vec<WatchdogSuspect>,
    pub state: WatchdogState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogLeaseRequest {
    pub holder: String,
    pub ttl_secs: u64,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogNoteRequest {
    pub host: String,
    #[serde(default)]
    pub task_id: Option<u64>,
    #[serde(default)]
    pub task_host: Option<String>,
    #[serde(default = "default_note_kind")]
    pub kind: String,
    #[serde(default)]
    pub fingerprint: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogMemoryRequest {
    pub key: String,
    pub author_host: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub delete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PingTaskRequest {
    pub message: String,
    #[serde(default)]
    pub from: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_stats_computes_2sigma_and_3sigma() {
        let stats = DurationStats::from_samples(&[600, 620, 580, 610, 590]).unwrap();
        assert_eq!(stats.count, 5);
        assert!((stats.mean_secs - 600.0).abs() < 0.2);
        assert!(stats.stddev_secs > 15.0 && stats.stddev_secs < 17.0);
        assert_eq!(stats.max_seen_secs, 620);
        // max(632, 775, 300) = 775
        assert_eq!(stats.threshold_2sigma_secs, 775);
        // max(648, 930, 900) = 930
        assert_eq!(stats.threshold_3sigma_secs, 930);
    }

    #[test]
    fn watchdog_state_merge_and_caps() {
        let mut a = WatchdogState::default();
        let mut b = WatchdogState::default();
        let now = Utc::now();

        for i in 0..60 {
            a.push_note(WatchdogNote {
                id: format!("a-{i}"),
                created_at: now + chrono::Duration::seconds(i),
                host: "mac".into(),
                task_id: Some(i as u64),
                task_host: Some("mac".into()),
                kind: "watch".into(),
                fingerprint: None,
                text: format!("note {i}"),
            });
        }
        assert_eq!(a.notes.len(), MAX_WATCHDOG_NOTES);

        b.upsert_memory(WatchdogMemory {
            key: "wasmi-link".into(),
            updated_at: now + chrono::Duration::seconds(10),
            author_host: "remote".into(),
            text: "wasmi release link is quiet for ~3m".into(),
            deleted: false,
        });
        a.merge(&b);
        assert_eq!(a.active_memory().len(), 1);
        assert_eq!(a.active_memory()[0].key, "wasmi-link");

        // Tombstone propagation
        b.upsert_memory(WatchdogMemory {
            key: "wasmi-link".into(),
            updated_at: now + chrono::Duration::seconds(20),
            author_host: "remote".into(),
            text: String::new(),
            deleted: true,
        });
        a.merge(&b);
        assert_eq!(a.active_memory().len(), 0);
    }
}
