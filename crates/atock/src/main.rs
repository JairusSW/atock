mod display;
mod exec;
mod ui;

use anyhow::{Context, Result, bail};
use atock_core::config::{Config, normalize_category};
use atock_core::model::{ClusterSnapshot, ExecutionMode, Priority, Task, TaskSpec};
use atock_core::protocol::{
    CancelRequest, EtaQueryResponse, PauseRequest, SetPriorityRequest, SubmitBgRequest,
    SubmitBgResponse,
};
use atock_core::{format_duration, parse_duration_secs};
use std::time::Duration;

const SUBCOMMANDS: &[&str] = &[
    "run", "status", "eta", "ls", "prio", "cancel", "inspect", "logs", "wait", "host", "help",
    "version",
];

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Pre-scan for `--json` before `--` so error output honors JSON mode immediately
    for arg in &args {
        if arg == "--" {
            break;
        }
        if arg == "--json" {
            ui::set_json_mode(true);
        }
    }

    if let Err(err) = dispatch(args).await {
        ui::op_error(&format!("{err:#}"), None);
    }
}

async fn dispatch(args: Vec<String>) -> Result<()> {
    if args.is_empty() {
        print_root_help();
        return Ok(());
    }

    let first = args[0].as_str();
    if first == "-h" || first == "--help" || first == "help" {
        if args.len() > 1 {
            print_subcommand_help(&args[1]);
        } else {
            print_root_help();
        }
        return Ok(());
    }
    if first == "-V" || first == "--version" || first == "version" {
        if ui::json_mode() {
            ui::print_json(&serde_json::json!({ "version": env!("CARGO_PKG_VERSION") }));
        } else {
            println!("atock {}", env!("CARGO_PKG_VERSION"));
        }
        return Ok(());
    }

    let cfg = Config::load()?;

    match first {
        "status" | "st" => cmd_status(&cfg, &args[1..]).await,
        "eta" => cmd_eta(&cfg, &args[1..]).await,
        "ls" | "list" => cmd_ls(&cfg, &args[1..]).await,
        "prio" | "priority" => cmd_prio(&cfg, &args[1..]).await,
        "cancel" | "rm" => cmd_cancel(&cfg, &args[1..]).await,
        "inspect" | "show" => cmd_inspect(&cfg, &args[1..]).await,
        "logs" | "log" => cmd_logs(&cfg, &args[1..]).await,
        "wait" => cmd_wait(&cfg, &args[1..]).await,
        "host" => cmd_host(&cfg, &args[1..]).await,
        "run" => cmd_run(&cfg, &args[1..]).await,
        _ => {
            // If first arg starts with '-' or is '--', or is a command to execute directly
            if !first.starts_with('-') && first != "--" {
                // Check if it looks like a mistyped subcommand ONLY when not an executable on PATH
                if !command_exists(first) {
                    if let Some(sugg) = ui::suggest_command(first, SUBCOMMANDS) {
                        ui::usage_error(
                            &format!("unknown command '{first}'"),
                            Some(&format!(
                                "did you mean `atock {sugg}`? Use `atock -- {first} ...` to run an external command"
                            )),
                        );
                    }
                }
            }
            cmd_run(&cfg, &args).await
        }
    }
}

fn command_exists(name: &str) -> bool {
    if name.contains('/') {
        return std::path::Path::new(name).exists();
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    false
}

async fn cmd_run(cfg: &Config, args: &[String]) -> Result<()> {
    let mut category = cfg.defaults.category.clone();
    let mut priority = Priority::parse(&cfg.defaults.priority).unwrap_or(Priority::NORMAL);
    let mut description: Option<String> = None;
    let mut eta_secs: Option<u64> = None;
    let mut cooldown_secs: Option<u64> = None;
    let mut stall_timeout_secs: Option<u64> = None;
    let mut resources: Vec<String> = Vec::new();
    let mut after: Vec<u64> = Vec::new();
    let mut background = false;
    let mut allow_nested = false;
    let mut quiet = false;
    let mut watch_stdin_eof = false;
    let mut on_host: Option<String> = None;
    let mut agent: Option<String> = None;

    let mut i = 0;
    let mut cmd_start = None;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            cmd_start = Some(i + 1);
            break;
        }
        if !a.starts_with('-') {
            cmd_start = Some(i);
            break;
        }
        match a {
            "-h" | "--help" => {
                print_root_help();
                return Ok(());
            }
            "-t" | "--type" | "--category" => {
                let v = next_val(args, &mut i, a)?;
                category = normalize_category(&v);
            }
            "-p" | "--priority" | "--prio" => {
                let v = next_val(args, &mut i, a)?;
                priority = Priority::parse(&v)?;
            }
            "-d" | "--desc" | "--description" => {
                description = Some(next_val(args, &mut i, a)?);
            }
            "-e" | "--eta" => {
                let v = next_val(args, &mut i, a)?;
                eta_secs = Some(parse_duration_secs(&v)?);
            }
            "-c" | "--cooldown" => {
                let v = next_val(args, &mut i, a)?;
                cooldown_secs = Some(parse_duration_secs(&v)?);
            }
            "--stall" => {
                let v = next_val(args, &mut i, a)?;
                stall_timeout_secs = Some(parse_duration_secs(&v)?);
            }
            "--no-stall" => {
                stall_timeout_secs = Some(0);
            }
            "-r" | "--resource" | "--lock" => {
                resources.push(next_val(args, &mut i, a)?);
            }
            "--after" => {
                let v = next_val(args, &mut i, a)?;
                for part in v.split(',') {
                    after.push(part.trim().parse::<u64>().with_context(|| format!("invalid task id '{part}'"))?);
                }
            }
            "--on" | "--host" => {
                on_host = Some(next_val(args, &mut i, a)?);
            }
            "--agent" => {
                agent = Some(next_val(args, &mut i, a)?);
            }
            "-bg" | "--bg" | "--detach" => {
                background = true;
            }
            "--allow-nested" => {
                allow_nested = true;
            }
            "-q" | "--quiet" => {
                quiet = true;
            }
            "--watch-stdin-eof" => {
                watch_stdin_eof = true;
            }
            "--json" => {
                ui::set_json_mode(true);
            }
            other => {
                ui::usage_error(
                    &format!("unknown flag '{other}'"),
                    Some("put `--` before your command if it takes its own flags"),
                );
            }
        }
        i += 1;
    }

    let command: Vec<String> = match cmd_start {
        Some(idx) if idx < args.len() => args[idx..].to_vec(),
        _ => {
            ui::usage_error(
                "missing command to execute",
                Some("example: atock -t bench -d \"my bench\" -- ./run.sh"),
            );
        }
    };

    let opts = exec::RunOptions {
        category,
        priority,
        description,
        eta_secs,
        cooldown_secs,
        stall_timeout_secs,
        resources,
        after,
        background,
        allow_nested,
        quiet,
        watch_stdin_eof,
        agent,
        command,
    };

    if opts.background {
        let cwd = std::env::current_dir()?.to_string_lossy().to_string();
        let git_root = exec::detect_git_root(&cwd);
        let spec = TaskSpec {
            command: opts.command,
            cwd,
            git_root,
            category: opts.category,
            priority: opts.priority,
            description: opts.description,
            eta_hint_secs: opts.eta_secs,
            cooldown_secs: opts.cooldown_secs,
            resources: opts.resources,
            after: opts.after,
            mode: ExecutionMode::DaemonBg,
            client_pid: None,
            stall_timeout_secs: opts.stall_timeout_secs,
            agent: exec::detect_agent(opts.agent),
            env: None,
        };
        let (base, auth) = resolve_host_api(cfg, on_host.as_deref())?;
        let client = http_client();
        let mut req = client.post(format!("{base}/v1/tasks")).json(&SubmitBgRequest { spec });
        if let Some(tok) = auth {
            req = req.bearer_auth(tok);
        }
        let resp: SubmitBgResponse = send_json(req).await?;
        if ui::json_mode() {
            ui::print_json(&resp);
        } else {
            println!(
                "{} queued {}  pos #{}  eta ~{}",
                ui::green("atock:"),
                ui::cyan(&format!("#{}", resp.task.id)),
                resp.position,
                format_duration(resp.wait_secs)
            );
        }
        return Ok(());
    }

    let code = if let Some(ref target) = on_host {
        if target != &cfg.host.name && target != "local" {
            exec::run_remote_foreground(cfg, target, opts).await?
        } else {
            exec::run_local_foreground(cfg, opts).await?
        }
    } else {
        exec::run_local_foreground(cfg, opts).await?
    };

    std::process::exit(code);
}

async fn cmd_status(cfg: &Config, args: &[String]) -> Result<()> {
    let mut local_only = false;
    let mut cwd_filter: Option<String> = None;
    let mut waybar = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("status");
                return Ok(());
            }
            "-l" | "--local" => local_only = true,
            "--cwd" => {
                let raw = next_val(args, &mut i, "--cwd")?;
                cwd_filter = Some(resolve_cwd_arg(&raw)?);
            }
            "--waybar" => waybar = true,
            "--json" => ui::set_json_mode(true),
            other => ui::usage_error(&format!("unknown flag '{other}'"), None),
        }
        i += 1;
    }

    let cluster = fetch_cluster(cfg).await?;
    if waybar {
        display::print_waybar(&cluster);
    } else if ui::json_mode() {
        ui::print_json(&cluster);
    } else {
        display::print_cluster_status(&cluster, local_only, cwd_filter.as_deref());
    }
    Ok(())
}

async fn cmd_ls(cfg: &Config, args: &[String]) -> Result<()> {
    cmd_status(cfg, args).await
}

async fn cmd_eta(cfg: &Config, args: &[String]) -> Result<()> {
    let mut cwd = std::env::current_dir()?.to_string_lossy().to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("eta");
                return Ok(());
            }
            "--cwd" => {
                let raw = next_val(args, &mut i, "--cwd")?;
                cwd = resolve_cwd_arg(&raw)?;
            }
            "--json" => ui::set_json_mode(true),
            other => ui::usage_error(&format!("unknown flag '{other}'"), None),
        }
        i += 1;
    }

    let client = http_client();
    let base = local_api_base(cfg);
    let eta: EtaQueryResponse = send_json(
        client
            .get(format!("{base}/v1/eta"))
            .query(&[("cwd", cwd.as_str())]),
    )
    .await?;
    let cluster = fetch_cluster(cfg).await?;

    if ui::json_mode() {
        ui::print_json(&serde_json::json!({
            "cwd": eta.cwd,
            "local": eta,
            "hosts": cluster.hosts.iter().map(|h| serde_json::json!({
                "host": h.host,
                "online": h.online,
                "paused": h.pause.paused,
                "headline_wait_secs": h.headline_wait_secs,
                "next_slot_eta": h.next_slot_eta,
            })).collect::<Vec<_>>()
        }));
    } else {
        display::print_eta(&eta, &cluster);
    }
    Ok(())
}

async fn cmd_prio(cfg: &Config, args: &[String]) -> Result<()> {
    let mut on_host: Option<String> = None;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("prio");
                return Ok(());
            }
            "--on" | "--host" => on_host = Some(next_val(args, &mut i, "--on")?),
            "--json" => ui::set_json_mode(true),
            a if a.starts_with('-') => ui::usage_error(&format!("unknown flag '{a}'"), None),
            a => pos.push(a.to_string()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        ui::usage_error("expected: atock prio <id> <priority>", None);
    }
    let id: u64 = pos[0].trim_start_matches('#').parse()?;
    let priority = Priority::parse(&pos[1])?;

    let (base, auth) = resolve_host_api(cfg, on_host.as_deref())?;
    let client = http_client();
    let mut req = client
        .post(format!("{base}/v1/tasks/{id}/priority"))
        .json(&SetPriorityRequest { priority });
    if let Some(tok) = auth {
        req = req.bearer_auth(tok);
    }
    let task: Task = send_json(req).await?;
    if ui::json_mode() {
        ui::print_json(&task);
    } else {
        println!(
            "{} updated {} priority -> {}",
            ui::green("atock:"),
            ui::cyan(&format!("#{id}")),
            ui::bold(&priority.label())
        );
    }
    Ok(())
}

async fn cmd_cancel(cfg: &Config, args: &[String]) -> Result<()> {
    let mut on_host: Option<String> = None;
    let mut force = false;
    let mut reason: Option<String> = None;
    let mut id_arg: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("cancel");
                return Ok(());
            }
            "-f" | "--force" => force = true,
            "-r" | "--reason" => reason = Some(next_val(args, &mut i, "--reason")?),
            "--on" | "--host" => on_host = Some(next_val(args, &mut i, "--on")?),
            "--json" => ui::set_json_mode(true),
            a if a.starts_with('-') => ui::usage_error(&format!("unknown flag '{a}'"), None),
            a => id_arg = Some(a.to_string()),
        }
        i += 1;
    }
    let Some(raw_id) = id_arg else {
        ui::usage_error("expected: atock cancel <id> [--force]", None);
    };
    let id: u64 = raw_id.trim_start_matches('#').parse()?;

    let (base, auth) = resolve_host_api(cfg, on_host.as_deref())?;
    let client = http_client();
    let mut req = client
        .post(format!("{base}/v1/tasks/{id}/cancel"))
        .json(&CancelRequest { force, reason });
    if let Some(tok) = auth {
        req = req.bearer_auth(tok);
    }
    let task: Task = send_json(req).await?;
    if ui::json_mode() {
        ui::print_json(&task);
    } else {
        println!(
            "{} cancelled {}",
            ui::green("atock:"),
            ui::cyan(&format!("#{id}"))
        );
    }
    Ok(())
}

async fn cmd_inspect(cfg: &Config, args: &[String]) -> Result<()> {
    let mut on_host: Option<String> = None;
    let mut id_arg: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("inspect");
                return Ok(());
            }
            "--on" | "--host" => on_host = Some(next_val(args, &mut i, "--on")?),
            "--json" => ui::set_json_mode(true),
            a if a.starts_with('-') => ui::usage_error(&format!("unknown flag '{a}'"), None),
            a => id_arg = Some(a.to_string()),
        }
        i += 1;
    }
    let Some(raw_id) = id_arg else {
        ui::usage_error("expected: atock inspect <id>", None);
    };
    let id: u64 = raw_id.trim_start_matches('#').parse()?;

    let (base, auth) = resolve_host_api(cfg, on_host.as_deref())?;
    let client = http_client();
    let mut req = client.get(format!("{base}/v1/tasks/{id}"));
    if let Some(tok) = auth {
        req = req.bearer_auth(tok);
    }
    let task: Task = send_json(req).await?;
    if ui::json_mode() {
        ui::print_json(&task);
    } else {
        display::print_task_inspect(&task);
    }
    Ok(())
}

async fn cmd_logs(cfg: &Config, args: &[String]) -> Result<()> {
    let mut on_host: Option<String> = None;
    let mut id_arg: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("logs");
                return Ok(());
            }
            "--on" | "--host" => on_host = Some(next_val(args, &mut i, "--on")?),
            a if a.starts_with('-') => ui::usage_error(&format!("unknown flag '{a}'"), None),
            a => id_arg = Some(a.to_string()),
        }
        i += 1;
    }
    let Some(raw_id) = id_arg else {
        ui::usage_error("expected: atock logs <id>", None);
    };
    let id: u64 = raw_id.trim_start_matches('#').parse()?;

    let (base, auth) = resolve_host_api(cfg, on_host.as_deref())?;
    let client = http_client();
    let mut req = client.get(format!("{base}/v1/tasks/{id}/logs"));
    if let Some(tok) = auth {
        req = req.bearer_auth(tok);
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        let txt = resp.text().await.unwrap_or_default();
        bail!("{txt}");
    }
    print!("{}", resp.text().await?);
    Ok(())
}

async fn cmd_wait(cfg: &Config, args: &[String]) -> Result<()> {
    let mut on_host: Option<String> = None;
    let mut id_arg: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_subcommand_help("wait");
                return Ok(());
            }
            "--on" | "--host" => on_host = Some(next_val(args, &mut i, "--on")?),
            "--json" => ui::set_json_mode(true),
            a if a.starts_with('-') => ui::usage_error(&format!("unknown flag '{a}'"), None),
            a => id_arg = Some(a.trim_start_matches('#').parse()?),
        }
        i += 1;
    }
    let Some(id) = id_arg else {
        ui::usage_error("expected: atock wait <id>", None);
    };
    let (base, auth) = resolve_host_api(cfg, on_host.as_deref())?;
    let client = http_client();
    loop {
        let mut req = client.get(format!("{base}/v1/tasks/{id}"));
        if let Some(ref tok) = auth {
            req = req.bearer_auth(tok);
        }
        let task: Task = send_json(req).await?;
        if task.state.is_terminal() {
            if ui::json_mode() {
                ui::print_json(&task);
            } else {
                println!(
                    "{} #{} finished ({:?}, exit {})",
                    ui::green("atock:"),
                    task.id,
                    task.state,
                    task.exit_code.unwrap_or(0)
                );
            }
            std::process::exit(task.exit_code.unwrap_or(0));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn cmd_host(cfg: &Config, args: &[String]) -> Result<()> {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_subcommand_help("host");
        return Ok(());
    }
    let action = args[0].as_str();
    let mut target: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-r" | "--reason" => reason = Some(next_val(args, &mut i, "--reason")?),
            "--json" => ui::set_json_mode(true),
            a if a.starts_with('-') => ui::usage_error(&format!("unknown flag '{a}'"), None),
            a => target = Some(a.to_string()),
        }
        i += 1;
    }

    let (base, auth) = resolve_host_api(cfg, target.as_deref())?;
    let client = http_client();

    match action {
        "pause" => {
            let mut req = client
                .post(format!("{base}/v1/host/pause"))
                .json(&PauseRequest { reason: reason.clone() });
            if let Some(tok) = auth {
                req = req.bearer_auth(tok);
            }
            let p: atock_core::model::PauseState = send_json(req).await?;
            if ui::json_mode() {
                ui::print_json(&p);
            } else {
                let host_label = target.as_deref().unwrap_or(&cfg.host.name);
                println!("{} paused {}", ui::yellow("atock:"), ui::bold(host_label));
            }
        }
        "resume" | "unpause" => {
            let mut req = client.post(format!("{base}/v1/host/resume"));
            if let Some(tok) = auth {
                req = req.bearer_auth(tok);
            }
            let p: atock_core::model::PauseState = send_json(req).await?;
            if ui::json_mode() {
                ui::print_json(&p);
            } else {
                let host_label = target.as_deref().unwrap_or(&cfg.host.name);
                println!("{} resumed {}", ui::green("atock:"), ui::bold(host_label));
            }
        }
        _ => ui::usage_error(
            &format!("unknown host subcommand '{action}'"),
            Some("use `atock host pause [host] [-r reason]` or `atock host resume [host]`"),
        ),
    }
    Ok(())
}

fn local_api_base(cfg: &Config) -> String {
    format!("http://{}", cfg.host.local_http)
}

fn resolve_host_api(cfg: &Config, host: Option<&str>) -> Result<(String, Option<String>)> {
    let Some(h) = host else {
        return Ok((local_api_base(cfg), None));
    };
    if h == "local" || h == cfg.host.name {
        return Ok((local_api_base(cfg), None));
    }
    let Some(peer) = cfg.peers.get(h) else {
        bail!("unknown host '{h}' (not configured in ~/.config/atock/config.toml)");
    };
    let Some(ref direct) = peer.direct else {
        bail!("host '{h}' has no direct URL configured for API control");
    };
    let token = cfg.load_or_create_token()?;
    Ok((direct.trim_end_matches('/').to_string(), Some(token)))
}

async fn fetch_cluster(cfg: &Config) -> Result<ClusterSnapshot> {
    let client = http_client();
    let base = local_api_base(cfg);
    send_json(client.get(format!("{base}/v1/cluster")))
        .await
        .context("failed connecting to local atockd (is `atockd` running?)")
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn send_json<T: serde::de::DeserializeOwned>(req: reqwest::RequestBuilder) -> Result<T> {
    let resp = req.send().await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        if let Ok(err) = serde_json::from_str::<atock_core::protocol::ApiError>(&text) {
            bail!("{}", err.message);
        }
        bail!("HTTP {}: {}", status.as_u16(), text.trim());
    }
    Ok(serde_json::from_str(&text)?)
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String> {
    if *i + 1 >= args.len() {
        ui::usage_error(&format!("flag '{flag}' requires a value"), None);
    }
    *i += 1;
    Ok(args[*i].clone())
}

fn resolve_cwd_arg(raw: &str) -> Result<String> {
    if raw == "." {
        return Ok(std::env::current_dir()?.to_string_lossy().to_string());
    }
    let p = std::path::Path::new(raw);
    if p.is_absolute() {
        Ok(raw.to_string())
    } else {
        Ok(std::env::current_dir()?.join(p).to_string_lossy().to_string())
    }
}

fn print_root_help() {
    println!(
        "{} atock {} {} {}",
        ui::bold("Usage:"),
        ui::dim("[command]"),
        ui::dim("[flags]"),
        ui::dim("-- <cmd> [args...]")
    );
    println!("\nMulti-device task queue, lock orchestrator, and ETA scheduler.\n");

    println!("{}", ui::bold("Commands:"));
    let cmds = [
        ("status", "[flags]", "show active & queued tasks across all devices"),
        ("eta", "[flags]", "show ETA for current directory and new tasks"),
        ("ls", "[flags]", "list tasks (filter with --cwd .)"),
        ("prio", "<id> <priority>", "change priority of a queued task"),
        ("cancel", "<id> [--force]", "cancel a queued (or running) task"),
        ("inspect", "<id>", "show full task details and stall status"),
        ("logs", "<id>", "print logs for a background (-bg) task"),
        ("wait", "<id>", "block until a task completes"),
        ("host", "<pause|resume> [host]", "pause or resume dispatching on a host"),
    ];
    for (name, arg, desc) in cmds {
        println!(
            "  {:<8}  {}  {}",
            name,
            ui::dim(&format!("{arg:<22}")),
            desc
        );
    }

    println!("\n{}", ui::bold("Run flags:"));
    let flags = [
        ("--type, -t <cat>", "category: bench, timing, build, test, io, general, light (default: general)"),
        ("--priority, -p <prio>", "priority: bg, low, normal, high, urgent, or 0-100 (default: normal)"),
        ("--desc, -d <text>", "short description shown in status and topbar"),
        ("--eta, -e <dur>", "expected duration hint (e.g. 30s, 5m; never kills on overrun)"),
        ("--cooldown, -c <dur>", "wait after prior tasks finish before starting (e.g. 5s)"),
        ("--stall <dur>", "mark stalled if no progress for duration (--no-stall to disable)"),
        ("--resource, -r <name>", "acquire a named project/resource lock (repeatable)"),
        ("--after <id[,id...]>", "wait until listed task IDs complete successfully"),
        ("--on <host>", "run on another configured device (e.g. remote, hub)"),
        ("--bg, -bg", "submit detached to daemon (view output via `atock logs`)"),
        ("--quiet, -q", "suppress waiting status line on stderr"),
        ("--json", "emit machine-readable JSON output (for agents/scripts)"),
        ("--help, -h", "show this help"),
    ];
    let width = flags.iter().map(|(l, _)| l.len()).max().unwrap_or(24);
    for (label, desc) in flags {
        let padded = format!("{label:<width$}");
        println!("  {}  {}", ui::dim_help_syntax(&padded), desc);
    }

    println!(
        "\n{}\n  atock -t bench -p high -d \"wago paired\" --cooldown 5s -- ./bench.sh\n  atock -t build -- cargo build --release\n  atock --on remote -t bench -d \"5950x\" -- ./bench.sh",
        ui::bold("Examples:")
    );
}

fn print_subcommand_help(sub: &str) {
    match sub {
        "status" | "ls" => {
            println!("{} atock {sub} {}", ui::bold("Usage:"), ui::dim("[flags]"));
            println!("\nShow running tasks, scheduled queue order, ETAs, and host status.\n");
            println!("{}", ui::bold("Flags:"));
            println!("  {}  show only this device", ui::dim_help_syntax("--local, -l        "));
            println!("  {}  filter tasks matching directory", ui::dim_help_syntax("--cwd <path>       "));
            println!("  {}  output JSON for Waybar/Polybar", ui::dim_help_syntax("--waybar           "));
            println!("  {}  output machine-readable JSON", ui::dim_help_syntax("--json             "));
        }
        "eta" => {
            println!("{} atock eta {}", ui::bold("Usage:"), ui::dim("[flags]"));
            println!("\nShow ETAs for tasks from the current directory and wait time for a new task.\n");
            println!("{}", ui::bold("Flags:"));
            println!("  {}  directory to inspect (default: .)", ui::dim_help_syntax("--cwd <path>       "));
            println!("  {}  output machine-readable JSON", ui::dim_help_syntax("--json             "));
        }
        "prio" => {
            println!("{} atock prio {} {} {}", ui::bold("Usage:"), ui::dim("<id>"), ui::dim("<priority>"), ui::dim("[--on <host>]"));
            println!("\nUpdate priority of a queued task without restarting it (bg|low|normal|high|urgent|0-100).");
        }
        "cancel" => {
            println!("{} atock cancel {} {}", ui::bold("Usage:"), ui::dim("<id>"), ui::dim("[--force] [--reason <text>] [--on <host>]"));
            println!("\nRemove a queued task, or send SIGTERM to a running task with --force.");
        }
        "host" => {
            println!("{} atock host {} {}", ui::bold("Usage:"), ui::dim("<pause|resume>"), ui::dim("[host] [-r <reason>]"));
            println!("\nPause or resume dispatching new queued tasks on a device without killing running jobs.");
        }
        _ => print_root_help(),
    }
}
