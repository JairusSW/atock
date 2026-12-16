use crate::ui;
use anyhow::{Context, Result, bail};
use atock_core::config::Config;
use atock_core::format_duration;
use atock_core::model::ClusterSnapshot;
use atock_core::protocol::CancelRequest;
use atock_core::watchdog::{
    PingTaskRequest, WatchdogCheckResponse, WatchdogLeaseRequest, WatchdogMemoryRequest,
    WatchdogNote, WatchdogNoteRequest, WatchdogState, WatchdogSuspect,
};
use chrono::Utc;
use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_MODEL: &str = "claude-sonnet-5-5-medium";
const LEASE_TTL_SECS: u64 = 720; // 12 minutes (refreshed every 5 minutes)

/// Deterministic priority order for leader election across the cluster.
/// Lower rank = higher priority.
fn leader_rank(host: &str) -> (u8, String) {
    match host {
        "mac" => (0, host.to_string()),
        "remote" => (1, host.to_string()),
        "hub" => (2, host.to_string()),
        _ => (10, host.to_string()),
    }
}

pub async fn cmd_watchdog(cfg: &Config, args: &[String]) -> Result<()> {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_watchdog_help();
        return Ok(());
    }
    match args[0].as_str() {
        "status" | "st" => cmd_status(cfg, &args[1..]).await,
        "check" => cmd_check(cfg, &args[1..]).await,
        "note" | "notes" => cmd_note(cfg, &args[1..]).await,
        "memory" | "mem" => cmd_memory(cfg, &args[1..]).await,
        "ping" => cmd_ping(cfg, &args[1..]).await,
        "tick" | "run" => cmd_tick(cfg, &args[1..]).await,
        other => {
            ui::usage_error(
                &format!("unknown watchdog subcommand '{other}'"),
                Some("try `atock watchdog status|check|tick|ping|note|memory`"),
            );
        }
    }
}

fn local_api_base(cfg: &Config) -> String {
    format!("http://{}", cfg.host.local_http)
}

fn http_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn cmd_status(cfg: &Config, _args: &[String]) -> Result<()> {
    let client = http_client(5);
    let state: WatchdogState = client
        .get(format!("{}/v1/watchdog/state", local_api_base(cfg)))
        .send()
        .await
        .context("failed connecting to local atockd")?
        .error_for_status()?
        .json()
        .await?;

    if ui::json_mode() {
        ui::print_json(&state);
        return Ok(());
    }

    println!("{}", ui::bold("atock watchdog"));
    let now = Utc::now();
    match &state.lease {
        Some(l) => {
            let rem = (l.expires_at - now).num_seconds();
            let status = if rem > 0 {
                ui::green(&format!("active (expires in {})", format_duration(rem as u64)))
            } else {
                ui::yellow(&format!("expired ({} ago)", format_duration((-rem) as u64)))
            };
            println!(
                "  leader: {}  mode: {}  {}",
                ui::cyan(&l.holder),
                l.mode,
                status
            );
        }
        None => println!("  leader: {}", ui::dim("none")),
    }

    let mem = state.active_memory();
    println!();
    println!("{} ({}):", ui::bold("Memory"), mem.len());
    if mem.is_empty() {
        println!("  {}", ui::dim("(none)"));
    } else {
        for m in mem {
            println!(
                "  {} {}  {}",
                ui::cyan(&m.key),
                ui::dim(&format!("[{}]", m.author_host)),
                m.text
            );
        }
    }

    println!();
    println!("{} ({}):", ui::bold("Recent Notes"), state.notes.len());
    if state.notes.is_empty() {
        println!("  {}", ui::dim("(none)"));
    } else {
        for n in state.notes.iter().take(15) {
            let age = (now - n.created_at).num_seconds().max(0) as u64;
            let target = match (&n.task_host, n.task_id) {
                (Some(h), Some(id)) => format!(" {h}#{id}"),
                (_, Some(id)) => format!(" #{id}"),
                _ => String::new(),
            };
            println!(
                "  {} [{}] {}{}: {}",
                ui::dim(&format!("{} ago", format_duration(age))),
                n.kind,
                n.host,
                target,
                n.text
            );
        }
    }
    Ok(())
}

async fn cmd_check(cfg: &Config, _args: &[String]) -> Result<()> {
    let client = http_client(10);
    let resp: WatchdogCheckResponse = client
        .get(format!("{}/v1/watchdog/check", local_api_base(cfg)))
        .send()
        .await
        .context("failed connecting to local atockd")?
        .error_for_status()?
        .json()
        .await?;

    if ui::json_mode() {
        ui::print_json(&resp);
        return Ok(());
    }

    println!(
        "{} checked [{}], {} running, {} suspect",
        ui::cyan("watchdog:"),
        resp.checked_hosts.join(", "),
        resp.total_running,
        resp.suspects.len()
    );
    for s in &resp.suspects {
        println!(
            "  {}#{}  {}  elapsed {}  cpu={:.0}%  reasons: {}",
            s.host,
            s.task_id,
            s.description,
            format_duration(s.elapsed_secs),
            s.cpu_pct.unwrap_or(0.0),
            s.reasons.join("; ")
        );
    }
    Ok(())
}

async fn cmd_note(cfg: &Config, args: &[String]) -> Result<()> {
    let mut task_id: Option<u64> = None;
    let mut task_host: Option<String> = None;
    let mut kind = "info".to_string();
    let mut fingerprint: Option<String> = None;
    let mut parts: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--task" | "-t" => {
                i += 1;
                task_id = Some(
                    args.get(i)
                        .context("missing value for --task")?
                        .parse()
                        .context("invalid task id")?,
                );
            }
            "--host" | "--on" => {
                i += 1;
                task_host = Some(args.get(i).context("missing value for --host")?.clone());
            }
            "--kind" | "-k" => {
                i += 1;
                kind = args.get(i).context("missing value for --kind")?.clone();
            }
            "--fingerprint" | "--fp" => {
                i += 1;
                fingerprint = Some(
                    args.get(i)
                        .context("missing value for --fingerprint")?
                        .clone(),
                );
            }
            "--json" => {}
            other => parts.push(other.to_string()),
        }
        i += 1;
    }

    let text = parts.join(" ").trim().to_string();
    if text.is_empty() {
        bail!("usage: atock watchdog note [--task <id>] [--host <host>] [--kind <kind>] <text>");
    }

    let req = WatchdogNoteRequest {
        host: cfg.host.name.clone(),
        task_id,
        task_host,
        kind,
        fingerprint,
        text,
    };
    let client = http_client(5);
    let state: WatchdogState = client
        .post(format!("{}/v1/watchdog/notes", local_api_base(cfg)))
        .json(&req)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    if ui::json_mode() {
        ui::print_json(&state);
    } else {
        println!(
            "{} recorded note ({} total)",
            ui::green("✓"),
            state.notes.len()
        );
    }
    Ok(())
}

async fn cmd_memory(cfg: &Config, args: &[String]) -> Result<()> {
    if args.is_empty() || args[0] == "list" || args[0] == "ls" {
        let client = http_client(5);
        let state: WatchdogState = client
            .get(format!("{}/v1/watchdog/state", local_api_base(cfg)))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let active: Vec<_> = state.active_memory();
        if ui::json_mode() {
            ui::print_json(&active);
        } else if active.is_empty() {
            println!("{}", ui::dim("(no watchdog memory entries)"));
        } else {
            for m in active {
                println!(
                    "  {} {}  {}",
                    ui::cyan(&m.key),
                    ui::dim(&format!("[{}]", m.author_host)),
                    m.text
                );
            }
        }
        return Ok(());
    }

    let client = http_client(5);
    match args[0].as_str() {
        "set" | "add" => {
            let key = args.get(1).context("usage: atock watchdog memory set <key> <text>")?;
            let text = args[2..].join(" ").trim().to_string();
            if text.is_empty() {
                bail!("usage: atock watchdog memory set <key> <text>");
            }
            let req = WatchdogMemoryRequest {
                key: key.clone(),
                author_host: cfg.host.name.clone(),
                text,
                delete: false,
            };
            let state: WatchdogState = client
                .post(format!("{}/v1/watchdog/memory", local_api_base(cfg)))
                .json(&req)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if ui::json_mode() {
                ui::print_json(&state);
            } else {
                println!("{} saved memory '{}'", ui::green("✓"), key);
            }
            Ok(())
        }
        "del" | "rm" | "delete" => {
            let key = args.get(1).context("usage: atock watchdog memory del <key>")?;
            let req = WatchdogMemoryRequest {
                key: key.clone(),
                author_host: cfg.host.name.clone(),
                text: String::new(),
                delete: true,
            };
            let state: WatchdogState = client
                .post(format!("{}/v1/watchdog/memory", local_api_base(cfg)))
                .json(&req)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if ui::json_mode() {
                ui::print_json(&state);
            } else {
                println!("{} deleted memory '{}'", ui::green("✓"), key);
            }
            Ok(())
        }
        other => bail!("unknown memory subcommand '{other}' (use list|set|del)"),
    }
}

async fn cmd_ping(cfg: &Config, args: &[String]) -> Result<()> {
    let mut host = cfg.host.name.clone();
    let mut task_id: Option<u64> = None;
    let mut wake_agent = false;
    let mut parts: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--on" | "--host" => {
                i += 1;
                host = args.get(i).context("missing value for --on")?.clone();
            }
            "--wake-agent" => wake_agent = true,
            "--json" => {}
            other => {
                if task_id.is_none() {
                    if let Ok(id) = other.trim_start_matches('#').parse::<u64>() {
                        task_id = Some(id);
                        i += 1;
                        continue;
                    }
                }
                parts.push(other.to_string());
            }
        }
        i += 1;
    }

    let id = task_id.context("usage: atock watchdog ping <id> [--on <host>] [--wake-agent] <message>")?;
    let message = parts.join(" ").trim().to_string();
    if message.is_empty() {
        bail!("usage: atock watchdog ping <id> [--on <host>] <message>");
    }

    let client = http_client(6);
    let url = format!("{}/v1/peers/{host}/tasks/{id}/ping", local_api_base(cfg));
    let task: atock_core::model::Task = client
        .post(&url)
        .json(&PingTaskRequest {
            message: message.clone(),
            from: Some(format!("watchdog@{}", cfg.host.name)),
        })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    // Optional best-effort wake for Antigravity conversation if on the local host and explicitly requested
    let mut woke_session = false;
    if wake_agent
        && host == cfg.host.name
        && task.agent.as_deref() == Some("antigravity")
    {
        if let Some(ref sid) = task.agent_session_id {
            if let Some(agy) = find_agy_bin() {
                let wake_msg = format!(
                    "[atock watchdog] Ping regarding your task #{id} ({}) on {host}: {message}",
                    task.display_name()
                );
                let _ = tokio::process::Command::new(agy)
                    .args([
                        "--resume",
                        sid,
                        "-p",
                        &wake_msg,
                        "--disable-slash-commands",
                        "--print-timeout",
                        "20s",
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                woke_session = true;
            }
        }
    }

    if ui::json_mode() {
        ui::print_json(&serde_json::json!({
            "ok": true,
            "host": host,
            "task_id": id,
            "woke_session": woke_session,
        }));
    } else {
        println!(
            "{} pinged {}#{} (stderr + log{})",
            ui::green("✓"),
            host,
            id,
            if woke_session { " + agent session" } else { "" }
        );
    }
    Ok(())
}

async fn cmd_tick(cfg: &Config, args: &[String]) -> Result<()> {
    let mut model = std::env::var("ATOCK_WATCHDOG_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());
    let mut force_leader = false;
    let mut dry_run = false;
    let mut fallback_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--model" | "-m" => {
                i += 1;
                model = args.get(i).context("missing value for --model")?.clone();
            }
            "--force-leader" => force_leader = true,
            "--dry-run" => dry_run = true,
            "--fallback-only" => fallback_only = true,
            "--json" => {}
            other => bail!("unknown flag '{other}' for `atock watchdog tick`"),
        }
        i += 1;
    }

    let client = http_client(10);
    let base = local_api_base(cfg);
    let local_host = cfg.host.name.clone();

    // 1. Fetch cluster snapshot + aggregated suspects (also syncs WatchdogState with online peers!)
    let cluster: ClusterSnapshot = client
        .get(format!("{base}/v1/cluster"))
        .send()
        .await
        .context("local atockd not reachable")?
        .error_for_status()?
        .json()
        .await?;

    let check: WatchdogCheckResponse = client
        .get(format!("{base}/v1/watchdog/check"))
        .send()
        .await
        .context("failed querying /v1/watchdog/check")?
        .error_for_status()?
        .json()
        .await?;

    // 2. Decentralized active-standby leader election
    let now = Utc::now();
    if !force_leader {
        if let Some(ref lease) = check.state.lease {
            let holder_online = cluster
                .hosts
                .iter()
                .any(|h| h.host == lease.holder && h.online);
            let unexpired = lease.expires_at > now;
            let holder_outranks_or_equal =
                leader_rank(&lease.holder) <= leader_rank(&local_host);

            if lease.holder != local_host && holder_online && unexpired && holder_outranks_or_equal
            {
                let rem = (lease.expires_at - now).num_seconds().max(0) as u64;
                if ui::json_mode() {
                    ui::print_json(&serde_json::json!({
                        "action": "standby",
                        "leader": lease.holder,
                        "lease_remaining_secs": rem,
                    }));
                } else {
                    println!(
                        "watchdog standby: leader '{}' active ({} left)",
                        lease.holder,
                        format_duration(rem)
                    );
                }
                return Ok(());
            }
        }
    }

    // Acquire/renew lease (force=true if we outrank the previous holder or user forced)
    let outranks_holder = check
        .state
        .lease
        .as_ref()
        .map(|l| leader_rank(&local_host) < leader_rank(&l.holder))
        .unwrap_or(true);

    if !dry_run {
        let _ = client
            .post(format!("{base}/v1/watchdog/lease"))
            .json(&WatchdogLeaseRequest {
                holder: local_host.clone(),
                ttl_secs: LEASE_TTL_SECS,
                mode: if fallback_only { "fallback" } else { "llm" }.to_string(),
                force: force_leader || outranks_holder,
            })
            .send()
            .await;
    }

    // 3. Free fast-path: if no suspects, exit immediately with 0 LLM tokens!
    if check.suspects.is_empty() {
        if ui::json_mode() {
            ui::print_json(&serde_json::json!({
                "action": "ok",
                "leader": local_host,
                "checked_hosts": check.checked_hosts,
                "total_running": check.total_running,
                "suspects": 0,
            }));
        } else {
            println!(
                "watchdog ok ({}): {} running across [{}], 0 suspects",
                local_host,
                check.total_running,
                check.checked_hosts.join(", ")
            );
        }
        return Ok(());
    }

    // 4. Try LLM triage via `agy` unless `--fallback-only`
    let llm_failure_reason: String = if !fallback_only {
        if let Some(agy_bin) = find_agy_bin() {
            let prompt = build_agent_prompt(&local_host, &check);
            if dry_run {
                println!("--- DRY RUN PROMPT ({} chars) ---\n{prompt}", prompt.len());
                return Ok(());
            }
            match run_agy_triage(&agy_bin, &model, &prompt).await {
                Ok(output) => {
                    if ui::json_mode() {
                        ui::print_json(&serde_json::json!({
                            "action": "llm_triage",
                            "leader": local_host,
                            "model": model,
                            "suspects": check.suspects.len(),
                            "output": output.trim(),
                        }));
                    } else {
                        println!("watchdog llm ({model}): {}", output.trim());
                    }
                    return Ok(());
                }
                Err(reason) => reason,
            }
        } else {
            "agy binary not found".to_string()
        }
    } else {
        "fallback-only mode".to_string()
    };

    // 5. Automatic fallback to less-strict deterministic algorithm
    let reason_str = llm_failure_reason;
    if !dry_run {
        let _ = client
            .post(format!("{base}/v1/watchdog/lease"))
            .json(&WatchdogLeaseRequest {
                holder: local_host.clone(),
                ttl_secs: LEASE_TTL_SECS,
                mode: "fallback".to_string(),
                force: true,
            })
            .send()
            .await;
    }

    let actions = run_deterministic_fallback(
        &client,
        &base,
        &local_host,
        &check.suspects,
        &check.state.notes,
        &reason_str,
        dry_run,
    )
    .await?;

    if ui::json_mode() {
        ui::print_json(&serde_json::json!({
            "action": "fallback",
            "leader": local_host,
            "reason": reason_str,
            "actions": actions,
        }));
    } else {
        println!(
            "watchdog fallback ({}): {} — {}",
            local_host,
            reason_str,
            if actions.is_empty() {
                "no kills warranted (below conservative threshold)".to_string()
            } else {
                actions.join("; ")
            }
        );
    }

    Ok(())
}

fn find_agy_bin() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join("agy");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [".local/bin/agy", "bin/agy"] {
            let p = home.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for abs in ["/usr/local/bin/agy", "/opt/homebrew/bin/agy"] {
        let p = PathBuf::from(abs);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

async fn run_agy_triage(agy_bin: &PathBuf, model: &str, prompt: &str) -> Result<String, String> {
    let out = tokio::process::Command::new(agy_bin)
        .args([
            "-p",
            prompt,
            "--model",
            model,
            "--dangerously-skip-permissions",
            "--disable-slash-commands",
            "--print-timeout",
            "180s",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("failed spawning agy: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let combined_lower = format!("{stdout}\n{stderr}").to_ascii_lowercase();

    // Detect quota / rate limit / auth failures even if exit code is non-zero or weird
    for needle in [
        "quota",
        "rate limit",
        "resource_exhausted",
        "429",
        "not logged in",
        "unauthenticated",
        "usage limit",
        "capacity",
    ] {
        if !out.status.success() && combined_lower.contains(needle) {
            return Err(format!("agy limit/auth ({needle})"));
        }
    }

    if !out.status.success() {
        let snippet = stderr.lines().next().unwrap_or("non-zero exit").trim();
        return Err(format!("agy exited {}: {snippet}", out.status));
    }

    Ok(stdout)
}

fn build_agent_prompt(local_host: &str, check: &WatchdogCheckResponse) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "You are the decentralized `atock` watchdog running on host `{local_host}`.\n\
         You have explicit user permission to inspect terminal logs, CPU/process-tree stats, ping running agents, and force-kill confirmed stalled/runaway tasks.\n\n\
         ## How to Diagnose (Use ALL Signals Together)\n\
         1. **Read the log tail carefully** to understand what the task is actually doing right now (e.g., compiling/linking, running benchmark iterations, downloading, waiting on a prompt, deadlocked, or stuck in an error loop).\n\
         2. **Cross-reference with process-tree CPU/RSS & host stats**: a wrapper (`bash`/`python3`) may show 0% CPU while a child (`rustc`, `lld`, `clang`, `wasmfyi`, `spidermonkey`) is actively burning CPU. If the process tree has real CPU activity (`tree CPU >= 5%`) or the log was written recently (`log_age` small) and matches normal work, it is **actively working — do NOT kill**.\n\
         3. **Dig deeper if ambiguous**: you may run `atock logs <id> [--on <host>]`, `atock inspect <id> [--on <host>]`, `ps`/`top -l 1` (or `ssh root@remote \"ps ...\"` for remote tasks) to verify whether CPU time or I/O is advancing.\n\n\
         ## Kill & Ping Policy\n\
         - **Leave alone** if logs + CPU/process stats show active forward progress (compiling, linking, benchmark iterations, test cases, downloads) unless past explicit `--max` + `--kill-after`.\n\
         - **Kill immediately** (1st check) if logs + process state clearly prove a hang: stuck interactive prompt (`[y/N]`, `Password:`, `Press enter`), stopped (`T`) process with no TTY owner, deadlock/infinite error loop, or explicit `--max` exceeded with zero progress.\n\
         - **2-check confirmation** for `>2σ` tasks that look quiet/ambiguous: on 1st check, ping the agent (`atock watchdog ping <id> --on <host> \"...\"`) and record a `watch` note with `--fingerprint <fp>`. On 2nd check (5m later), if log fingerprint is unchanged AND tree CPU is ~0%, force-kill it.\n\
         - **Always record** a brief note (`atock watchdog note --host <host> --task <id> --kind <watch|kill|ping> --fingerprint <fp> \"...\"`).\n\
         - **Update durable memory** (`atock watchdog memory set <key> \"...\"`) ONLY when you learn a reusable pattern (e.g. a specific build/benchmark that legitimately runs quiet for 10m+ while linking).\n\
         - **Commands you may run**:\n\
           - `atock logs <id> [--on <host>]` / `atock inspect <id> [--on <host>]`\n\
           - `atock watchdog ping <id> --on <host> \"<short warning>\"` (delivers live warning to the calling agent's stderr)\n\
           - `atock cancel <id> --force --reason \"watchdog: <short reason>\" [--on <host>]`\n\
           - `atock watchdog note --host <host> --task <id> --kind <watch|kill|ping> --fingerprint <fp> \"<note>\"`\n\
           - `atock watchdog memory set <key> \"<pattern>\"`\n\n"
    ));

    let mem = check.state.active_memory();
    if !mem.is_empty() {
        s.push_str("## Durable Memory (Learned Patterns)\n");
        for m in mem {
            s.push_str(&format!("- `{}`: {}\n", m.key, m.text));
        }
        s.push('\n');
    }

    if !check.state.notes.is_empty() {
        s.push_str("## Recent Shared Notes (newest first)\n");
        for n in check.state.notes.iter().take(15) {
            let target = match (&n.task_host, n.task_id) {
                (Some(h), Some(id)) => format!("{h}#{id}"),
                (_, Some(id)) => format!("#{id}"),
                _ => "-".to_string(),
            };
            let fp = n
                .fingerprint
                .as_deref()
                .map(|f| format!(" fp={f}"))
                .unwrap_or_default();
            s.push_str(&format!(
                "- [{}] {} {} ({}{}): {}\n",
                n.created_at.format("%H:%M:%S"),
                n.kind,
                target,
                n.host,
                fp,
                n.text
            ));
        }
        s.push('\n');
    }

    s.push_str("## Suspect Tasks Right Now\n");
    for sus in &check.suspects {
        let stats_str = match &sus.stats {
            Some(st) => format!(
                "n={}, mean={}, stddev={}, max_seen={}, 2σ={}",
                st.count,
                format_duration(st.mean_secs.round() as u64),
                format_duration(st.stddev_secs.round() as u64),
                format_duration(st.max_seen_secs),
                format_duration(st.threshold_2sigma_secs)
            ),
            None => "no history".to_string(),
        };
        let tree_str = match &sus.tree {
            Some(t) => {
                let procs = t
                    .top_procs
                    .iter()
                    .map(|p| format!("{}[pid={}, {}, {:.1}% CPU, {:.0}MB]", p.comm, p.pid, p.state, p.cpu_pct, p.rss_mb))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{} procs, total {:.1}% CPU, {:.0}MB RSS ({})",
                    t.process_count, t.total_cpu_pct, t.total_rss_mb, procs
                )
            }
            None => "unavailable".to_string(),
        };
        let host_vitals = format!(
            "host CPU {:.0}%, load1m {:.2}, RAM {}/{}MB",
            sus.host_cpu_pct.unwrap_or(0.0),
            sus.host_load_1m.unwrap_or(0.0),
            sus.host_mem_used_mb.unwrap_or(0),
            sus.host_mem_total_mb.unwrap_or(0),
        );
        let log_meta = format!(
            "{} bytes, last write {}",
            sus.log_size_bytes,
            sus.log_age_secs
                .map(|a| format!("{} ago", format_duration(a)))
                .unwrap_or_else(|| "unknown".to_string())
        );
        s.push_str(&format!(
            "### {}#{} — {}\n\
             - Command: `{}`\n\
             - CWD: `{}` | Category: `{}` | Agent: `{}`{}\n\
             - Elapsed: {} (est {}, max={}) | Direct CPU: {:.1}% | RSS: {:.0}MB | Stalled: {} (idle {}s) | Stopped(T): {}\n\
             - Process tree: {}\n\
             - Host vitals: {}\n\
             - History: {}\n\
             - Reasons: {}\n\
             - Log: {} | fingerprint: `{}`\n\
             - Log tail:\n```\n{}\n```\n\n",
            sus.host,
            sus.task_id,
            sus.description,
            sus.command.join(" "),
            sus.cwd,
            sus.category,
            sus.agent.as_deref().unwrap_or("unknown"),
            sus.agent_session_id
                .as_deref()
                .map(|sid| format!(" (session={sid})"))
                .unwrap_or_default(),
            format_duration(sus.elapsed_secs),
            format_duration(sus.est_duration_secs),
            sus.max_duration_secs
                .map(format_duration)
                .unwrap_or_else(|| "none".to_string()),
            sus.cpu_pct.unwrap_or(0.0),
            sus.rss_mb.unwrap_or(0.0),
            sus.stalled,
            sus.stall_idle_secs,
            sus.process_stopped,
            tree_str,
            host_vitals,
            stats_str,
            sus.reasons.join("; "),
            log_meta,
            sus.log_fingerprint,
            if sus.log_tail.is_empty() {
                "(no output captured)"
            } else {
                sus.log_tail.as_str()
            }
        ));
    }

    s.push_str("Inspect the suspects above, take any needed actions (ping / kill / note / memory), and finish with a 1-2 line summary.");
    s
}

/// Conservative deterministic fallback when `agy` is unavailable or out of quota.
/// Uses a stricter threshold (3σ / 15m floor + confirmed stall + 2 consecutive ticks)
/// so we don't false-kill legitimate slow runs without LLM inspection.
async fn run_deterministic_fallback(
    client: &reqwest::Client,
    base: &str,
    local_host: &str,
    suspects: &[WatchdogSuspect],
    notes: &[WatchdogNote],
    fallback_reason: &str,
    dry_run: bool,
) -> Result<Vec<String>> {
    let now = Utc::now();
    let mut actions = Vec::new();

    for sus in suspects {
        // Check if we already watched this task within the last 20 minutes
        let prior_watch = notes.iter().find(|n| {
            n.task_id == Some(sus.task_id)
                && n.task_host.as_deref() == Some(sus.host.as_str())
                && matches!(n.kind.as_str(), "fallback-watch" | "watch")
                && (now - n.created_at).num_seconds() <= 1200
        });

        // Case A: explicit --max + --kill-after exceeded
        if let (Some(max_s), Some(ka_s)) = (sus.max_duration_secs, sus.kill_after_secs) {
            if ka_s != u64::MAX && sus.elapsed_secs > max_s.saturating_add(ka_s) {
                let reason = format!(
                    "watchdog (fallback): exceeded --max ({}) + --kill-after ({})",
                    format_duration(max_s),
                    format_duration(ka_s)
                );
                if !dry_run {
                    force_kill_task(client, base, &sus.host, sus.task_id, &reason).await;
                    record_note(
                        client,
                        base,
                        local_host,
                        sus,
                        "fallback-kill",
                        &format!("{reason} [{fallback_reason}]"),
                    )
                    .await;
                }
                actions.push(format!("killed {}#{} (over --max+--kill-after)", sus.host, sus.task_id));
                continue;
            }
        }

        // Case B: Process stopped (T) across 2 consecutive ticks
        if sus.process_stopped {
            if prior_watch.is_some() {
                let reason = "watchdog (fallback): process remained stopped (T state) across 2 checks".to_string();
                if !dry_run {
                    force_kill_task(client, base, &sus.host, sus.task_id, &reason).await;
                    record_note(
                        client,
                        base,
                        local_host,
                        sus,
                        "fallback-kill",
                        &format!("{reason} [{fallback_reason}]"),
                    )
                    .await;
                }
                actions.push(format!("killed {}#{} (stopped T x2)", sus.host, sus.task_id));
            } else {
                let msg = "process appears stopped (T state); will force-kill on next check (~5m) if still stopped";
                if !dry_run {
                    ping_task_http(client, base, local_host, &sus.host, sus.task_id, msg).await;
                    record_note(
                        client,
                        base,
                        local_host,
                        sus,
                        "fallback-watch",
                        &format!("stopped (T) — pinged; will kill on next tick if unchanged [{fallback_reason}]"),
                    )
                    .await;
                }
                actions.push(format!("pinged {}#{} (stopped T)", sus.host, sus.task_id));
            }
            continue;
        }

        // Case C: Confirmed stall (zero CPU + zero log growth) past 3σ (min 15m) across 2 ticks
        let tree_cpu = sus.tree.as_ref().map(|t| t.total_cpu_pct).unwrap_or(0.0);
        let strict_threshold = match &sus.stats {
            Some(st) if st.count >= 3 => st.threshold_3sigma_secs,
            _ => (sus.est_duration_secs.saturating_mul(4)).max(1800),
        };
        if sus.stalled && tree_cpu < 5.0 && sus.elapsed_secs > strict_threshold {
            let same_fp = prior_watch
                .and_then(|n| n.fingerprint.as_deref())
                .map(|fp| fp == sus.log_fingerprint)
                .unwrap_or(false);
            if same_fp {
                let reason = format!(
                    "watchdog (fallback): stalled past 3σ ({} > {}) with zero log progress across 2 checks",
                    format_duration(sus.elapsed_secs),
                    format_duration(strict_threshold)
                );
                if !dry_run {
                    force_kill_task(client, base, &sus.host, sus.task_id, &reason).await;
                    record_note(
                        client,
                        base,
                        local_host,
                        sus,
                        "fallback-kill",
                        &format!("{reason} [{fallback_reason}]"),
                    )
                    .await;
                }
                actions.push(format!("killed {}#{} (stalled >3σ x2)", sus.host, sus.task_id));
            } else {
                let msg = format!(
                    "task stalled past 3σ ({} > {}); will force-kill on next check (~5m) if no output",
                    format_duration(sus.elapsed_secs),
                    format_duration(strict_threshold)
                );
                if !dry_run {
                    ping_task_http(client, base, local_host, &sus.host, sus.task_id, &msg).await;
                    record_note(
                        client,
                        base,
                        local_host,
                        sus,
                        "fallback-watch",
                        &format!("stalled >3σ ({}) — pinged; watching fingerprint", format_duration(sus.elapsed_secs)),
                    )
                    .await;
                }
                actions.push(format!("pinged {}#{} (stalled >3σ)", sus.host, sus.task_id));
            }
        }
    }

    Ok(actions)
}

async fn force_kill_task(
    client: &reqwest::Client,
    base: &str,
    host: &str,
    task_id: u64,
    reason: &str,
) {
    let url = format!("{base}/v1/peers/{host}/tasks/{task_id}/cancel");
    let _ = client
        .post(&url)
        .json(&CancelRequest {
            force: true,
            reason: Some(reason.to_string()),
        })
        .send()
        .await;
}

async fn ping_task_http(
    client: &reqwest::Client,
    base: &str,
    local_host: &str,
    host: &str,
    task_id: u64,
    msg: &str,
) {
    let url = format!("{base}/v1/peers/{host}/tasks/{task_id}/ping");
    let _ = client
        .post(&url)
        .json(&PingTaskRequest {
            message: msg.to_string(),
            from: Some(format!("watchdog@{local_host}")),
        })
        .send()
        .await;
}

async fn record_note(
    client: &reqwest::Client,
    base: &str,
    local_host: &str,
    sus: &WatchdogSuspect,
    kind: &str,
    text: &str,
) {
    let _ = client
        .post(format!("{base}/v1/watchdog/notes"))
        .json(&WatchdogNoteRequest {
            host: local_host.to_string(),
            task_id: Some(sus.task_id),
            task_host: Some(sus.host.clone()),
            kind: kind.to_string(),
            fingerprint: Some(sus.log_fingerprint.clone()),
            text: text.to_string(),
        })
        .send()
        .await;
}

fn print_watchdog_help() {
    println!(
        "{}\n\n\
         Usage:\n\
         \x20 atock watchdog status [--json]                  Show leader lease, memory & recent notes\n\
         \x20 atock watchdog check [--json]                   Run free 2σ/stall pre-check across cluster\n\
         \x20 atock watchdog tick [--model <id>] [--dry-run]  Run one decentralized watchdog tick\n\
         \x20 atock watchdog ping <id> [--on <host>] <msg>    Ping running task's agent via live stderr + log\n\
         \x20 atock watchdog note [--task <id>] [--host <h>] <text>\n\
         \x20 atock watchdog memory list | set <key> <text> | del <key>\n",
        ui::bold("atock watchdog — decentralized stall & anomaly monitor")
    );
}
