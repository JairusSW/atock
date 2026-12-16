use crate::db::Db;
use crate::sys;
use anyhow::{Result, bail};
use atock_core::command_signature;
use atock_core::config::{Config, normalize_category};
use atock_core::model::{
    ClusterSnapshot, EtaSource, ExecutionMode, HostSnapshot, HostVitals, PauseState, Priority,
    StallInfo, Task, TaskSpec, TaskState,
};
use atock_core::protocol::{DaemonExecMsg, EditTaskRequest, TaskAlert};
use atock_core::watchdog::{
    WatchdogLease, WatchdogLeaseRequest, WatchdogMemory, WatchdogMemoryRequest, WatchdogNote,
    WatchdogNoteRequest, WatchdogState, WatchdogSuspect,
};
use atock_core::format_duration;
use atock_core::scheduler::{SchedulerContext, decide_dispatch, simulate};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, Notify, broadcast, mpsc};

#[derive(Debug, Clone)]
struct StallTracker {
    last_cpu_time_ms: u64,
    last_progress_at: DateTime<Utc>,
    last_heartbeat_at: DateTime<Utc>,
    last_sample_at: DateTime<Utc>,
    stalled_since: Option<DateTime<Utc>>,
}

struct Inner {
    next_id: u64,
    running: Vec<Task>,
    queued: Vec<Task>,
    recent: Vec<Task>,
    terminal_states: HashMap<u64, TaskState>,
    terminal_reasons: HashMap<u64, String>,
    last_project_by_cat: HashMap<String, String>,
    last_task_ended_at: Option<DateTime<Utc>>,
    pause: PauseState,
    vitals: HostVitals,
    recovered_on_boot: usize,
    /// Channels back to connected `ClientExec` CLI processes.
    client_channels: HashMap<u64, mpsc::UnboundedSender<DaemonExecMsg>>,
    /// Stall tracking state per running task.
    stall_trackers: HashMap<u64, StallTracker>,
    /// Live snapshots of configured peers.
    peers: BTreeMap<String, HostSnapshot>,
    /// Synced decentralized watchdog lease, capped notes, and durable memory.
    watchdog_state: WatchdogState,
}

pub struct DaemonState {
    pub config: Config,
    pub boot_id: String,
    pub token: String,
    pub db: Db,
    inner: Mutex<Inner>,
    pub local_tx: broadcast::Sender<HostSnapshot>,
    pub cluster_tx: broadcast::Sender<ClusterSnapshot>,
    pub alert_tx: broadcast::Sender<TaskAlert>,
    pub wake_notify: Notify,
}

impl DaemonState {
    pub fn init(config: Config) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&config.host.log_dir)?;
        let token = config.load_or_create_token()?;
        let db = Db::open(&config.host.db_path)?;
        let boot_id = sys::current_boot_id();

        let active = db.load_active_tasks()?;
        let mut recent = db.load_recent_terminal(30)?;
        let pause = db.get_pause();
        let last_task_ended_at = db.get_last_ended();
        let watchdog_state = db.get_watchdog_state();
        let mut terminal_states: HashMap<u64, TaskState> = db
            .load_recent_terminal_states(500)?
            .into_iter()
            .collect();
        let mut terminal_reasons: HashMap<u64, String> = recent
            .iter()
            .filter_map(|t| format_terminal_reason(t).map(|r| (t.id, r)))
            .collect();

        let mut running = Vec::new();
        let mut queued = Vec::new();
        let mut stall_trackers = HashMap::new();
        let mut recovered_on_boot = 0usize;
        let now = Utc::now();

        // Reboot & crash recovery: detect any task left locked from a prior boot or dead PID!
        for mut task in active {
            if task.boot_id != boot_id {
                task.state = TaskState::Interrupted;
                task.ended_at = Some(now);
                task.status_note = Some("recovered after unexpected shutdown/reboot".to_string());
                let _ = db.upsert_task(&task);
                terminal_states.insert(task.id, TaskState::Interrupted);
                if let Some(r) = format_terminal_reason(&task) {
                    terminal_reasons.insert(task.id, r);
                }
                recent.insert(0, task);
                recovered_on_boot += 1;
                continue;
            }

            match task.state {
                TaskState::Running => {
                    let alive = task
                        .child_pid
                        .map(|p| sys::pid_is_alive(p, task.child_start_time))
                        .unwrap_or(false)
                        || task.child_pgid.map(sys::pgid_is_alive).unwrap_or(false);
                    if alive {
                        stall_trackers.insert(
                            task.id,
                            StallTracker {
                                last_cpu_time_ms: 0,
                                last_progress_at: now,
                                last_heartbeat_at: now,
                                last_sample_at: now,
                                stalled_since: None,
                            },
                        );
                        running.push(task);
                    } else {
                        task.state = TaskState::Interrupted;
                        task.ended_at = Some(now);
                        task.status_note =
                            Some("recovered after unexpected process exit".to_string());
                        let _ = db.upsert_task(&task);
                        terminal_states.insert(task.id, TaskState::Interrupted);
                        recent.insert(0, task);
                        recovered_on_boot += 1;
                    }
                }
                TaskState::Queued => {
                    // ClientExec tasks cannot survive a daemon restart because their Unix socket died
                    if task.mode == ExecutionMode::ClientExec {
                        task.state = TaskState::Cancelled;
                        task.ended_at = Some(now);
                        task.status_note = Some("client disconnected before start".to_string());
                        let _ = db.upsert_task(&task);
                        terminal_states.insert(task.id, TaskState::Cancelled);
                        recent.insert(0, task);
                        recovered_on_boot += 1;
                    } else {
                        queued.push(task);
                    }
                }
                _ => {}
            }
        }
        recent.truncate(30);

        let next_id = db.next_task_id()?;
        let mut peers = BTreeMap::new();
        for (name, pcfg) in &config.peers {
            peers.insert(
                name.clone(),
                offline_peer_snapshot(name, pcfg.label.clone(), pcfg.tags.clone()),
            );
        }

        let (local_tx, _) = broadcast::channel(64);
        let (cluster_tx, _) = broadcast::channel(64);
        let (alert_tx, _) = broadcast::channel(128);
        let vitals = sys::sample_host_vitals(false);

        let state = Arc::new(Self {
            config,
            boot_id,
            token,
            db,
            inner: Mutex::new(Inner {
                next_id,
                running,
                queued,
                recent,
                terminal_states,
                terminal_reasons,
                last_project_by_cat: HashMap::new(),
                last_task_ended_at,
                pause,
                vitals,
                recovered_on_boot,
                client_channels: HashMap::new(),
                stall_trackers,
                peers,
                watchdog_state,
            }),
            local_tx,
            cluster_tx,
            alert_tx,
            wake_notify: Notify::new(),
        });

        Ok(state)
    }

    pub async fn enqueue_client_exec(
        self: &Arc<Self>,
        spec: TaskSpec,
        tx: mpsc::UnboundedSender<DaemonExecMsg>,
    ) -> Result<(u64, String)> {
        let (task_id, token, pos, wait_secs, blocked_by, cooldown_secs) = {
            let mut inner = self.inner.lock().await;
            let mut task = self.build_task(&mut inner, spec);
            let log_path = self.config.host.log_dir.join(format!("task-{}.log", task.id));
            task.log_path = Some(log_path.to_string_lossy().to_string());
            let task_id = task.id;
            let token = task.token.clone();
            let cooldown_secs = task.cooldown_secs;
            self.db.upsert_task(&task)?;
            inner.queued.push(task);
            inner.client_channels.insert(task_id, tx.clone());
            let snap = self.make_local_snapshot_locked(&inner);
            let qest = snap.queued_estimates.get(&task_id);
            let pos = qest.map(|e| e.position).unwrap_or(inner.queued.len());
            let wait_secs = qest.map(|e| e.wait_secs).unwrap_or(0);
            let blocked_by = qest.and_then(|e| e.blocked_by.clone());
            (task_id, token, pos, wait_secs, blocked_by, cooldown_secs)
        };

        let _ = tx.send(DaemonExecMsg::Queued {
            task_id,
            token: token.clone(),
            position: pos,
            wait_secs,
            blocked_by,
            cooldown_secs,
        });

        self.schedule_and_broadcast().await;
        Ok((task_id, token))
    }

    pub async fn enqueue_bg(self: &Arc<Self>, mut spec: TaskSpec) -> Result<(Task, usize, u64)> {
        spec.mode = ExecutionMode::DaemonBg;
        let (task, pos, wait_secs) = {
            let mut inner = self.inner.lock().await;
            let mut task = self.build_task(&mut inner, spec);
            let log_path = self.config.host.log_dir.join(format!("task-{}.log", task.id));
            task.log_path = Some(log_path.to_string_lossy().to_string());
            self.db.upsert_task(&task)?;
            let task_id = task.id;
            let task_clone = task.clone();
            inner.queued.push(task);
            let snap = self.make_local_snapshot_locked(&inner);
            let qest = snap.queued_estimates.get(&task_id);
            let pos = qest.map(|e| e.position).unwrap_or(inner.queued.len());
            let wait_secs = qest.map(|e| e.wait_secs).unwrap_or(0);
            (task_clone, pos, wait_secs)
        };
        self.schedule_and_broadcast().await;
        Ok((task, pos, wait_secs))
    }

    fn build_task(&self, inner: &mut Inner, spec: TaskSpec) -> Task {
        let id = inner.next_id;
        inner.next_id += 1;

        // Apply `--before <target_id>` by adding this new task's id to each target's `after` list
        for target_id in &spec.before {
            if let Some(target) = inner.queued.iter_mut().find(|t| t.id == *target_id) {
                if !target.after.contains(&id) {
                    target.after.push(id);
                    let _ = self.db.upsert_task(target);
                }
            }
        }

        let category = normalize_category(&spec.category);
        let rule = self.config.category_rule(&category);
        let signature = command_signature(&spec.command);
        let project_key = spec.git_root.as_deref().unwrap_or(&spec.cwd);

        let (est_duration_secs, eta_source) = if let Some(hint) = spec.eta_hint_secs {
            (hint.max(1), EtaSource::Explicit)
        } else if let Some(hist) = self.db.learn_eta_secs(&category, &signature, project_key) {
            (hist, EtaSource::History)
        } else {
            (self.config.defaults.fallback_eta_secs.max(1), EtaSource::Default)
        };

        let cooldown_secs = spec
            .cooldown_secs
            .unwrap_or_else(|| rule.cooldown_secs.max(self.config.defaults.cooldown_secs));
        let stall_timeout_secs = spec
            .stall_timeout_secs
            .or(rule.stall_timeout_secs)
            .unwrap_or(self.config.host.stall_timeout_secs);

        Task {
            id,
            token: uuid::Uuid::new_v4().simple().to_string(),
            host: self.config.host.name.clone(),
            command: spec.command,
            signature,
            cwd: spec.cwd,
            git_root: spec.git_root,
            category,
            priority: spec.priority,
            manual_order: None,
            description: spec.description,
            resources: spec.resources,
            after: spec.after,
            exclusive_override: spec.exclusive_override,
            mode: spec.mode,
            state: TaskState::Queued,
            est_duration_secs,
            eta_source,
            cooldown_secs,
            stall_timeout_secs,
            max_duration_secs: spec.max_duration_secs,
            kill_after_secs: spec.kill_after_secs,
            over_max_warned_at: None,
            over_max_killed: false,
            agent: spec.agent,
            agent_session_id: spec.agent_session_id,
            enqueued_at: Utc::now(),
            started_at: None,
            ended_at: None,
            exit_code: None,
            status_note: None,
            client_pid: spec.client_pid,
            child_pid: None,
            child_pgid: None,
            child_start_time: None,
            boot_id: self.boot_id.clone(),
            log_path: None,
            cpu_pct: None,
            rss_mb: None,
            stall: None,
        }
    }

    pub async fn mark_client_started(
        self: &Arc<Self>,
        task_id: u64,
        child_pid: u32,
        child_pgid: u32,
        child_start_time: Option<u64>,
    ) {
        {
            let mut inner = self.inner.lock().await;
            if let Some(t) = inner.running.iter_mut().find(|t| t.id == task_id) {
                t.child_pid = Some(child_pid);
                t.child_pgid = if child_pgid > 0 { Some(child_pgid) } else { None };
                t.child_start_time =
                    child_start_time.or_else(|| sys::process_start_time(child_pid));
                let _ = self.db.upsert_task(t);
            }
            if let Some(st) = inner.stall_trackers.get_mut(&task_id) {
                st.last_heartbeat_at = Utc::now();
                st.last_progress_at = Utc::now();
            }
        }
        self.broadcast_snapshots().await;
    }

    pub async fn record_heartbeat(&self, task_id: u64) {
        let mut inner = self.inner.lock().await;
        if let Some(st) = inner.stall_trackers.get_mut(&task_id) {
            st.last_heartbeat_at = Utc::now();
        }
    }

    pub async fn mark_finished(self: &Arc<Self>, task_id: u64, exit_code: i32, note: Option<String>) {
        self.record_finished(task_id, exit_code, note).await;
        self.schedule_and_broadcast().await;
    }

    async fn record_finished(&self, task_id: u64, exit_code: i32, note: Option<String>) {
        let mut inner = self.inner.lock().await;
        if let Some(idx) = inner.running.iter().position(|t| t.id == task_id) {
            let mut t = inner.running.remove(idx);
            let now = Utc::now();
            t.ended_at = Some(now);
            t.exit_code = Some(exit_code);
            t.state = if exit_code == 0 {
                TaskState::Completed
            } else {
                TaskState::Failed
            };
            if note.is_some() {
                t.status_note = note;
            }
            let _ = self.db.upsert_task(&t);
            inner.terminal_states.insert(t.id, t.state);
            if let Some(r) = format_terminal_reason(&t) {
                inner.terminal_reasons.insert(t.id, r);
            }
            inner.last_task_ended_at = Some(now);
            let _ = self.db.set_last_ended(now);
            inner.recent.insert(0, t);
            inner.recent.truncate(30);
        }
        inner.client_channels.remove(&task_id);
        inner.stall_trackers.remove(&task_id);
    }

    pub async fn handle_client_disconnect(self: &Arc<Self>, task_id: u64) {
        let mut need_schedule = false;
        {
            let mut inner = self.inner.lock().await;
            inner.client_channels.remove(&task_id);
            // If still queued, cancel immediately
            if let Some(idx) = inner.queued.iter().position(|t| t.id == task_id) {
                let mut t = inner.queued.remove(idx);
                t.state = TaskState::Cancelled;
                t.ended_at = Some(Utc::now());
                t.status_note = Some("client disconnected while queued".to_string());
                let _ = self.db.upsert_task(&t);
                inner.terminal_states.insert(t.id, TaskState::Cancelled);
                if let Some(r) = format_terminal_reason(&t) {
                    inner.terminal_reasons.insert(t.id, r);
                }
                inner.recent.insert(0, t);
                inner.recent.truncate(30);
                need_schedule = true;
            } else if let Some(idx) = inner.running.iter().position(|t| t.id == task_id) {
                // If running, check if child process group is actually dead before releasing!
                let alive = inner.running[idx]
                    .child_pgid
                    .map(sys::pgid_is_alive)
                    .unwrap_or(false)
                    || inner.running[idx]
                        .child_pid
                        .map(|p| sys::pid_is_alive(p, inner.running[idx].child_start_time))
                        .unwrap_or(false);
                if !alive {
                    let mut t = inner.running.remove(idx);
                    let now = Utc::now();
                    t.state = TaskState::Interrupted;
                    t.ended_at = Some(now);
                    t.status_note = Some("client exited unexpectedly".to_string());
                    let _ = self.db.upsert_task(&t);
                    inner.terminal_states.insert(t.id, TaskState::Interrupted);
                    if let Some(r) = format_terminal_reason(&t) {
                        inner.terminal_reasons.insert(t.id, r);
                    }
                    inner.last_task_ended_at = Some(now);
                    let _ = self.db.set_last_ended(now);
                    inner.recent.insert(0, t);
                    inner.recent.truncate(30);
                    inner.stall_trackers.remove(&task_id);
                    need_schedule = true;
                } else {
                    inner.running[idx].status_note =
                        Some("wrapper exited; waiting for orphaned child group".to_string());
                    let _ = self.db.upsert_task(&inner.running[idx]);
                }
            }
        }
        if need_schedule {
            self.schedule_and_broadcast().await;
        } else {
            self.broadcast_snapshots().await;
        }
    }

    /// Edit a queued or running task in-place without killing/restarting it.
    pub async fn edit_task(self: &Arc<Self>, task_id: u64, req: EditTaskRequest) -> Result<Task> {
        let updated = {
            let mut inner = self.inner.lock().await;
            let Inner {
                queued, running, ..
            } = &mut *inner;
            let task_opt = queued
                .iter_mut()
                .find(|t| t.id == task_id)
                .or_else(|| running.iter_mut().find(|t| t.id == task_id));

            let Some(t) = task_opt else {
                bail!("task #{task_id} is not active (running or queued)");
            };
            let is_running = t.state == TaskState::Running;

            if let Some(desc) = req.description {
                t.description = if desc.trim().is_empty() {
                    None
                } else {
                    Some(desc)
                };
            }
            if let Some(cat) = req.category {
                t.category = normalize_category(&cat);
            }
            if let Some(prio) = req.priority {
                t.priority = prio;
                t.manual_order = None;
            }
            if let Some(eta) = req.eta_secs {
                t.est_duration_secs = eta.max(1);
                t.eta_source = EtaSource::Explicit;
            }
            if let Some(cd) = req.cooldown_secs {
                t.cooldown_secs = cd;
            }
            if let Some(stall) = req.stall_timeout_secs {
                t.stall_timeout_secs = stall;
                if stall == 0 {
                    t.stall = None;
                }
            }
            if let Some(max_d) = req.max_duration_secs {
                t.max_duration_secs = if max_d == 0 { None } else { Some(max_d) };
                t.over_max_warned_at = None;
                t.over_max_killed = false;
            }
            if let Some(ka) = req.kill_after_secs {
                t.kill_after_secs = Some(ka);
            }
            if let Some(ex) = req.exclusive {
                t.exclusive_override = Some(ex);
            }
            if let Some(after) = req.after {
                if is_running {
                    bail!("cannot change --after dependencies on an already-running task");
                }
                if after.contains(&task_id) {
                    bail!("task #{task_id} cannot depend on itself");
                }
                t.after = after;
            }
            if let Some(resources) = req.resources {
                t.resources = resources;
            }

            self.db.upsert_task(t)?;
            t.clone()
        };
        self.schedule_and_broadcast().await;
        Ok(updated)
    }

    pub async fn set_priority(self: &Arc<Self>, task_id: u64, priority: Priority) -> Result<Task> {
        let updated = {
            let mut inner = self.inner.lock().await;
            let Some(t) = inner.queued.iter_mut().find(|t| t.id == task_id) else {
                bail!("task #{task_id} is not in the queue");
            };
            t.priority = priority;
            t.manual_order = None;
            self.db.upsert_task(t)?;
            t.clone()
        };
        self.schedule_and_broadcast().await;
        Ok(updated)
    }

    /// Re-order queued tasks into the desired order by adjusting their priorities.
    /// Never kills or interrupts running tasks.
    pub async fn reorder_queue(self: &Arc<Self>, desired_ids: &[u64]) -> Result<Vec<Task>> {
        let updated = {
            let mut inner = self.inner.lock().await;
            if inner.queued.is_empty() {
                return Ok(Vec::new());
            }

            // Build ordered list: tasks in `desired_ids` first, followed by any remaining queued tasks
            let mut ordered: Vec<Task> = Vec::with_capacity(inner.queued.len());
            let mut remaining = std::mem::take(&mut inner.queued);
            for &id in desired_ids {
                if let Some(pos) = remaining.iter().position(|t| t.id == id) {
                    ordered.push(remaining.remove(pos));
                }
            }
            ordered.extend(remaining);

            // Assign explicit manual_order ranks (1..=n) + descending priorities so the dragged order
            // always sticks regardless of aging, category, or duration, without touching running work.
            let n = ordered.len();
            let step: i32 = if n <= 20 { 3 } else { 1 };
            let top: i32 = 90;
            for (idx, task) in ordered.iter_mut().enumerate() {
                let p = (top - (idx as i32) * step).clamp(11, 95) as u8;
                task.priority = Priority(p);
                task.manual_order = Some((idx + 1) as u64);
                let _ = self.db.upsert_task(task);
            }

            let out = ordered.clone();
            inner.queued = ordered;
            out
        };
        self.schedule_and_broadcast().await;
        Ok(updated)
    }

    pub async fn cancel_task(
        self: &Arc<Self>,
        task_id: u64,
        force: bool,
        reason: Option<String>,
    ) -> Result<Task> {
        let note = reason.unwrap_or_else(|| "cancelled by user".to_string());
        let cancelled = {
            let mut inner = self.inner.lock().await;
            if let Some(idx) = inner.queued.iter().position(|t| t.id == task_id) {
                let mut t = inner.queued.remove(idx);
                t.state = TaskState::Cancelled;
                t.ended_at = Some(Utc::now());
                t.status_note = Some(note.clone());
                self.db.upsert_task(&t)?;
                inner.terminal_states.insert(t.id, TaskState::Cancelled);
                if let Some(r) = format_terminal_reason(&t) {
                    inner.terminal_reasons.insert(t.id, r);
                }
                if let Some(ch) = inner.client_channels.remove(&task_id) {
                    let _ = ch.send(DaemonExecMsg::Cancelled {
                        task_id,
                        reason: note,
                    });
                }
                inner.recent.insert(0, t.clone());
                inner.recent.truncate(30);
                t
            } else if let Some(idx) = inner.running.iter().position(|t| t.id == task_id) {
                if !force {
                    bail!(
                        "task #{task_id} is currently running; pass --force to terminate it"
                    );
                }
                let target_pid = inner.running[idx].child_pid;
                let target_pgid = inner.running[idx].child_pgid;
                let expected_start = inner.running[idx].child_start_time;

                // If no live child process exists (e.g. client died right around GRANT),
                // remove it immediately so it never blocks the queue.
                let any_alive = target_pgid.map(sys::pgid_is_alive).unwrap_or(false)
                    || target_pid
                        .map(|p| sys::pid_is_alive(p, expected_start))
                        .unwrap_or(false);
                if !any_alive {
                    let mut t = inner.running.remove(idx);
                    let now = Utc::now();
                    t.state = TaskState::Cancelled;
                    t.ended_at = Some(now);
                    t.status_note = Some(format!("force-cancelled ({note})"));
                    let _ = self.db.upsert_task(&t);
                    inner.terminal_states.insert(t.id, TaskState::Cancelled);
                    if let Some(r) = format_terminal_reason(&t) {
                        inner.terminal_reasons.insert(t.id, r);
                    }
                    inner.client_channels.remove(&task_id);
                    inner.stall_trackers.remove(&task_id);
                    inner.last_task_ended_at = Some(now);
                    let _ = self.db.set_last_ended(now);
                    inner.recent.insert(0, t.clone());
                    inner.recent.truncate(30);
                    t
                } else {
                    let t = &mut inner.running[idx];
                    // Wake stopped (T/SIGSTOP/SIGTTIN) processes first so SIGTERM is actually delivered!
                    sys::signal_target(target_pid, target_pgid, libc::SIGCONT);
                    sys::signal_target(target_pid, target_pgid, libc::SIGTERM);
                    t.status_note = Some(format!("SIGCONT+SIGTERM sent ({note})"));
                    let _ = self.db.upsert_task(t);

                    // Escalate to SIGKILL after 4s if still alive
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                        let still_alive = target_pgid.map(sys::pgid_is_alive).unwrap_or(false)
                            || target_pid
                                .map(|p| sys::pid_is_alive(p, expected_start))
                                .unwrap_or(false);
                        if still_alive {
                            sys::signal_target(target_pid, target_pgid, libc::SIGCONT);
                            sys::signal_target(target_pid, target_pgid, libc::SIGKILL);
                        }
                    });

                    t.clone()
                }
            } else {
                bail!("task #{task_id} not found");
            }
        };
        self.schedule_and_broadcast().await;
        Ok(cancelled)
    }

    pub async fn set_paused(
        self: &Arc<Self>,
        paused: bool,
        drain: bool,
        reason: Option<String>,
    ) -> Result<PauseState> {
        let st = {
            let mut inner = self.inner.lock().await;
            let drain_cutoff_id = if paused && drain {
                // Allow all tasks already in the queue (`id < next_id`) to finish,
                // while holding any newly submitted tasks (`id >= next_id`).
                Some(inner.next_id.saturating_sub(1))
            } else {
                None
            };
            let st = PauseState {
                paused,
                drain_cutoff_id,
                reason: if paused { reason } else { None },
                since: if paused { Some(Utc::now()) } else { None },
            };
            inner.pause = st.clone();
            self.db.set_pause(&st)?;
            st
        };
        self.schedule_and_broadcast().await;
        Ok(st)
    }

    pub async fn get_task(&self, id: u64) -> Result<Option<Task>> {
        {
            let inner = self.inner.lock().await;
            if let Some(t) = inner.running.iter().find(|t| t.id == id) {
                return Ok(Some(t.clone()));
            }
            if let Some(t) = inner.queued.iter().find(|t| t.id == id) {
                return Ok(Some(t.clone()));
            }
            if let Some(t) = inner.recent.iter().find(|t| t.id == id) {
                return Ok(Some(t.clone()));
            }
        }
        self.db.get_task(id)
    }

    pub async fn update_peer_snapshot(&self, name: &str, snap: HostSnapshot) {
        {
            let mut inner = self.inner.lock().await;
            inner.peers.insert(name.to_string(), snap);
        }
        self.broadcast_cluster_only().await;
    }

    pub async fn mark_peer_offline(&self, name: &str) {
        {
            let mut inner = self.inner.lock().await;
            if let Some(existing) = inner.peers.get_mut(name) {
                existing.online = false;
                existing.transport = None;
            }
        }
        self.broadcast_cluster_only().await;
    }

    pub async fn local_snapshot(&self) -> HostSnapshot {
        let inner = self.inner.lock().await;
        self.make_local_snapshot_locked(&inner)
    }

    pub async fn cluster_snapshot(&self) -> ClusterSnapshot {
        let inner = self.inner.lock().await;
        self.make_cluster_snapshot_locked(&inner)
    }

    fn make_local_snapshot_locked(&self, inner: &Inner) -> HostSnapshot {
        let now = Utc::now();
        let ctx = SchedulerContext {
            config: &self.config,
            now,
            paused: inner.pause.paused,
            drain_cutoff_id: inner.pause.drain_cutoff_id,
            last_task_ended_at: inner.last_task_ended_at,
            last_project_by_cat: &inner.last_project_by_cat,
            terminal_states: &inner.terminal_states,
            terminal_reasons: &inner.terminal_reasons,
        };
        let sim = simulate(&inner.running, &inner.queued, &ctx);

        // Sort queued by simulated execution order so CLI and UI always show actual dispatch order!
        let mut ordered_queued = inner.queued.clone();
        ordered_queued.sort_by_key(|t| {
            sim.queued_estimates
                .get(&t.id)
                .map(|e| e.position)
                .unwrap_or(usize::MAX)
        });

        HostSnapshot {
            host: self.config.host.name.clone(),
            label: None,
            tags: self.config.host.tags.clone(),
            online: true,
            transport: Some("local".to_string()),
            updated_at: now,
            boot_id: self.boot_id.clone(),
            pause: inner.pause.clone(),
            vitals: Some(inner.vitals.clone()),
            running: inner.running.clone(),
            running_estimates: sim.running_estimates,
            queued: ordered_queued,
            queued_estimates: sim.queued_estimates,
            recent: inner.recent.iter().take(10).cloned().collect(),
            next_slot_eta: sim.next_slot_eta,
            headline_wait_secs: sim.headline_wait_secs,
            cooldown_remaining_secs: sim.cooldown_remaining_secs,
            recovered_on_boot: inner.recovered_on_boot,
        }
    }

    fn make_cluster_snapshot_locked(&self, inner: &Inner) -> ClusterSnapshot {
        let local = self.make_local_snapshot_locked(inner);
        let mut hosts = vec![local];
        for peer in inner.peers.values() {
            hosts.push(peer.clone());
        }
        ClusterSnapshot {
            local_host: self.config.host.name.clone(),
            generated_at: Utc::now(),
            hosts,
        }
    }

    pub async fn schedule_and_broadcast(self: &Arc<Self>) {
        let mut bg_to_spawn: Vec<Task> = Vec::new();
        let wake_in: Option<u64>;

        {
            let mut inner = self.inner.lock().await;
            let now = Utc::now();
            let ctx = SchedulerContext {
                config: &self.config,
                now,
                paused: inner.pause.paused,
                drain_cutoff_id: inner.pause.drain_cutoff_id,
                last_task_ended_at: inner.last_task_ended_at,
                last_project_by_cat: &inner.last_project_by_cat,
                terminal_states: &inner.terminal_states,
                terminal_reasons: &inner.terminal_reasons,
            };
            let decision = decide_dispatch(&inner.running, &inner.queued, &ctx);
            wake_in = decision.next_wake_in_secs;

            // Cancel tasks whose `--after` dependency failed
            for (tid, reason) in decision.to_cancel_failed_dep {
                if let Some(idx) = inner.queued.iter().position(|t| t.id == tid) {
                    let mut t = inner.queued.remove(idx);
                    t.state = TaskState::Cancelled;
                    t.ended_at = Some(now);
                    t.status_note = Some(reason.clone());
                    let _ = self.db.upsert_task(&t);
                    inner.terminal_states.insert(t.id, TaskState::Cancelled);
                    if let Some(r) = format_terminal_reason(&t) {
                        inner.terminal_reasons.insert(t.id, r);
                    }
                    if let Some(ch) = inner.client_channels.remove(&tid) {
                        let _ = ch.send(DaemonExecMsg::Cancelled {
                            task_id: tid,
                            reason,
                        });
                    }
                    inner.recent.insert(0, t);
                    inner.recent.truncate(30);
                }
            }

            // Start granted tasks
            for tid in decision.to_start {
                if let Some(idx) = inner.queued.iter().position(|t| t.id == tid) {
                    let mut t = inner.queued.remove(idx);
                    t.state = TaskState::Running;
                    t.started_at = Some(now);
                    let _ = self.db.upsert_task(&t);
                    inner
                        .last_project_by_cat
                        .insert(t.category.clone(), t.project_key().to_string());
                    inner.stall_trackers.insert(
                        t.id,
                        StallTracker {
                            last_cpu_time_ms: 0,
                            last_progress_at: now,
                            last_heartbeat_at: now,
                            last_sample_at: now,
                            stalled_since: None,
                        },
                    );
                    if t.mode == ExecutionMode::ClientExec {
                        if let Some(ch) = inner.client_channels.get(&tid) {
                            let _ = ch.send(DaemonExecMsg::Grant {
                                task_id: t.id,
                                token: t.token.clone(),
                                log_path: t.log_path.clone(),
                            });
                        }
                    } else {
                        bg_to_spawn.push(t.clone());
                    }
                    inner.running.push(t);
                }
            }

            // Push fresh queue position & ETA updates to waiting CLI clients
            let snap = self.make_local_snapshot_locked(&inner);
            for (tid, est) in &snap.queued_estimates {
                if let Some(ch) = inner.client_channels.get(tid) {
                    let _ = ch.send(DaemonExecMsg::QueueUpdate {
                        task_id: *tid,
                        position: est.position,
                        wait_secs: est.wait_secs,
                        blocked_by: est.blocked_by.clone(),
                    });
                }
            }
        }

        // Spawn background (`-bg`) tasks outside the lock
        for task in bg_to_spawn {
            let state = Arc::clone(self);
            tokio::spawn(async move {
                spawn_bg_task(state, task).await;
            });
        }

        // Schedule cooldown wake timer via wake_notify (avoids recursive async Send cycle)
        if let Some(secs) = wake_in {
            let state = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                state.wake_notify.notify_one();
            });
        }

        self.broadcast_snapshots().await;
    }

    pub async fn broadcast_snapshots(&self) {
        let (local, cluster) = {
            let inner = self.inner.lock().await;
            (
                self.make_local_snapshot_locked(&inner),
                self.make_cluster_snapshot_locked(&inner),
            )
        };
        let _ = self.local_tx.send(local);
        let _ = self.cluster_tx.send(cluster);
    }

    async fn broadcast_cluster_only(&self) {
        let cluster = self.cluster_snapshot().await;
        let _ = self.cluster_tx.send(cluster);
    }

    /// Periodic maintenance tick: orphan reaping, stall detection, lightweight host vitals.
    pub async fn maintenance_tick(self: &Arc<Self>) {
        let mut finished_orphans: Vec<(u64, String)> = Vec::new();
        let mut alerts_to_emit: Vec<TaskAlert> = Vec::new();
        let mut kills_to_escalate: Vec<(Option<u32>, Option<u32>, Option<u64>)> = Vec::new();
        let mut changed = false;

        {
            let mut inner = self.inner.lock().await;
            let now = Utc::now();
            let quiet = inner
                .running
                .iter()
                .any(|t| self.config.category_rule(&t.category).quiet_telemetry);

            inner.vitals = sys::sample_host_vitals(quiet);

            let Inner {
                running,
                client_channels,
                stall_trackers,
                ..
            } = &mut *inner;

            // Inspect each running task for orphan/ghost completion, stalls, and --max enforcement
            for task in running.iter_mut() {
                let has_live_client = client_channels
                    .get(&task.id)
                    .is_some_and(|tx| !tx.is_closed());
                let is_bg = task.mode == ExecutionMode::DaemonBg;
                let started = task.started_at.unwrap_or(now);
                let elapsed = (now - started).num_seconds().max(0) as u64;

                // 1. Reap ghost/orphaned ClientExec tasks (dead client + no live child, or never reported Started)
                if !is_bg && (!has_live_client || (task.child_pid.is_none() && elapsed >= 15)) {
                    let alive = task
                        .child_pgid
                        .map(sys::pgid_is_alive)
                        .unwrap_or(false)
                        || task
                            .child_pid
                            .map(|p| sys::pid_is_alive(p, task.child_start_time))
                            .unwrap_or(false);
                    if !alive {
                        finished_orphans.push((
                            task.id,
                            if task.child_pid.is_none() {
                                "client disconnected before starting child".to_string()
                            } else {
                                "orphaned child exited".to_string()
                            },
                        ));
                        continue;
                    }
                }

                // 2. Enforce `--max <dur>` warning and `--kill-after <dur>` auto-kill
                if let Some(max_secs) = task.max_duration_secs {
                    if max_secs > 0 && elapsed >= max_secs {
                        // Default grace window after max: max(60s, max/2) unless explicit --kill-after
                        let grace = task
                            .kill_after_secs
                            .unwrap_or_else(|| (max_secs / 2).max(60));

                        if task.over_max_warned_at.is_none() {
                            task.over_max_warned_at = Some(now);
                            let msg = if grace == u64::MAX {
                                format!(
                                    "task #{} exceeded max duration ({})",
                                    task.id,
                                    format_duration(max_secs)
                                )
                            } else {
                                format!(
                                    "task #{} exceeded max duration ({}); auto-kill in {}",
                                    task.id,
                                    format_duration(max_secs),
                                    format_duration(grace)
                                )
                            };
                            task.status_note = Some(msg.clone());
                            let _ = self.db.upsert_task(task);
                            if let Some(tx) = client_channels.get(&task.id) {
                                let _ = tx.send(DaemonExecMsg::Warning {
                                    task_id: task.id,
                                    code: "max_exceeded".to_string(),
                                    message: msg.clone(),
                                });
                            }
                            alerts_to_emit.push(TaskAlert {
                                kind: "max_exceeded".to_string(),
                                host: self.config.host.name.clone(),
                                task_id: task.id,
                                category: task.category.clone(),
                                agent: task.agent.clone(),
                                cwd: task.cwd.clone(),
                                description: task.display_name(),
                                elapsed_secs: elapsed,
                                message: msg,
                                timestamp: now,
                            });
                            changed = true;
                        }

                        if grace != u64::MAX
                            && !task.over_max_killed
                            && elapsed >= max_secs.saturating_add(grace)
                        {
                            task.over_max_killed = true;
                            let msg = format!(
                                "task #{} auto-killed after exceeding max {} + grace {}",
                                task.id,
                                format_duration(max_secs),
                                format_duration(grace)
                            );
                            task.status_note = Some(msg.clone());
                            let _ = self.db.upsert_task(task);
                            if let Some(tx) = client_channels.get(&task.id) {
                                let _ = tx.send(DaemonExecMsg::Warning {
                                    task_id: task.id,
                                    code: "max_killed".to_string(),
                                    message: msg.clone(),
                                });
                            }
                            alerts_to_emit.push(TaskAlert {
                                kind: "max_killed".to_string(),
                                host: self.config.host.name.clone(),
                                task_id: task.id,
                                category: task.category.clone(),
                                agent: task.agent.clone(),
                                cwd: task.cwd.clone(),
                                description: task.display_name(),
                                elapsed_secs: elapsed,
                                message: msg,
                                timestamp: now,
                            });
                            sys::signal_target(task.child_pid, task.child_pgid, libc::SIGCONT);
                            sys::signal_target(task.child_pid, task.child_pgid, libc::SIGTERM);
                            kills_to_escalate.push((
                                task.child_pid,
                                task.child_pgid,
                                task.child_start_time,
                            ));
                            changed = true;
                        }
                    }
                }

                // 3. Stall detection (CPU/stopped for non-quiet; heartbeat for quiet benchmarks)
                let stall_limit = task.stall_timeout_secs;

                let Some(tracker) = stall_trackers.get_mut(&task.id) else {
                    continue;
                };

                if !quiet {
                    if let Some(sample) = sys::sample_process_group(task.child_pgid, task.child_pid)
                    {
                        let _dt_ms = (now - tracker.last_sample_at).num_milliseconds().max(1) as f32;
                        let delta_cpu_ms =
                            sample.cpu_time_ms.saturating_sub(tracker.last_cpu_time_ms);

                        #[cfg(target_os = "linux")]
                        let cpu_pct = (delta_cpu_ms as f32 / _dt_ms) * 100.0;
                        #[cfg(not(target_os = "linux"))]
                        let cpu_pct = sample.cpu_pct;

                        task.cpu_pct = Some((cpu_pct * 10.0).round() / 10.0);
                        task.rss_mb = Some((sample.rss_mb * 10.0).round() / 10.0);

                        if delta_cpu_ms > 5 || cpu_pct >= 0.5 {
                            tracker.last_cpu_time_ms = sample.cpu_time_ms;
                            tracker.last_progress_at = now;
                            tracker.stalled_since = None;
                        }
                        tracker.last_sample_at = now;

                        if stall_limit > 0 {
                            let idle_secs =
                                (now - tracker.last_progress_at).num_seconds().max(0) as u64;
                            let stalled = sample.stopped || idle_secs >= stall_limit;
                            let reason = if sample.stopped {
                                Some("process stopped (SIGSTOP/T)".to_string())
                            } else if idle_secs >= stall_limit {
                                Some(format!("no CPU activity for {idle_secs}s"))
                            } else {
                                None
                            };
                            let newly_stalled = stalled && tracker.stalled_since.is_none();
                            if newly_stalled {
                                tracker.stalled_since = Some(now);
                                changed = true;
                                let why = reason.clone().unwrap_or_else(|| "stalled".to_string());
                                if let Some(tx) = client_channels.get(&task.id) {
                                    let _ = tx.send(DaemonExecMsg::Warning {
                                        task_id: task.id,
                                        code: "stalled".to_string(),
                                        message: format!("task #{} appears stalled ({why})", task.id),
                                    });
                                }
                                alerts_to_emit.push(TaskAlert {
                                    kind: "stalled".to_string(),
                                    host: self.config.host.name.clone(),
                                    task_id: task.id,
                                    category: task.category.clone(),
                                    agent: task.agent.clone(),
                                    cwd: task.cwd.clone(),
                                    description: task.display_name(),
                                    elapsed_secs: elapsed,
                                    message: why,
                                    timestamp: now,
                                });
                            }
                            let new_stall = if stalled {
                                Some(StallInfo {
                                    stalled: true,
                                    stalled_since: tracker.stalled_since,
                                    idle_secs,
                                    reason,
                                })
                            } else {
                                None
                            };
                            if task.stall.as_ref().map(|s| s.stalled)
                                != new_stall.as_ref().map(|s| s.stalled)
                            {
                                changed = true;
                            }
                            task.stall = new_stall;
                        }
                    }
                } else if stall_limit > 0 && elapsed >= stall_limit {
                    let hb_age = (now - tracker.last_heartbeat_at).num_seconds().max(0) as u64;
                    if !is_bg && hb_age >= stall_limit.max(60) {
                        if tracker.stalled_since.is_none() {
                            tracker.stalled_since = Some(now);
                            changed = true;
                        }
                        task.stall = Some(StallInfo {
                            stalled: true,
                            stalled_since: tracker.stalled_since,
                            idle_secs: hb_age,
                            reason: Some(format!("no client heartbeat for {hb_age}s")),
                        });
                    }
                }
            }
        }

        for alert in alerts_to_emit {
            let _ = self.alert_tx.send(alert);
        }

        for (target_pid, target_pgid, expected_start) in kills_to_escalate {
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                let still_alive = target_pgid.map(sys::pgid_is_alive).unwrap_or(false)
                    || target_pid
                        .map(|p| sys::pid_is_alive(p, expected_start))
                        .unwrap_or(false);
                if still_alive {
                    sys::signal_target(target_pid, target_pgid, libc::SIGCONT);
                    sys::signal_target(target_pid, target_pgid, libc::SIGKILL);
                }
            });
        }

        for (oid, note) in finished_orphans {
            self.mark_finished(oid, 137, Some(note)).await;
            changed = true;
        }

        // Always broadcast periodically when running or queued so ETAs & vitals stay fresh
        let has_work = {
            let inner = self.inner.lock().await;
            !inner.running.is_empty() || !inner.queued.is_empty() || changed
        };
        if has_work {
            self.broadcast_snapshots().await;
        }
    }

    // ─── Decentralized Watchdog ───────────────────────────────────────────────

    pub async fn watchdog_state(&self) -> WatchdogState {
        self.inner.lock().await.watchdog_state.clone()
    }

    pub async fn merge_watchdog_state(&self, other: &WatchdogState) -> WatchdogState {
        let mut inner = self.inner.lock().await;
        inner.watchdog_state.merge(other);
        let _ = self.db.set_watchdog_state(&inner.watchdog_state);
        inner.watchdog_state.clone()
    }

    pub async fn acquire_watchdog_lease(
        &self,
        req: WatchdogLeaseRequest,
    ) -> (bool, WatchdogState) {
        let now = Utc::now();
        let mut inner = self.inner.lock().await;
        let can_take = if req.force {
            true
        } else {
            match &inner.watchdog_state.lease {
                None => true,
                Some(cur) => cur.holder == req.holder || cur.expires_at <= now,
            }
        };
        if can_take {
            inner.watchdog_state.lease = Some(WatchdogLease {
                holder: req.holder,
                updated_at: now,
                expires_at: now + chrono::Duration::seconds(req.ttl_secs.max(60) as i64),
                mode: req.mode,
            });
            let _ = self.db.set_watchdog_state(&inner.watchdog_state);
        }
        (can_take, inner.watchdog_state.clone())
    }

    pub async fn add_watchdog_note(&self, req: WatchdogNoteRequest) -> WatchdogState {
        let now = Utc::now();
        let mut inner = self.inner.lock().await;
        let note = WatchdogNote {
            id: format!("{}-{}", req.host, uuid::Uuid::new_v4().simple()),
            created_at: now,
            host: req.host,
            task_id: req.task_id,
            task_host: req.task_host,
            kind: req.kind,
            fingerprint: req.fingerprint,
            text: req.text,
        };
        inner.watchdog_state.push_note(note);
        let _ = self.db.set_watchdog_state(&inner.watchdog_state);
        inner.watchdog_state.clone()
    }

    pub async fn upsert_watchdog_memory(&self, req: WatchdogMemoryRequest) -> WatchdogState {
        let now = Utc::now();
        let mut inner = self.inner.lock().await;
        let entry = WatchdogMemory {
            key: req.key,
            updated_at: now,
            author_host: req.author_host,
            text: req.text,
            deleted: req.delete,
        };
        inner.watchdog_state.upsert_memory(entry);
        let _ = self.db.set_watchdog_state(&inner.watchdog_state);
        inner.watchdog_state.clone()
    }

    pub async fn local_watchdog_suspects(&self) -> (usize, Vec<WatchdogSuspect>) {
        let (running, vitals) = {
            let inner = self.inner.lock().await;
            (inner.running.clone(), inner.vitals.clone())
        };
        let total = running.len();
        let now = Utc::now();
        let mut suspects = Vec::new();

        for task in running {
            let elapsed_secs = task
                .started_at
                .map(|s| (now - s).num_seconds().max(0) as u64)
                .unwrap_or(0);
            let stats = self
                .db
                .duration_stats(&task.category, &task.signature, task.project_key());
            let stalled = task.stall.as_ref().map(|s| s.stalled).unwrap_or(false);
            let stall_idle_secs = task.stall.as_ref().map(|s| s.idle_secs).unwrap_or(0);
            let process_stopped = task
                .child_pid
                .map(sys::is_stopped)
                .unwrap_or(false);

            let mut reasons = Vec::new();
            if stalled {
                reasons.push(format!("stalled (idle {}s)", stall_idle_secs));
            }
            if process_stopped {
                reasons.push("process stopped (T state / SIGSTOP)".to_string());
            }
            if let Some(max_s) = task.max_duration_secs {
                if elapsed_secs > max_s {
                    reasons.push(format!(
                        "over --max ({} > {})",
                        format_duration(elapsed_secs),
                        format_duration(max_s)
                    ));
                }
            }
            match &stats {
                Some(st) if st.count >= 3 => {
                    if elapsed_secs > st.threshold_2sigma_secs {
                        reasons.push(format!(
                            "over 2σ ({} > {}, mean={} σ={} n={})",
                            format_duration(elapsed_secs),
                            format_duration(st.threshold_2sigma_secs),
                            format_duration(st.mean_secs.round() as u64),
                            format_duration(st.stddev_secs.round() as u64),
                            st.count
                        ));
                    }
                }
                _ => {
                    let floor = ((task.est_duration_secs as f64) * 2.5).ceil() as u64;
                    let threshold = floor.max(900);
                    if elapsed_secs > threshold {
                        reasons.push(format!(
                            "over 2.5× est without history ({} > {})",
                            format_duration(elapsed_secs),
                            format_duration(threshold)
                        ));
                    }
                }
            }

            if !reasons.is_empty() {
                let (log_size_bytes, log_age_secs, log_fingerprint, log_tail) =
                    read_log_tail_and_fingerprint(task.log_path.as_deref(), 80, 6144);
                let tree = sys::sample_process_tree(task.child_pid, task.child_pgid);
                suspects.push(WatchdogSuspect {
                    host: self.config.host.name.clone(),
                    task_id: task.id,
                    category: task.category.clone(),
                    description: task.display_name(),
                    command: task.command.clone(),
                    cwd: task.cwd.clone(),
                    agent: task.agent.clone(),
                    agent_session_id: task.agent_session_id.clone(),
                    elapsed_secs,
                    est_duration_secs: task.est_duration_secs,
                    max_duration_secs: task.max_duration_secs,
                    kill_after_secs: task.kill_after_secs,
                    cpu_pct: task.cpu_pct,
                    rss_mb: task.rss_mb,
                    tree,
                    host_cpu_pct: Some(vitals.cpu_pct),
                    host_load_1m: Some(vitals.load_avg_1m),
                    host_mem_used_mb: Some(vitals.mem_used_mb),
                    host_mem_total_mb: Some(vitals.mem_total_mb),
                    stalled,
                    stall_idle_secs,
                    process_stopped,
                    stats,
                    reasons,
                    log_size_bytes,
                    log_age_secs,
                    log_fingerprint,
                    log_tail,
                });
            }
        }

        (total, suspects)
    }

    pub async fn ping_task(
        &self,
        id: u64,
        message: String,
        from: Option<String>,
    ) -> Result<Task> {
        let sender = from.unwrap_or_else(|| "watchdog".to_string());
        let banner = format!("[atock {sender}] {message}");
        let (task, alert, log_path) = {
            let mut inner_guard = self.inner.lock().await;
            let inner = &mut *inner_guard;
            let now = Utc::now();
            let Some(task) = inner
                .running
                .iter_mut()
                .chain(inner.queued.iter_mut())
                .find(|t| t.id == id)
            else {
                bail!("task #{id} is not active");
            };
            task.status_note = Some(format!("{sender}: {message}"));
            let _ = self.db.upsert_task(task);
            let elapsed_secs = task
                .started_at
                .map(|s| (now - s).num_seconds().max(0) as u64)
                .unwrap_or(0);
            let alert = TaskAlert {
                kind: "watchdog_ping".to_string(),
                host: self.config.host.name.clone(),
                task_id: task.id,
                category: task.category.clone(),
                agent: task.agent.clone(),
                cwd: task.cwd.clone(),
                description: task.display_name(),
                elapsed_secs,
                message: banner.clone(),
                timestamp: now,
            };
            let log_path = task.log_path.clone();
            let task_clone = task.clone();
            if let Some(tx) = inner.client_channels.get(&id) {
                let _ = tx.send(DaemonExecMsg::Warning {
                    task_id: id,
                    code: "watchdog_ping".to_string(),
                    message: banner.clone(),
                });
            }
            (task_clone, alert, log_path)
        };

        // Also append the ping line to the task's log file so `atock logs` shows it
        if let Some(path) = log_path {
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&path) {
                use std::io::Write;
                let _ = writeln!(f, "\n{banner}");
            }
        }

        let _ = self.alert_tx.send(alert);
        self.broadcast_snapshots().await;
        Ok(task)
    }
}

fn read_log_tail_and_fingerprint(
    path: Option<&str>,
    max_lines: usize,
    max_bytes: usize,
) -> (u64, Option<u64>, String, String) {
    let Some(p) = path else {
        return (0, None, "0:0".to_string(), String::new());
    };
    let log_age_secs = std::fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|mt| mt.elapsed().ok())
        .map(|d| d.as_secs());
    let Ok(raw) = std::fs::read(p) else {
        return (0, log_age_secs, "0:0".to_string(), String::new());
    };
    let total_len = raw.len() as u64;
    let slice = if raw.len() > max_bytes * 2 {
        &raw[raw.len() - max_bytes * 2..]
    } else {
        &raw[..]
    };
    let text = String::from_utf8_lossy(slice);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let mut tail = lines[start..].join("\n");
    if tail.len() > max_bytes {
        let mut idx = tail.len() - max_bytes;
        while idx < tail.len() && !tail.is_char_boundary(idx) {
            idx += 1;
        }
        tail = tail[idx..].to_string();
    }
    // FNV-1a 64-bit hash of the tail so we can detect zero-progress across ticks deterministically
    let mut h: u64 = 0xcbf29ce484222325;
    for b in tail.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (total_len, log_age_secs, format!("{total_len}:{h:016x}"), tail)
}

async fn spawn_bg_task(state: Arc<DaemonState>, task: Task) {
    let log_path = task
        .log_path
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| state.config.host.log_dir.join(format!("task-{}.log", task.id)));

    let Ok(log_file) = std::fs::File::create(&log_path) else {
        state
            .record_finished(task.id, 127, Some("failed to create log file".to_string()))
            .await;
        state.wake_notify.notify_one();
        return;
    };
    let Ok(log_err) = log_file.try_clone() else {
        state
            .record_finished(task.id, 127, Some("failed to clone log handle".to_string()))
            .await;
        state.wake_notify.notify_one();
        return;
    };

    let Some((prog, args)) = task.command.split_first() else {
        state
            .record_finished(task.id, 127, Some("empty command".to_string()))
            .await;
        state.wake_notify.notify_one();
        return;
    };

    let mut cmd = tokio::process::Command::new(prog);
    cmd.args(args)
        .current_dir(&task.cwd)
        .env("ATOCK_TASK_ID", task.id.to_string())
        .env("ATOCK_TOKEN", &task.token)
        .stdout(std::process::Stdio::from(log_file))
        .stderr(std::process::Stdio::from(log_err));

    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    match cmd.spawn() {
        Ok(mut child) => {
            if let Some(pid) = child.id() {
                state
                    .mark_client_started(task.id, pid, pid, sys::process_start_time(pid))
                    .await;
            }
            let code = match child.wait().await {
                Ok(status) => status.code().unwrap_or(1),
                Err(_) => 1,
            };
            state.record_finished(task.id, code, None).await;
            state.wake_notify.notify_one();
        }
        Err(e) => {
            state
                .record_finished(task.id, 127, Some(format!("failed to spawn: {e}")))
                .await;
            state.wake_notify.notify_one();
        }
    }
}

fn format_terminal_reason(task: &Task) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(code) = task.exit_code {
        if code != 0 {
            parts.push(format!("exit {code}"));
        }
    }
    if let Some(ref note) = task.status_note {
        if !note.trim().is_empty() {
            parts.push(note.clone());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" — "))
    }
}

fn offline_peer_snapshot(name: &str, label: Option<String>, tags: Vec<String>) -> HostSnapshot {
    HostSnapshot {
        host: name.to_string(),
        label,
        tags,
        online: false,
        transport: None,
        updated_at: Utc::now(),
        boot_id: String::new(),
        pause: PauseState {
            paused: false,
            drain_cutoff_id: None,
            reason: None,
            since: None,
        },
        vitals: None,
        running: Vec::new(),
        running_estimates: BTreeMap::new(),
        queued: Vec::new(),
        queued_estimates: BTreeMap::new(),
        recent: Vec::new(),
        next_slot_eta: BTreeMap::new(),
        headline_wait_secs: 0,
        cooldown_remaining_secs: 0,
        recovered_on_boot: 0,
    }
}
