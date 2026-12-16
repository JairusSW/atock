use crate::config::{CategoryRule, Config};
use crate::model::{
    Priority, QueuedEstimate, RunningEstimate, Task, TaskState,
};
use chrono::{DateTime, Duration, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct SchedulerContext<'a> {
    pub config: &'a Config,
    pub now: DateTime<Utc>,
    pub paused: bool,
    /// If set while `paused == true`, tasks with `id <= cutoff` may still start ("pause after queue").
    pub drain_cutoff_id: Option<u64>,
    /// Timestamp when the most recent task ended on this host (for cooldown enforcement).
    pub last_task_ended_at: Option<DateTime<Utc>>,
    /// Map of category -> project_key of the most recently dispatched task (for round-robin fairness).
    pub last_project_by_cat: &'a HashMap<String, String>,
    /// Terminal task states for dependency resolution (`--after`).
    pub terminal_states: &'a HashMap<u64, TaskState>,
    /// Human-readable failure/cancel reasons for terminal tasks (propagated to cancelled `--after` dependents).
    pub terminal_reasons: &'a HashMap<u64, String>,
}

#[derive(Debug, Clone)]
pub struct DispatchDecision {
    pub to_start: Vec<u64>,
    pub to_cancel_failed_dep: Vec<(u64, String)>,
    pub next_wake_in_secs: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SimulationResult {
    pub running_estimates: BTreeMap<u64, RunningEstimate>,
    pub queued_estimates: BTreeMap<u64, QueuedEstimate>,
    pub next_slot_eta: BTreeMap<String, u64>,
    pub headline_wait_secs: u64,
    pub cooldown_remaining_secs: u64,
}

/// Effective priority with anti-starvation aging and project fairness tie-break.
pub fn effective_priority(
    task: &Task,
    now: DateTime<Utc>,
    last_project_by_cat: &HashMap<String, String>,
) -> i32 {
    let base = task.priority.0 as i32;
    let waited_mins = (now - task.enqueued_at).num_seconds().max(0) / 60;
    // Background priority (<= 10) does not age past low; normal+ ages +2/min up to +30
    // so long tasks never starve behind shorter ones.
    let aging = if task.priority.0 <= Priority::BG.0 {
        0
    } else {
        ((waited_mins * 2) as i32).min(30)
    };
    let fairness_penalty = match last_project_by_cat.get(&task.category) {
        Some(prev) if prev == task.project_key() => -1,
        _ => 0,
    };
    base + aging + fairness_penalty
}

#[derive(Debug, Clone)]
struct SimTask {
    id: u64,
    category: String,
    rule: CategoryRule,
    priority: Priority,
    manual_order: Option<u64>,
    project: String,
    resources: Vec<String>,
    after: Vec<u64>,
    est_duration_secs: u64,
    cooldown_secs: u64,
    enqueued_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    est_finish_at: Option<DateTime<Utc>>,
}

impl SimTask {
    fn from_task(t: &Task, cfg: &Config) -> Self {
        let mut rule = cfg.category_rule(&t.category);
        if let Some(ex) = t.exclusive_override {
            rule.exclusive = ex;
            if !ex {
                rule.exclusive_group = None;
                rule.max_concurrent = None;
            }
        }
        Self {
            id: t.id,
            category: t.category.clone(),
            rule,
            priority: t.priority,
            manual_order: t.manual_order,
            project: t.project_key().to_string(),
            resources: t.resources.clone(),
            after: t.after.clone(),
            est_duration_secs: t.est_duration_secs.max(1),
            cooldown_secs: t.cooldown_secs,
            enqueued_at: t.enqueued_at,
            started_at: t.started_at,
            est_finish_at: None,
        }
    }

    fn effective_prio(&self, now: DateTime<Utc>, last_project: &HashMap<String, String>) -> i32 {
        let base = self.priority.0 as i32;
        let waited_mins = (now - self.enqueued_at).num_seconds().max(0) / 60;
        let aging = if self.priority.0 <= Priority::BG.0 {
            0
        } else {
            ((waited_mins * 2) as i32).min(30)
        };
        let penalty = match last_project.get(&self.category) {
            Some(prev) if prev == &self.project => -1,
            _ => 0,
        };
        base + aging + penalty
    }
}

fn estimate_running_finish(task: &Task, now: DateTime<Utc>) -> RunningEstimate {
    let started = task.started_at.unwrap_or(now);
    let elapsed_secs = (now - started).num_seconds().max(0) as u64;
    let est = task.est_duration_secs.max(1);
    let (remaining_secs, overrun_secs) = if elapsed_secs < est {
        (est - elapsed_secs, 0)
    } else {
        // Graceful overrun tail so downstream ETAs don't freeze at 0s
        let overrun = elapsed_secs - est;
        let tail = (elapsed_secs / 4).clamp(15, 300);
        (tail, overrun)
    };
    RunningEstimate {
        task_id: task.id,
        elapsed_secs,
        remaining_secs,
        overrun_secs,
        est_finish_at: now + Duration::seconds(remaining_secs as i64),
    }
}

/// Check if `cand` can start right now alongside `running`, returning Ok(()) or Err(reason).
fn can_start_now(
    cand: &SimTask,
    running: &[SimTask],
    now: DateTime<Utc>,
    last_ended: Option<DateTime<Utc>>,
    terminal: &HashMap<u64, TaskState>,
) -> Result<(), (String, Option<u64>)> {
    // 1. Dependencies
    for dep_id in &cand.after {
        match terminal.get(dep_id) {
            Some(TaskState::Completed) => {}
            Some(state) if state.is_terminal() => {
                return Err((format!("dependency #{dep_id} {state:?}"), None));
            }
            _ => {
                return Err((format!("waiting on #{dep_id}"), None));
            }
        }
    }

    // 2. Exclusive checks
    if let Some(ex) = running.iter().find(|r| r.rule.exclusive) {
        return Err((format!("exclusive #{} ({})", ex.id, ex.category), None));
    }
    if cand.rule.exclusive && !running.is_empty() {
        let ids: Vec<String> = running.iter().map(|r| format!("#{}", r.id)).collect();
        return Err((format!("draining {}", ids.join(", ")), None));
    }

    // 3. Exclusive group checks (e.g. "timing")
    if let Some(ref grp) = cand.rule.exclusive_group {
        if let Some(other) = running
            .iter()
            .find(|r| r.rule.exclusive_group.as_deref() == Some(grp.as_str()))
        {
            return Err((format!("{grp} group held by #{}", other.id), None));
        }
    }

    // 4. Named resource locks (-r)
    for res in &cand.resources {
        if let Some(holder) = running.iter().find(|r| r.resources.contains(res)) {
            return Err((format!("resource '{res}' held by #{}", holder.id), None));
        }
    }

    // 5. Category max_concurrent
    if let Some(max_c) = cand.rule.max_concurrent {
        let cur = running
            .iter()
            .filter(|r| r.category == cand.category)
            .count() as u32;
        if cur >= max_c {
            return Err((format!("{} limit ({cur}/{max_c})", cand.category), None));
        }
    }

    // 6. Cooldown check (only applies when prior work ended recently)
    let cd = cand.cooldown_secs.max(cand.rule.cooldown_secs);
    if cd > 0 {
        if let Some(ended) = last_ended {
            let ready_at = ended + Duration::seconds(cd as i64);
            if now < ready_at {
                let rem = (ready_at - now).num_seconds().max(1) as u64;
                return Err((format!("cooldown {rem}s"), Some(rem)));
            }
        }
    }

    Ok(())
}

/// Does `cand` conflict with `head` such that running `cand` now could delay `head`?
fn conflicts_with_head(cand: &SimTask, head: &SimTask) -> bool {
    if head.rule.exclusive || cand.rule.exclusive {
        return true;
    }
    if head.rule.exclusive_group.is_some() && head.rule.exclusive_group == cand.rule.exclusive_group
    {
        return true;
    }
    if cand.resources.iter().any(|r| head.resources.contains(r)) {
        return true;
    }
    head.category == cand.category && head.rule.max_concurrent.is_some()
}

/// Earliest time all currently-running blockers of `head` will have finished.
fn shadow_start_time(
    head: &SimTask,
    running: &[SimTask],
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    if running.is_empty() {
        return now;
    }
    if head.rule.exclusive {
        return running
            .iter()
            .filter_map(|r| r.est_finish_at)
            .max()
            .unwrap_or(now)
            .max(now);
    }
    let mut blocker_finish = now;
    for r in running {
        let grp_conflict = head.rule.exclusive_group.is_some()
            && head.rule.exclusive_group == r.rule.exclusive_group;
        let res_conflict = head.resources.iter().any(|res| r.resources.contains(res));
        let cat_conflict = head.category == r.category && head.rule.max_concurrent.is_some();
        if r.rule.exclusive || grp_conflict || res_conflict || cat_conflict {
            if let Some(f) = r.est_finish_at {
                blocker_finish = blocker_finish.max(f);
            }
        }
    }
    blocker_finish
}

/// Decide which queued tasks should start right now (and which should cancel due to failed `--after`).
pub fn decide_dispatch(
    running: &[Task],
    queued: &[Task],
    ctx: &SchedulerContext<'_>,
) -> DispatchDecision {
    let mut to_cancel_failed_dep = Vec::new();
    let mut eligible: Vec<SimTask> = Vec::new();

    for t in queued {
        // Check if any dependency failed/cancelled/interrupted
        let mut failed_dep = None;
        for dep_id in &t.after {
            if let Some(state) = ctx.terminal_states.get(dep_id) {
                if state.is_terminal() && *state != TaskState::Completed {
                    let detail = ctx
                        .terminal_reasons
                        .get(dep_id)
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default();
                    failed_dep = Some(format!(
                        "prerequisite #{dep_id} {state:?}{detail}"
                    ));
                    break;
                }
            }
        }
        if let Some(reason) = failed_dep {
            to_cancel_failed_dep.push((t.id, reason));
            continue;
        }
        eligible.push(SimTask::from_task(t, ctx.config));
    }

    if eligible.is_empty() {
        return DispatchDecision {
            to_start: Vec::new(),
            to_cancel_failed_dep,
            next_wake_in_secs: None,
        };
    }

    if ctx.paused {
        if let Some(cutoff) = ctx.drain_cutoff_id {
            eligible.retain(|t| t.id <= cutoff);
            if eligible.is_empty() {
                return DispatchDecision {
                    to_start: Vec::new(),
                    to_cancel_failed_dep,
                    next_wake_in_secs: None,
                };
            }
        } else {
            return DispatchDecision {
                to_start: Vec::new(),
                to_cancel_failed_dep,
                next_wake_in_secs: None,
            };
        }
    }

    let mut sim_running: Vec<SimTask> = running
        .iter()
        .map(|t| {
            let est = estimate_running_finish(t, ctx.now);
            let mut s = SimTask::from_task(t, ctx.config);
            s.est_finish_at = Some(est.est_finish_at);
            s
        })
        .collect();

    let mut last_proj = ctx.last_project_by_cat.clone();
    // Smart ordering:
    // 1. Highest effective priority (explicit priority + drag-reorder + anti-starvation aging)
    // 2. Within same priority: non-exclusive parallelizable work packs before exclusive,
    //    and Shortest-Job-First minimizes average wait & total makespan.
    // 3. FIFO tie-breaker by enqueued_at / id.
    eligible.sort_by(|a, b| {
        match (a.manual_order, b.manual_order) {
            (Some(ra), Some(rb)) => ra.cmp(&rb),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b
                .effective_prio(ctx.now, &last_proj)
                .cmp(&a.effective_prio(ctx.now, &last_proj))
                .then_with(|| a.rule.exclusive.cmp(&b.rule.exclusive))
                .then_with(|| a.est_duration_secs.cmp(&b.est_duration_secs))
                .then_with(|| a.enqueued_at.cmp(&b.enqueued_at))
                .then_with(|| a.id.cmp(&b.id)),
        }
    });

    let mut to_start = Vec::new();
    let mut next_wake: Option<u64> = None;
    let mut reserved_heads: Vec<(SimTask, DateTime<Utc>)> = Vec::new();

    for cand in eligible {
        // Skip tasks waiting on unfinished dependencies
        let dep_pending = cand
            .after
            .iter()
            .any(|id| !matches!(ctx.terminal_states.get(id), Some(TaskState::Completed)));
        if dep_pending {
            continue;
        }

        match can_start_now(
            &cand,
            &sim_running,
            ctx.now,
            ctx.last_task_ended_at,
            ctx.terminal_states,
        ) {
            Ok(()) => {
                // Verify we won't delay any higher-priority reserved head task (Slurm backfill rule!)
                let mut delays_reserved = false;
                for (head, shadow_start) in &reserved_heads {
                    if conflicts_with_head(&cand, head) {
                        let cand_finish =
                            ctx.now + Duration::seconds(cand.est_duration_secs as i64);
                        // Also include head's cooldown if head needs quiet cooldown after cand
                        let head_cd = head.cooldown_secs.max(head.rule.cooldown_secs) as i64;
                        if cand_finish + Duration::seconds(head_cd) > *shadow_start {
                            delays_reserved = true;
                            break;
                        }
                    }
                }
                if !delays_reserved {
                    to_start.push(cand.id);
                    last_proj.insert(cand.category.clone(), cand.project.clone());
                    let mut started = cand;
                    started.started_at = Some(ctx.now);
                    started.est_finish_at =
                        Some(ctx.now + Duration::seconds(started.est_duration_secs as i64));
                    sim_running.push(started);
                }
            }
            Err((_reason, wake_opt)) => {
                if let Some(w) = wake_opt {
                    next_wake = Some(next_wake.map_or(w, |cur| cur.min(w)));
                }
                // Reserve shadow slot for this higher-priority blocked task so later conflicting tasks don't starve it
                let shadow = shadow_start_time(&cand, &sim_running, ctx.now);
                reserved_heads.push((cand, shadow));
            }
        }
    }

    DispatchDecision {
        to_start,
        to_cancel_failed_dep,
        next_wake_in_secs: next_wake,
    }
}

/// Forward-simulate the scheduler to compute exact ETAs for every queued task and for a brand-new probe task.
pub fn simulate(
    running: &[Task],
    queued: &[Task],
    ctx: &SchedulerContext<'_>,
) -> SimulationResult {
    let mut running_estimates = BTreeMap::new();
    for t in running {
        running_estimates.insert(t.id, estimate_running_finish(t, ctx.now));
    }

    // Compute any currently active cooldown remaining for the default bench category
    let bench_rule = ctx.config.category_rule("bench");
    let bench_cd = bench_rule.cooldown_secs.max(ctx.config.defaults.cooldown_secs);
    let cooldown_remaining_secs = if running.is_empty() && bench_cd > 0 {
        ctx.last_task_ended_at
            .map(|ended| {
                let ready = ended + Duration::seconds(bench_cd as i64);
                (ready - ctx.now).num_seconds().max(0) as u64
            })
            .unwrap_or(0)
    } else {
        0
    };

    let (queued_estimates, _) = run_simulation(running, queued, ctx, None);

    // Compute "next_slot_eta" for key categories (if user queues a new normal-priority task right now)
    let mut next_slot_eta = BTreeMap::new();
    let probe_cats = ["bench", "timing", "build", "test", "io", "general", "light"];
    for cat in probe_cats {
        let probe = SimTask {
            id: u64::MAX,
            category: cat.to_string(),
            rule: ctx.config.category_rule(cat),
            priority: Priority::NORMAL,
            manual_order: None,
            project: "__probe__".to_string(),
            resources: Vec::new(),
            after: Vec::new(),
            est_duration_secs: ctx.config.defaults.fallback_eta_secs.max(1),
            cooldown_secs: ctx.config.defaults.cooldown_secs,
            enqueued_at: ctx.now + Duration::milliseconds(1),
            started_at: None,
            est_finish_at: None,
        };
        let (_, probe_wait) = run_simulation(running, queued, ctx, Some(probe));
        next_slot_eta.insert(cat.to_string(), probe_wait.unwrap_or(0));
    }

    // Headline wait time for the topbar: wait for a new `bench` task (or default category if configured)
    let headline_wait_secs = *next_slot_eta
        .get("bench")
        .or_else(|| next_slot_eta.get(&ctx.config.defaults.category))
        .unwrap_or(&0);

    SimulationResult {
        running_estimates,
        queued_estimates,
        next_slot_eta,
        headline_wait_secs,
        cooldown_remaining_secs,
    }
}

fn run_simulation(
    running: &[Task],
    queued: &[Task],
    ctx: &SchedulerContext<'_>,
    probe: Option<SimTask>,
) -> (BTreeMap<u64, QueuedEstimate>, Option<u64>) {
    let mut sim_now = ctx.now;
    let mut last_ended = ctx.last_task_ended_at;
    let mut terminal = ctx.terminal_states.clone();
    let mut last_proj = ctx.last_project_by_cat.clone();

    let mut sim_running: Vec<SimTask> = running
        .iter()
        .map(|t| {
            let est = estimate_running_finish(t, ctx.now);
            let mut s = SimTask::from_task(t, ctx.config);
            s.est_finish_at = Some(est.est_finish_at);
            s
        })
        .collect();

    let mut sim_queued: Vec<SimTask> = queued
        .iter()
        .map(|t| SimTask::from_task(t, ctx.config))
        .collect();
    if let Some(p) = probe {
        sim_queued.push(p);
    }

    // Snapshot initial running tasks so we can split each queued task's wait into
    // `active_remaining_secs` (waiting for currently running work) + `queue_wait_secs` (downstream queue).
    let initial_running = sim_running.clone();

    // Capture initial blocking reason at real `ctx.now`
    let mut initial_block_reason: HashMap<u64, Option<String>> = HashMap::new();
    let mut initial_active_rem: HashMap<u64, u64> = HashMap::new();
    for t in &sim_queued {
        let shadow = shadow_start_time(t, &initial_running, ctx.now);
        let active_rem = (shadow - ctx.now).num_seconds().max(0) as u64;
        initial_active_rem.insert(t.id, active_rem);

        let held_by_pause = ctx.paused
            && ctx
                .drain_cutoff_id
                .map_or(true, |cutoff| t.id > cutoff);
        if held_by_pause {
            initial_block_reason.insert(t.id, Some("host paused (assumes resume)".to_string()));
        } else {
            match can_start_now(t, &sim_running, ctx.now, last_ended, &terminal) {
                Ok(()) => {
                    initial_block_reason.insert(t.id, None);
                }
                Err((reason, _)) => {
                    initial_block_reason.insert(t.id, Some(reason));
                }
            }
        }
    }

    let mut results: BTreeMap<u64, QueuedEstimate> = BTreeMap::new();
    let mut probe_wait: Option<u64> = None;
    let mut dispatch_order: usize = 0;

    // Guard against infinite loops (e.g. unresolvable dep cycles)
    for _step in 0..512 {
        if sim_queued.is_empty() {
            break;
        }

        // Sort queued: explicit manual drag order wins, then effective priority + parallel-first + SJF
        sim_queued.sort_by(|a, b| {
            match (a.manual_order, b.manual_order) {
                (Some(ra), Some(rb)) => ra.cmp(&rb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => b
                    .effective_prio(sim_now, &last_proj)
                    .cmp(&a.effective_prio(sim_now, &last_proj))
                    .then_with(|| a.rule.exclusive.cmp(&b.rule.exclusive))
                    .then_with(|| a.est_duration_secs.cmp(&b.est_duration_secs))
                    .then_with(|| a.enqueued_at.cmp(&b.enqueued_at))
                    .then_with(|| a.id.cmp(&b.id)),
            }
        });

        let mut reserved_heads: Vec<(SimTask, DateTime<Utc>)> = Vec::new();
        let mut started_ids: HashSet<u64> = HashSet::new();
        let mut next_cooldown_wake: Option<DateTime<Utc>> = None;

        for (idx, cand) in sim_queued.iter().enumerate() {
            let dep_pending = cand
                .after
                .iter()
                .any(|id| !matches!(terminal.get(id), Some(TaskState::Completed)));
            if dep_pending {
                continue;
            }

            match can_start_now(cand, &sim_running, sim_now, last_ended, &terminal) {
                Ok(()) => {
                    let mut delays_reserved = false;
                    for (head, shadow_start) in &reserved_heads {
                        if conflicts_with_head(cand, head) {
                            let cand_finish =
                                sim_now + Duration::seconds(cand.est_duration_secs as i64);
                            let head_cd = head.cooldown_secs.max(head.rule.cooldown_secs) as i64;
                            if cand_finish + Duration::seconds(head_cd) > *shadow_start {
                                delays_reserved = true;
                                break;
                            }
                        }
                    }
                    if !delays_reserved {
                        let backfilled = idx > 0 && !reserved_heads.is_empty();
                        let wait_secs = (sim_now - ctx.now).num_seconds().max(0) as u64;
                        let est_finish =
                            sim_now + Duration::seconds(cand.est_duration_secs as i64);

                        if cand.id == u64::MAX {
                            probe_wait = Some(wait_secs);
                        } else {
                            dispatch_order += 1;
                            let active_rem = initial_active_rem
                                .get(&cand.id)
                                .copied()
                                .unwrap_or(0)
                                .min(wait_secs);
                            let queue_wait = wait_secs.saturating_sub(active_rem);
                            results.insert(
                                cand.id,
                                QueuedEstimate {
                                    task_id: cand.id,
                                    position: dispatch_order,
                                    effective_priority: cand.effective_prio(ctx.now, ctx.last_project_by_cat),
                                    wait_secs,
                                    active_remaining_secs: active_rem,
                                    queue_wait_secs: queue_wait,
                                    paused_assumption: ctx.paused,
                                    est_start_at: sim_now,
                                    est_finish_at: est_finish,
                                    backfilled,
                                    blocked_by: initial_block_reason.remove(&cand.id).flatten(),
                                },
                            );
                        }

                        started_ids.insert(cand.id);
                        last_proj.insert(cand.category.clone(), cand.project.clone());
                        let mut s = cand.clone();
                        s.started_at = Some(sim_now);
                        s.est_finish_at = Some(est_finish);
                        sim_running.push(s);
                    }
                }
                Err((_reason, wake_opt)) => {
                    if let Some(w) = wake_opt {
                        let t = sim_now + Duration::seconds(w as i64);
                        next_cooldown_wake = Some(next_cooldown_wake.map_or(t, |cur| cur.min(t)));
                    }
                    let shadow = shadow_start_time(cand, &sim_running, sim_now);
                    reserved_heads.push((cand.clone(), shadow));
                }
            }
        }

        if !started_ids.is_empty() {
            sim_queued.retain(|t| !started_ids.contains(&t.id));
            if sim_queued.is_empty() {
                break;
            }
        }

        // Advance virtual clock to earliest running completion or cooldown wake
        let next_finish = sim_running
            .iter()
            .filter_map(|r| r.est_finish_at)
            .min();

        let next_event = match (next_finish, next_cooldown_wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let Some(next_t) = next_event else {
            // Remaining tasks are unschedulable (e.g. missing dependency)
            for t in &sim_queued {
                if t.id != u64::MAX {
                    dispatch_order += 1;
                    results.insert(
                        t.id,
                        QueuedEstimate {
                            task_id: t.id,
                            position: dispatch_order,
                            effective_priority: t.effective_prio(ctx.now, ctx.last_project_by_cat),
                            wait_secs: 0,
                            active_remaining_secs: 0,
                            queue_wait_secs: 0,
                            paused_assumption: ctx.paused,
                            est_start_at: sim_now,
                            est_finish_at: sim_now
                                + Duration::seconds(t.est_duration_secs as i64),
                            backfilled: false,
                            blocked_by: initial_block_reason.remove(&t.id).flatten(),
                        },
                    );
                }
            }
            break;
        };

        sim_now = next_t.max(sim_now);
        // Complete all running tasks whose est_finish_at <= sim_now
        let mut still_running = Vec::new();
        for r in sim_running {
            if r.est_finish_at.unwrap_or(sim_now) <= sim_now {
                terminal.insert(r.id, TaskState::Completed);
                last_ended = Some(sim_now);
            } else {
                still_running.push(r);
            }
        }
        sim_running = still_running;
    }

    (results, probe_wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EtaSource, ExecutionMode};

    fn make_task(id: u64, cat: &str, prio: Priority, est_secs: u64, cwd: &str) -> Task {
        Task {
            id,
            token: format!("tok-{id}"),
            host: "mac".to_string(),
            command: vec!["cmd".to_string()],
            signature: "cmd".to_string(),
            cwd: cwd.to_string(),
            git_root: Some(cwd.to_string()),
            category: cat.to_string(),
            priority: prio,
            manual_order: None,
            description: None,
            resources: Vec::new(),
            after: Vec::new(),
            exclusive_override: None,
            mode: ExecutionMode::ClientExec,
            state: TaskState::Queued,
            est_duration_secs: est_secs,
            eta_source: EtaSource::Explicit,
            cooldown_secs: 0,
            stall_timeout_secs: 300,
            max_duration_secs: None,
            kill_after_secs: None,
            over_max_warned_at: None,
            over_max_killed: false,
            agent: None,
            agent_session_id: None,
            enqueued_at: Utc::now(),
            started_at: None,
            ended_at: None,
            exit_code: None,
            status_note: None,
            client_pid: None,
            child_pid: None,
            child_pgid: None,
            child_start_time: None,
            boot_id: "boot1".to_string(),
            log_path: None,
            cpu_pct: None,
            rss_mb: None,
            stall: None,
        }
    }

    #[test]
    fn builds_and_tests_run_in_parallel_bench_runs_alone() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let terminal = HashMap::new();
        let reasons = HashMap::new();
        let ctx = SchedulerContext {
            config: &cfg,
            now,
            paused: false,
            drain_cutoff_id: None,
            last_task_ended_at: None,
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        let q = vec![
            make_task(1, "build", Priority::NORMAL, 60, "/a"),
            make_task(2, "test", Priority::NORMAL, 60, "/b"),
            make_task(3, "bench", Priority::NORMAL, 120, "/c"),
        ];
        let dec = decide_dispatch(&[], &q, &ctx);
        assert_eq!(dec.to_start, vec![1, 2]);
    }

    #[test]
    fn backfills_short_build_while_draining_for_bench() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let terminal = HashMap::new();
        let reasons = HashMap::new();
        let ctx = SchedulerContext {
            config: &cfg,
            now,
            paused: false,
            drain_cutoff_id: None,
            last_task_ended_at: None,
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        let mut running_build = make_task(1, "build", Priority::NORMAL, 180, "/a");
        running_build.state = TaskState::Running;
        running_build.started_at = Some(now);

        let q = vec![
            make_task(2, "bench", Priority::HIGH, 120, "/b"),
            make_task(3, "build", Priority::NORMAL, 45, "/c"),
            make_task(4, "build", Priority::NORMAL, 300, "/d"),
        ];
        let dec = decide_dispatch(&[running_build.clone()], &q, &ctx);
        assert_eq!(dec.to_start, vec![3]);

        let sim = simulate(&[running_build], &q, &ctx);
        assert_eq!(sim.queued_estimates[&3].wait_secs, 0);
        assert!(sim.queued_estimates[&3].backfilled);
        assert_eq!(sim.queued_estimates[&2].wait_secs, 180);
        assert_eq!(sim.queued_estimates[&4].wait_secs, 300);
    }

    #[test]
    fn respects_cooldown_before_bench() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let terminal = HashMap::new();
        let reasons = HashMap::new();
        let ctx = SchedulerContext {
            config: &cfg,
            now,
            paused: false,
            drain_cutoff_id: None,
            last_task_ended_at: Some(now - Duration::seconds(2)),
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        let mut bench = make_task(1, "bench", Priority::NORMAL, 60, "/a");
        bench.cooldown_secs = 5;

        let dec = decide_dispatch(&[], &[bench.clone()], &ctx);
        assert!(dec.to_start.is_empty());
        assert_eq!(dec.next_wake_in_secs, Some(3));

        let sim = simulate(&[], &[bench], &ctx);
        assert_eq!(sim.queued_estimates[&1].wait_secs, 3);
    }

    #[test]
    fn timing_allows_parallel_builds_but_serializes_timing() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let terminal = HashMap::new();
        let reasons = HashMap::new();
        let ctx = SchedulerContext {
            config: &cfg,
            now,
            paused: false,
            drain_cutoff_id: None,
            last_task_ended_at: None,
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        let mut t1 = make_task(1, "timing", Priority::NORMAL, 100, "/a");
        t1.state = TaskState::Running;
        t1.started_at = Some(now);

        let q = vec![
            make_task(2, "timing", Priority::HIGH, 100, "/b"),
            make_task(3, "build", Priority::NORMAL, 200, "/c"),
        ];
        let dec = decide_dispatch(&[t1], &q, &ctx);
        assert_eq!(dec.to_start, vec![3]);
    }

    #[test]
    fn packs_parallel_builds_and_shortest_first_within_same_priority() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let terminal = HashMap::new();
        let reasons = HashMap::new();
        let ctx = SchedulerContext {
            config: &cfg,
            now,
            paused: false,
            drain_cutoff_id: None,
            last_task_ended_at: None,
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        let q = vec![
            make_task(1, "bench", Priority::NORMAL, 300, "/a"),
            make_task(2, "build", Priority::NORMAL, 120, "/b"),
            make_task(3, "test", Priority::NORMAL, 30, "/c"),
            make_task(4, "general", Priority::NORMAL, 20, "/d"),
            make_task(5, "build", Priority::NORMAL, 90, "/e"),
            make_task(6, "test", Priority::NORMAL, 60, "/f"),
        ];
        let dec = decide_dispatch(&[], &q, &ctx);
        assert_eq!(dec.to_start, vec![4, 3, 6, 5, 2]);
    }

    #[test]
    fn exclusive_and_parallel_overrides_control_concurrency() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let terminal = HashMap::new();
        let reasons = HashMap::new();
        let ctx = SchedulerContext {
            config: &cfg,
            now,
            paused: false,
            drain_cutoff_id: None,
            last_task_ended_at: None,
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        // A `bench` explicitly marked --parallel can run alongside a `build`
        let mut parallel_bench = make_task(1, "bench", Priority::NORMAL, 60, "/a");
        parallel_bench.exclusive_override = Some(false);
        let build = make_task(2, "build", Priority::NORMAL, 60, "/b");
        let dec = decide_dispatch(&[], &[parallel_bench, build], &ctx);
        assert_eq!(dec.to_start, vec![1, 2]);

        // A `build` explicitly marked --exclusive runs alone
        let mut ex_build = make_task(3, "build", Priority::HIGH, 60, "/c");
        ex_build.exclusive_override = Some(true);
        let test = make_task(4, "test", Priority::NORMAL, 60, "/d");
        let dec2 = decide_dispatch(&[], &[ex_build, test], &ctx);
        assert_eq!(dec2.to_start, vec![3]);
    }

    #[test]
    fn splits_active_remaining_from_queue_wait_and_flags_paused_and_dep_reason() {
        let cfg = Config::default();
        let now = Utc::now();
        let last_proj = HashMap::new();
        let mut terminal = HashMap::new();
        let mut reasons = HashMap::new();
        terminal.insert(99, TaskState::Failed);
        reasons.insert(99, "exit 1 (assertion failed)".to_string());

        let mut active = make_task(1, "bench", Priority::NORMAL, 120, "/a");
        active.state = TaskState::Running;
        active.started_at = Some(now - Duration::seconds(20)); // 100s remaining

        let q1 = make_task(2, "bench", Priority::HIGH, 180, "/b");
        let q2 = make_task(3, "bench", Priority::NORMAL, 60, "/c");
        let mut dep_task = make_task(4, "build", Priority::NORMAL, 30, "/d");
        dep_task.after = vec![99];

        let ctx_paused = SchedulerContext {
            config: &cfg,
            now,
            paused: true,
            drain_cutoff_id: None,
            last_task_ended_at: None,
            last_project_by_cat: &last_proj,
            terminal_states: &terminal,
            terminal_reasons: &reasons,
        };

        let sim = simulate(&[active.clone()], &[q1.clone(), q2.clone()], &ctx_paused);
        let e2 = &sim.queued_estimates[&3];
        assert_eq!(e2.active_remaining_secs, 100);
        assert_eq!(e2.queue_wait_secs, 180);
        assert_eq!(e2.wait_secs, 280);
        assert!(e2.paused_assumption);

        let dec = decide_dispatch(&[active], &[dep_task], &ctx_paused);
        assert_eq!(dec.to_cancel_failed_dep.len(), 1);
        assert!(dec.to_cancel_failed_dep[0].1.contains("exit 1 (assertion failed)"));
    }
}
