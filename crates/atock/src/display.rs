use crate::ui;
use atock_core::model::{ClusterSnapshot, HostSnapshot, Task, TaskState};
use atock_core::protocol::EtaQueryResponse;
use atock_core::{format_duration, format_duration_compact};

pub fn print_cluster_status(cluster: &ClusterSnapshot, local_only: bool, cwd_filter: Option<&str>) {
    for (idx, host) in cluster.hosts.iter().enumerate() {
        if local_only && host.host != cluster.local_host {
            continue;
        }
        if idx > 0 {
            println!();
        }
        print_host_section(host, host.host == cluster.local_host, cwd_filter);
    }
}

pub fn print_host_section(host: &HostSnapshot, is_local: bool, cwd_filter: Option<&str>) {
    let title = host.label.as_deref().unwrap_or(&host.host);
    let dot = if !host.online {
        ui::dim("○")
    } else if host.pause.paused {
        ui::yellow("◉")
    } else if host.running.iter().any(|t| t.stall.as_ref().is_some_and(|s| s.stalled)) {
        ui::red("●")
    } else if !host.running.is_empty() {
        ui::cyan("●")
    } else {
        ui::green("●")
    };

    let state_summary = if !host.online {
        let ago = (chrono::Utc::now() - host.updated_at).num_seconds().max(0) as u64;
        ui::dim(&format!("offline (last seen {} ago)", format_duration(ago)))
    } else if host.pause.paused {
        let mode = if host.pause.drain_cutoff_id.is_some() {
            "draining queue"
        } else {
            "paused"
        };
        let r = host
            .pause
            .reason
            .as_deref()
            .map(|s| format!(": {s}"))
            .unwrap_or_default();
        ui::yellow(&format!("{mode}{r}"))
    } else {
        let next = if host.headline_wait_secs == 0 {
            ui::green("free")
        } else {
            ui::yellow(&format!("next bench ~{}", format_duration(host.headline_wait_secs)))
        };
        let mut meta = vec![next];
        if !host.running.is_empty() {
            meta.push(ui::dim(&format!("{} running", host.running.len())));
        }
        if let Some(ref v) = host.vitals {
            if v.telemetry_paused {
                meta.push(ui::dim("quiet"));
            } else if v.mem_total_mb > 0 {
                meta.push(ui::dim(&format!(
                    "cpu {:.0}%  ram {:.1}/{:.0}G",
                    v.cpu_pct,
                    v.mem_used_mb as f64 / 1024.0,
                    v.mem_total_mb as f64 / 1024.0
                )));
            }
        }
        if let Some(ref tr) = host.transport {
            if !is_local {
                meta.push(ui::dim(tr));
            }
        }
        meta.join("  ")
    };

    let local_tag = if is_local { ui::dim(" (local)") } else { String::new() };
    println!("{dot} {}{}  {}", ui::bold(title), local_tag, state_summary);

    if host.recovered_on_boot > 0 {
        println!(
            "  {}",
            ui::yellow(&format!(
                "recovered {} stale lock(s) after unexpected shutdown/crash",
                host.recovered_on_boot
            ))
        );
    }

    if !host.online {
        return;
    }

    let matches_filter = |t: &Task| -> bool {
        let Some(f) = cwd_filter else {
            return true;
        };
        t.cwd == f
            || t.cwd.starts_with(&format!("{f}/"))
            || f.starts_with(&format!("{}/", t.cwd))
            || t.git_root
                .as_deref()
                .map(|g| g == f || f.starts_with(&format!("{g}/")) || g.starts_with(&format!("{f}/")))
                .unwrap_or(false)
    };

    let running: Vec<&Task> = host.running.iter().filter(|t| matches_filter(t)).collect();
    let queued: Vec<&Task> = host.queued.iter().filter(|t| matches_filter(t)).collect();

    if running.is_empty() && queued.is_empty() {
        println!("  {}", ui::dim("idle"));
        return;
    }

    if !running.is_empty() {
        println!("  {}", ui::dim("Running"));
        for t in running {
            let est = host.running_estimates.get(&t.id);
            let time_str = match est {
                Some(e) if e.overrun_secs > 0 => ui::yellow(&format!(
                    "{} (+{} overrun)",
                    format_duration(e.elapsed_secs),
                    format_duration(e.overrun_secs)
                )),
                Some(e) => format!(
                    "{} / ~{} left",
                    format_duration(e.elapsed_secs),
                    format_duration(e.remaining_secs)
                ),
                None => String::new(),
            };
            let usage = match (t.cpu_pct, t.rss_mb) {
                (Some(c), Some(r)) => ui::dim(&format!("  {c:.0}% {:.0}M", r)),
                _ => String::new(),
            };
            let stall_tag = match &t.stall {
                Some(s) if s.stalled => {
                    let why = s.reason.as_deref().unwrap_or("stalled");
                    format!("  {}", ui::red(&format!("STALLED ({why})")))
                }
                _ => String::new(),
            };
            println!(
                "    {} {}  {}  {}  {}{}{}",
                ui::cyan(&format!("#{}", t.id)),
                cat_badge(&t.category),
                ui::bold(&truncate(&t.display_name(), 48)),
                time_str,
                ui::dim(&ui::display_path(&t.cwd)),
                usage,
                stall_tag,
            );
        }
    }

    if !queued.is_empty() {
        println!("  {}", ui::dim("Queued (scheduled order)"));
        for t in queued {
            let qest = host.queued_estimates.get(&t.id);
            let (pos, eta, extra) = match qest {
                Some(e) => {
                    let wait = format_eta_breakdown(
                        e.wait_secs,
                        e.active_remaining_secs,
                        e.queue_wait_secs,
                        e.paused_assumption,
                    );
                    let mut tags = Vec::new();
                    if e.backfilled {
                        tags.push("backfill".to_string());
                    }
                    if let Some(ref b) = e.blocked_by {
                        tags.push(b.clone());
                    }
                    let extra = if tags.is_empty() {
                        String::new()
                    } else {
                        ui::dim(&format!("  ({})", tags.join(", ")))
                    };
                    (format!("{}.", e.position), wait, extra)
                }
                None => ("-".to_string(), ui::dim("?"), String::new()),
            };
            println!(
                "    {} {} {} {}  {}  {}  {}{}",
                ui::dim(&format!("{pos:<3}")),
                ui::cyan(&format!("#{}", t.id)),
                cat_badge(&t.category),
                prio_badge(t.priority.0),
                truncate(&t.display_name(), 42),
                eta,
                ui::dim(&ui::display_path(&t.cwd)),
                extra,
            );
        }
    }
}

pub fn print_eta(eta: &EtaQueryResponse, cluster: &ClusterSnapshot) {
    println!(
        "{} {}",
        ui::bold("Directory:"),
        ui::dim(&ui::display_path(&eta.cwd))
    );

    if eta.matching_running.is_empty() && eta.matching_queued.is_empty() {
        println!("  {}", ui::dim("no running or queued tasks for this directory"));
    } else {
        for t in &eta.matching_running {
            println!(
                "  {} {}  {}  {}",
                ui::green("running"),
                ui::cyan(&format!("#{}", t.id)),
                cat_badge(&t.category),
                t.display_name()
            );
        }
        for row in &eta.matching_queued {
            let reason = row
                .blocked_by
                .as_deref()
                .map(|r| ui::dim(&format!(" ({r})")))
                .unwrap_or_default();
            let start_str = format_eta_breakdown(
                row.wait_secs,
                row.active_remaining_secs,
                row.queue_wait_secs,
                row.paused_assumption,
            );
            println!(
                "  {} {}  {} {}  starts {}  finishes in ~{}{}",
                ui::dim(&format!("#{} pos {}", row.task.id, row.position)),
                cat_badge(&row.task.category),
                prio_badge(row.task.priority.0),
                truncate(&row.task.display_name(), 40),
                start_str,
                format_duration(row.wait_secs + row.task.est_duration_secs),
                reason,
            );
        }
    }

    println!("\n{}", ui::bold("New task wait ETA:"));
    for host in &cluster.hosts {
        let name = host.label.as_deref().unwrap_or(&host.host);
        if !host.online {
            println!("  {:<16} {}", name, ui::dim("offline"));
            continue;
        }
        if host.pause.paused {
            println!("  {:<16} {}", name, ui::yellow("paused"));
            continue;
        }
        let cats = ["bench", "timing", "build", "test", "general"];
        let parts: Vec<String> = cats
            .iter()
            .map(|c| {
                let s = host.next_slot_eta.get(*c).copied().unwrap_or(0);
                let val = if s == 0 {
                    ui::green("free")
                } else {
                    ui::yellow(&format_duration_compact(s))
                };
                format!("{} {}", ui::dim(&format!("{c}:")), val)
            })
            .collect();
        println!("  {} {}", ui::bold(&format!("{name:<16}")), parts.join("   "));
    }
}

pub fn print_task_inspect(task: &Task) {
    println!(
        "{} {}  {}",
        ui::cyan(&format!("#{}", task.id)),
        cat_badge(&task.category),
        ui::bold(&task.display_name())
    );
    ui::detail("state", &state_badge(task.state));
    ui::detail("host", &task.host);
    if let Some(ref a) = task.agent {
        ui::detail("agent", a);
    }
    ui::detail("priority", &format!("{} ({})", task.priority.label(), task.priority.0));
    ui::detail("command", &task.command.join(" "));
    ui::detail("cwd", &ui::display_path(&task.cwd));
    if let Some(ref g) = task.git_root {
        ui::detail("repo", &ui::display_path(g));
    }
    if !task.resources.is_empty() {
        ui::detail("resources", &task.resources.join(", "));
    }
    if !task.after.is_empty() {
        let deps: Vec<String> = task.after.iter().map(|i| format!("#{i}")).collect();
        ui::detail("after", &deps.join(", "));
    }
    if let Some(ex) = task.exclusive_override {
        ui::detail("mode", if ex { "exclusive (--exclusive)" } else { "parallel (--parallel)" });
    }
    ui::detail(
        "est",
        &format!("{} ({:?})", format_duration(task.est_duration_secs), task.eta_source),
    );
    if task.cooldown_secs > 0 {
        ui::detail("cooldown", &format_duration(task.cooldown_secs));
    }
    if let Some(m) = task.max_duration_secs {
        let grace = match task.kill_after_secs {
            Some(u64::MAX) => "warn only".to_string(),
            Some(g) => format!("kill after +{}", format_duration(g)),
            None => format!("kill after +{}", format_duration((m / 2).max(60))),
        };
        ui::detail("max", &format!("{} ({grace})", format_duration(m)));
    }
    ui::detail("enqueued", &task.enqueued_at.to_rfc3339());
    if let Some(s) = task.started_at {
        ui::detail("started", &s.to_rfc3339());
    }
    if let Some(e) = task.ended_at {
        ui::detail("ended", &e.to_rfc3339());
    }
    if let (Some(s), Some(e)) = (task.started_at, task.ended_at) {
        let dur = (e - s).num_seconds().max(0) as u64;
        ui::detail("duration", &format_duration(dur));
    }
    if let Some(code) = task.exit_code {
        ui::detail("exit", &code.to_string());
    }
    if let Some(pid) = task.child_pid {
        ui::detail("pid", &pid.to_string());
    }
    if let Some(ref stall) = task.stall {
        if stall.stalled {
            ui::detail(
                "stall",
                &ui::red(stall.reason.as_deref().unwrap_or("stalled")),
            );
        }
    }
    if let Some(ref note) = task.status_note {
        ui::detail("note", note);
    }
    if let Some(ref log) = task.log_path {
        ui::detail("log", &ui::display_path(log));
    }
}

pub fn print_waybar(cluster: &ClusterSnapshot) {
    let Some(local) = cluster.hosts.first() else {
        return;
    };
    let text = if local.pause.paused {
        "atock paused".to_string()
    } else if local.headline_wait_secs == 0 {
        "atock free".to_string()
    } else {
        format!("atock {}", format_duration_compact(local.headline_wait_secs))
    };
    let class = if local.pause.paused {
        "paused"
    } else if local.running.iter().any(|t| t.stall.as_ref().is_some_and(|s| s.stalled)) {
        "stalled"
    } else if !local.running.is_empty() {
        "busy"
    } else {
        "free"
    };
    let mut lines = Vec::new();
    for h in &cluster.hosts {
        let name = h.label.as_deref().unwrap_or(&h.host);
        if !h.online {
            lines.push(format!("{name}: offline"));
            continue;
        }
        lines.push(format!(
            "{name}: {} running, {} queued (next {})",
            h.running.len(),
            h.queued.len(),
            format_duration_compact(h.headline_wait_secs)
        ));
        for t in &h.running {
            lines.push(format!("  ▶ #{} [{}] {}", t.id, t.category, t.display_name()));
        }
        for t in &h.queued {
            let wait = h
                .queued_estimates
                .get(&t.id)
                .map(|e| format_duration_compact(e.wait_secs))
                .unwrap_or_else(|| "?".to_string());
            lines.push(format!(
                "  · #{} [{} {}] {} ({})",
                t.id,
                t.category,
                t.priority.label(),
                t.display_name(),
                wait
            ));
        }
    }
    let payload = serde_json::json!({
        "text": text,
        "tooltip": lines.join("\n"),
        "class": class,
    });
    println!("{}", serde_json::to_string(&payload).unwrap_or_default());
}

fn format_eta_breakdown(
    wait_secs: u64,
    active_remaining_secs: u64,
    queue_wait_secs: u64,
    paused_assumption: bool,
) -> String {
    let prefix = if paused_assumption { "if resumed: " } else { "" };
    if wait_secs == 0 {
        return if paused_assumption {
            ui::yellow("if resumed: next")
        } else {
            ui::green("next")
        };
    }
    let breakdown = if active_remaining_secs > 0 && queue_wait_secs > 0 {
        format!(
            " {}",
            ui::dim(&format!(
                "[active {} + queue {}]",
                format_duration(active_remaining_secs),
                format_duration(queue_wait_secs)
            ))
        )
    } else if active_remaining_secs > 0 {
        format!(
            " {}",
            ui::dim(&format!("[active {}]", format_duration(active_remaining_secs)))
        )
    } else if queue_wait_secs > 0 {
        format!(
            " {}",
            ui::dim(&format!("[queue {}]", format_duration(queue_wait_secs)))
        )
    } else {
        String::new()
    };
    format!(
        "{}{}",
        ui::yellow(&format!("{prefix}in ~{}", format_duration(wait_secs))),
        breakdown
    )
}

fn cat_badge(cat: &str) -> String {
    match cat {
        "bench" => ui::magenta("bench"),
        "timing" => ui::yellow("timing"),
        "build" => ui::cyan("build"),
        "test" => ui::green("test"),
        "io" => ui::dim("io"),
        "light" => ui::dim("light"),
        other => ui::dim(other),
    }
}

fn prio_badge(p: u8) -> String {
    if p >= 85 {
        ui::red("urgent")
    } else if p >= 65 {
        ui::yellow("high")
    } else if p <= 15 {
        ui::dim("bg")
    } else if p <= 35 {
        ui::dim("low")
    } else {
        ui::dim("norm")
    }
}

fn state_badge(s: TaskState) -> String {
    match s {
        TaskState::Running => ui::cyan("running"),
        TaskState::Queued => ui::yellow("queued"),
        TaskState::Completed => ui::green("completed"),
        TaskState::Failed => ui::red("failed"),
        TaskState::Cancelled => ui::dim("cancelled"),
        TaskState::Interrupted => ui::yellow("interrupted"),
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{cut}…")
}
