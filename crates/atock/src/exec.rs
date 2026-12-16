use crate::ui;
use anyhow::{Context, Result, bail};
use atock_core::config::Config;
use atock_core::format_duration;
use atock_core::model::{ExecutionMode, Priority, TaskSpec};
use atock_core::protocol::{ClientExecMsg, DaemonExecMsg};
use std::io::{IsTerminal, Write};
use std::process::Command as StdCommand;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

pub struct RunOptions {
    pub category: String,
    pub priority: Priority,
    pub description: Option<String>,
    pub eta_secs: Option<u64>,
    pub cooldown_secs: Option<u64>,
    pub stall_timeout_secs: Option<u64>,
    pub max_duration_secs: Option<u64>,
    pub kill_after_secs: Option<u64>,
    pub resources: Vec<String>,
    pub after: Vec<u64>,
    pub before: Vec<u64>,
    pub exclusive_override: Option<bool>,
    pub background: bool,
    pub allow_nested: bool,
    pub quiet: bool,
    pub watch_stdin_eof: bool,
    pub agent: Option<String>,
    pub agent_session_id: Option<String>,
    pub command: Vec<String>,
}

/// Detect the calling agent's conversation/session ID if exposed in the environment.
pub fn detect_agent_session_id(explicit: Option<String>) -> Option<String> {
    if let Some(s) = explicit {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    for var in [
        "ATOCK_SESSION_ID",
        "LC_ATOCK_SESSION_ID",
        "ANTIGRAVITY_CONVERSATION_ID",
        "CLAUDE_SESSION_ID",
        "CODEX_THREAD_ID",
    ] {
        if let Ok(v) = std::env::var(var) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

/// Detect which AI agent (if any) spawned this CLI call via env vars or ancestor process tree.
pub fn detect_agent(explicit: Option<String>) -> Option<String> {
    if let Some(a) = explicit {
        let trimmed = a.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    for var in ["ATOCK_AGENT", "LC_ATOCK_AGENT"] {
        if let Ok(a) = std::env::var(var) {
            let trimmed = a.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }

    // 1. Fast env-var check
    for (k, _) in std::env::vars() {
        let ku = k.to_ascii_uppercase();
        if ku.starts_with("ANTIGRAVITY_") {
            return Some("antigravity".to_string());
        }
        if ku == "CLAUDECODE" || ku.starts_with("CLAUDE_CODE_") {
            return Some("claude-code".to_string());
        }
        if ku.starts_with("CODEX_") || ku.starts_with("OPENAI_CODEX") {
            return Some("codex".to_string());
        }
        if ku.starts_with("OPENCODE_") || ku == "OPENCODE" {
            return Some("opencode".to_string());
        }
        if ku.starts_with("GEMINI_CLI") || ku == "GEMINI_SESSION_ID" {
            return Some("gemini".to_string());
        }
        if ku.starts_with("CURSOR_") && ku != "CURSOR_SHAPE" {
            return Some("cursor".to_string());
        }
        if ku.starts_with("WINDSURF_") {
            return Some("windsurf".to_string());
        }
        if ku.starts_with("AMP_") {
            return Some("amp".to_string());
        }
        if ku.starts_with("CLINE_") {
            return Some("cline".to_string());
        }
        if ku.starts_with("GOOSE_") {
            return Some("goose".to_string());
        }
        if ku.starts_with("KIRO_") {
            return Some("kiro".to_string());
        }
        if ku.starts_with("REPLIT_") || ku == "REPL_ID" {
            return Some("replit".to_string());
        }
        if ku.starts_with("GITHUB_COPILOT") || ku.starts_with("COPILOT_") {
            return Some("copilot".to_string());
        }
    }

    // 2. Fallback: walk up parent process chain (up to 8 hops)
    detect_agent_from_ancestors()
}

fn match_agent_name(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for (needle, name) in [
        ("antigravity", "antigravity"),
        ("claude-code", "claude-code"),
        ("claude", "claude"),
        ("codex", "codex"),
        ("opencode", "opencode"),
        ("gemini", "gemini"),
        ("cursor", "cursor"),
        ("windsurf", "windsurf"),
        ("copilot", "copilot"),
        ("cline", "cline"),
        ("roo-code", "roo-code"),
        ("kilo-code", "kilo-code"),
        ("openhands", "openhands"),
        ("devin", "devin"),
        ("goose", "goose"),
        ("junie", "junie"),
        ("kiro", "kiro"),
        ("kimi", "kimi"),
        ("qwen", "qwen"),
        ("replit", "replit"),
        ("trae", "trae"),
        ("amp", "amp"),
    ] {
        if lower.contains(needle) {
            return Some(name);
        }
    }
    None
}

fn detect_agent_from_ancestors() -> Option<String> {
    let mut pid = unsafe { libc::getppid() } as u32;
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        let Some((ppid, info)) = read_parent_info(pid) else {
            break;
        };
        if let Some(found) = match_agent_name(&info) {
            return Some(found.to_string());
        }
        if ppid == pid {
            break;
        }
        pid = ppid;
    }
    None
}

#[cfg(target_os = "linux")]
fn read_parent_info(pid: u32) -> Option<(u32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (before, after) = stat.rsplit_once(')')?;
    let ppid: u32 = after.split_whitespace().nth(1)?.parse().ok()?;
    let cmdline = std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
        .unwrap_or_default()
        .replace('\0', " ");
    Some((ppid, format!("{before} {cmdline}")))
}

#[cfg(target_os = "macos")]
fn read_parent_info(pid: u32) -> Option<(u32, String)> {
    let out = StdCommand::new("ps")
        .args(["-p", &pid.to_string(), "-o", "ppid=,comm=,args="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let trimmed = line.trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let ppid: u32 = parts.next()?.trim().parse().ok()?;
    let rest = parts.next().unwrap_or("").trim().to_string();
    Some((ppid, rest))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_parent_info(_pid: u32) -> Option<(u32, String)> {
    None
}

pub fn detect_git_root(cwd: &str) -> Option<String> {
    let out = StdCommand::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Foreground local execution via Unix socket: preserves 100% raw stdio/TTY/signals/exit-code.
pub async fn run_local_foreground(cfg: &Config, opts: RunOptions) -> Result<i32> {
    // Recursive lock guard (prevents nested `atock` self-deadlock)
    if !opts.allow_nested {
        if let Ok(existing_id) = std::env::var("ATOCK_TASK_ID") {
            if !existing_id.is_empty() {
                bail!(
                    "already inside atock task #{existing_id}; wrap only the outermost command (or pass --allow-nested)"
                );
            }
        }
    }

    let cwd = std::env::current_dir()?
        .to_string_lossy()
        .to_string();
    let git_root = detect_git_root(&cwd);

    let spec = TaskSpec {
        command: opts.command.clone(),
        cwd,
        git_root,
        category: opts.category,
        priority: opts.priority,
        description: opts.description,
        eta_hint_secs: opts.eta_secs,
        cooldown_secs: opts.cooldown_secs,
        resources: opts.resources,
        after: opts.after,
        before: opts.before,
        exclusive_override: opts.exclusive_override,
        mode: ExecutionMode::ClientExec,
        client_pid: Some(std::process::id()),
        stall_timeout_secs: opts.stall_timeout_secs,
        max_duration_secs: opts.max_duration_secs,
        kill_after_secs: opts.kill_after_secs,
        agent: detect_agent(opts.agent),
        agent_session_id: detect_agent_session_id(opts.agent_session_id),
        env: None,
    };

    let stream = UnixStream::connect(&cfg.host.socket_path)
        .await
        .with_context(|| {
            format!(
                "cannot connect to atockd at {} (is atockd running?)",
                cfg.host.socket_path.display()
            )
        })?;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    send_msg(&mut write_half, &ClientExecMsg::Enqueue { spec }).await?;

    let is_tty = std::io::stderr().is_terminal();
    let mut task_id: u64 = 0;
    let token: String;
    let grant_log_path: Option<String>;
    let mut showed_wait_line = false;
    let mut last_wait_print: Option<(std::time::Instant, usize, u64, Option<String>)> = None;

    // Optional stdin-EOF disconnect monitor (used by non-TTY `--on <host>` so killing local client
    // immediately cancels or terminates the remote task even on SIGKILL).
    let (eof_tx, mut eof_rx) = tokio::sync::oneshot::channel::<()>();
    if opts.watch_stdin_eof {
        tokio::spawn(async move {
            let mut stdin = tokio::io::stdin();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf).await {
                    Ok(0) | Err(_) => {
                        let _ = eof_tx.send(());
                        break;
                    }
                    Ok(_) => {}
                }
            }
        });
    } else {
        drop(eof_tx);
    }

    // Wait for GRANT (handling Ctrl-C / SIGTERM / parent EOF cleanly while queued)
    let mut line = String::new();
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut eof_closed = !opts.watch_stdin_eof;

    loop {
        line.clear();
        tokio::select! {
            _ = &mut eof_rx, if !eof_closed => {
                if showed_wait_line && is_tty {
                    eprint!("\r\x1b[2K");
                    let _ = std::io::stderr().flush();
                }
                if task_id > 0 {
                    let _ = send_msg(&mut write_half, &ClientExecMsg::CancelSelf { task_id }).await;
                }
                return Ok(129);
            }
            _ = sigint.recv() => {
                if showed_wait_line && is_tty {
                    eprint!("\r\x1b[2K");
                    let _ = std::io::stderr().flush();
                }
                if task_id > 0 {
                    let _ = send_msg(&mut write_half, &ClientExecMsg::CancelSelf { task_id }).await;
                }
                return Ok(130);
            }
            _ = sigterm.recv() => {
                if showed_wait_line && is_tty {
                    eprint!("\r\x1b[2K");
                    let _ = std::io::stderr().flush();
                }
                if task_id > 0 {
                    let _ = send_msg(&mut write_half, &ClientExecMsg::CancelSelf { task_id }).await;
                }
                return Ok(143);
            }
            res = reader.read_line(&mut line) => {
                let n = res?;
                if n == 0 {
                    bail!("atockd closed connection while waiting in queue");
                }
                let msg: DaemonExecMsg = serde_json::from_str(line.trim())?;
                match msg {
                    DaemonExecMsg::Queued {
                        task_id: id,
                        position,
                        wait_secs,
                        blocked_by,
                        ..
                    } => {
                        task_id = id;
                        if !opts.quiet && (wait_secs > 0 || blocked_by.is_some()) {
                            print_wait_status(id, position, wait_secs, blocked_by.as_deref(), is_tty);
                            last_wait_print = Some((
                                std::time::Instant::now(),
                                position,
                                wait_secs,
                                blocked_by,
                            ));
                            showed_wait_line = true;
                        }
                    }
                    DaemonExecMsg::QueueUpdate {
                        task_id: id,
                        position,
                        wait_secs,
                        blocked_by,
                    } => {
                        if !opts.quiet && (showed_wait_line || wait_secs > 0 || blocked_by.is_some()) {
                            let should_print = match &last_wait_print {
                                None => true,
                                Some((ts, prev_pos, prev_wait, prev_block)) => {
                                    let elapsed = ts.elapsed();
                                    let pos_or_reason_changed =
                                        *prev_pos != position || prev_block != &blocked_by;
                                    if is_tty {
                                        pos_or_reason_changed || elapsed >= Duration::from_secs(1)
                                    } else {
                                        // Non-TTY (agents/pipes): rate-limit repeated queue lines!
                                        // Only emit if position/reason changed (at most every 5s)
                                        // or >= 30s passed with a meaningful (>= 15s) ETA shift.
                                        (pos_or_reason_changed && elapsed >= Duration::from_secs(5))
                                            || (elapsed >= Duration::from_secs(30)
                                                && prev_wait.abs_diff(wait_secs) >= 15)
                                    }
                                }
                            };
                            if should_print {
                                print_wait_status(
                                    id,
                                    position,
                                    wait_secs,
                                    blocked_by.as_deref(),
                                    is_tty,
                                );
                                last_wait_print = Some((
                                    std::time::Instant::now(),
                                    position,
                                    wait_secs,
                                    blocked_by,
                                ));
                                showed_wait_line = true;
                            }
                        }
                    }
                    DaemonExecMsg::Grant {
                        task_id: id,
                        token: tok,
                        log_path,
                    } => {
                        task_id = id;
                        token = tok;
                        grant_log_path = log_path;
                        if showed_wait_line && is_tty {
                            eprint!("\r\x1b[2K");
                            let _ = std::io::stderr().flush();
                        }
                        break;
                    }
                    DaemonExecMsg::Warning { message, .. } => {
                        eprintln!("{} {}", ui::err_yellow("atock warning:"), message);
                    }
                    DaemonExecMsg::Cancelled { reason, .. } => {
                        if showed_wait_line && is_tty {
                            eprint!("\r\x1b[2K");
                        }
                        bail!("task cancelled: {reason}");
                    }
                    DaemonExecMsg::Error { message, .. } => {
                        bail!("{message}");
                    }
                }
            }
        }
    }

    // Spawn the real command directly with inherited raw stdin/stdout/stderr!
    let Some((prog, args)) = opts.command.split_first() else {
        bail!("empty command");
    };

    let is_any_tty = !opts.watch_stdin_eof
        && (std::io::stdin().is_terminal()
            || std::io::stdout().is_terminal()
            || std::io::stderr().is_terminal());
    let isolate_pgid = !is_any_tty;

    // Always tee stdout + stderr to `grant_log_path` when provided so `atock logs <id>`
    // and AtockBar's read-only View Output work for every task (including PTY-run agent tasks!).
    let tee_log = grant_log_path.is_some();

    let mut cmd = tokio::process::Command::new(prog);
    cmd.args(args)
        .env("ATOCK_TASK_ID", task_id.to_string())
        .env("ATOCK_TOKEN", &token);

    if tee_log {
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
    } else {
        cmd.stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit());
    }

    // For non-interactive remote tasks (`--watch-stdin-eof`), wire child stdin to /dev/null
    // and disable git terminal prompts so prompts never trigger SIGTTIN (stopped/T).
    if opts.watch_stdin_eof {
        cmd.stdin(std::process::Stdio::null())
            .env("GIT_TERMINAL_PROMPT", "0");
    } else {
        cmd.stdin(std::process::Stdio::inherit());
    }

    #[cfg(unix)]
    if isolate_pgid {
        unsafe {
            cmd.pre_exec(|| {
                // Only create a dedicated process group when no controlling TTY is attached;
                // otherwise moving the child out of the foreground TTY pgrp triggers SIGTTIN/SIGTTOU.
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = send_msg(
                &mut write_half,
                &ClientExecMsg::Finished {
                    task_id,
                    exit_code: 127,
                },
            )
            .await;
            bail!("failed to spawn '{}': {e}", prog);
        }
    };

    let child_pid = child.id().unwrap_or(0);
    let child_pgid = if isolate_pgid { child_pid } else { 0 };

    // Spawn lightweight stdout/stderr tee tasks when log capture is active.
    // Preserves separate stdout and stderr for the caller while recording a single combined read-only log.
    let mut tee_handles = Vec::new();
    if tee_log {
        if let Some(ref lp) = grant_log_path {
            let base_path = std::path::Path::new(lp);
            if let Some(parent) = base_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(combined_file) = std::fs::File::create(lp) {
                let shared_combined = Arc::new(std::sync::Mutex::new(combined_file));
                if let Some(mut out) = child.stdout.take() {
                    let combined = Arc::clone(&shared_combined);
                    tee_handles.push(tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        let mut real_out = tokio::io::stdout();
                        while let Ok(n) = out.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            let _ = real_out.write_all(&buf[..n]).await;
                            let _ = real_out.flush().await;
                            if let Ok(mut guard) = combined.lock() {
                                let _ = std::io::Write::write_all(&mut *guard, &buf[..n]);
                            }
                        }
                    }));
                }
                if let Some(mut err) = child.stderr.take() {
                    let combined = Arc::clone(&shared_combined);
                    tee_handles.push(tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        let mut real_err = tokio::io::stderr();
                        while let Ok(n) = err.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            let _ = real_err.write_all(&buf[..n]).await;
                            let _ = real_err.flush().await;
                            if let Ok(mut guard) = combined.lock() {
                                let _ = std::io::Write::write_all(&mut *guard, &buf[..n]);
                            }
                        }
                    }));
                }
            }
        }
    }
    let _ = send_msg(
        &mut write_half,
        &ClientExecMsg::Started {
            task_id,
            child_pid,
            child_pgid,
            child_start_time: None,
        },
    )
    .await;

    // Wait for child while forwarding SIGINT/SIGTERM/SIGHUP & sending lightweight heartbeats
    let last_sig = Arc::new(AtomicI32::new(0));
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    let mut hb_interval = tokio::time::interval(Duration::from_secs(10));
    hb_interval.tick().await; // skip immediate tick

    // Keep reading daemon messages (e.g. --max / stall warnings) while child runs
    let mut daemon_line = String::new();
    let exit_code = loop {
        daemon_line.clear();
        tokio::select! {
            res = reader.read_line(&mut daemon_line) => {
                if let Ok(n) = res {
                    if n > 0 {
                        match serde_json::from_str::<DaemonExecMsg>(daemon_line.trim()) {
                            Ok(DaemonExecMsg::Warning { message, .. }) => {
                                eprintln!("{} {}", ui::err_yellow("atock warning:"), message);
                            }
                            Ok(DaemonExecMsg::Cancelled { reason, .. }) => {
                                eprintln!("{} {}", ui::err_red("atock cancelled:"), reason);
                            }
                            _ => {}
                        }
                    }
                }
            }
            status = child.wait() => {
                let code = match status {
                    Ok(s) => {
                        #[cfg(unix)]
                        {
                            use std::os::unix::process::ExitStatusExt;
                            s.code().unwrap_or_else(|| {
                                s.signal().map(|sig| 128 + sig).unwrap_or(1)
                            })
                        }
                        #[cfg(not(unix))]
                        {
                            s.code().unwrap_or(1)
                        }
                    }
                    Err(_) => 1,
                };
                break code;
            }
            _ = &mut eof_rx, if !eof_closed => {
                eof_closed = true;
                // Remote caller disconnected: wake any stopped child and terminate cleanly, escalating to SIGKILL.
                forward_signal(child_pid, child_pgid, libc::SIGCONT);
                forward_signal(child_pid, child_pgid, libc::SIGTERM);
                let p = child_pid;
                let g = child_pgid;
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    forward_signal(p, g, libc::SIGCONT);
                    forward_signal(p, g, libc::SIGKILL);
                });
            }
            _ = hb_interval.tick() => {
                let _ = send_msg(&mut write_half, &ClientExecMsg::Heartbeat {
                    task_id,
                    last_io_secs_ago: None,
                }).await;
            }
            _ = sigint.recv() => {
                last_sig.store(libc::SIGINT, Ordering::Relaxed);
                forward_signal(child_pid, child_pgid, libc::SIGINT);
            }
            _ = sigterm.recv() => {
                last_sig.store(libc::SIGTERM, Ordering::Relaxed);
                forward_signal(child_pid, child_pgid, libc::SIGTERM);
            }
            _ = sighup.recv() => {
                last_sig.store(libc::SIGHUP, Ordering::Relaxed);
                forward_signal(child_pid, child_pgid, libc::SIGHUP);
            }
        }
    };

    for h in tee_handles {
        let _ = h.await;
    }

    let _ = send_msg(
        &mut write_half,
        &ClientExecMsg::Finished { task_id, exit_code },
    )
    .await;

    Ok(exit_code)
}

/// Remote foreground execution via `ssh` -> remote `atock`: gives full native remote stdio/TTY & Ctrl-C.
pub async fn run_remote_foreground(cfg: &Config, host: &str, opts: RunOptions) -> Result<i32> {
    let ssh_target = cfg
        .peers
        .get(host)
        .and_then(|p| p.ssh.clone())
        .unwrap_or_else(|| host.to_string());

    let mut remote_args = vec!["atock".to_string(), "--watch-stdin-eof".to_string()];
    remote_args.push("-t".to_string());
    remote_args.push(opts.category);
    remote_args.push("-p".to_string());
    remote_args.push(opts.priority.0.to_string());
    if let Some(d) = opts.description {
        remote_args.push("-d".to_string());
        remote_args.push(d);
    }
    if let Some(e) = opts.eta_secs {
        remote_args.push("-e".to_string());
        remote_args.push(format!("{e}s"));
    }
    if let Some(c) = opts.cooldown_secs {
        remote_args.push("--cooldown".to_string());
        remote_args.push(format!("{c}s"));
    }
    if let Some(s) = opts.stall_timeout_secs {
        remote_args.push("--stall".to_string());
        remote_args.push(format!("{s}s"));
    }
    if let Some(m) = opts.max_duration_secs {
        remote_args.push("--max".to_string());
        remote_args.push(format!("{m}s"));
    }
    if let Some(ka) = opts.kill_after_secs {
        if ka == u64::MAX {
            remote_args.push("--no-kill".to_string());
        } else {
            remote_args.push("--kill-after".to_string());
            remote_args.push(format!("{ka}s"));
        }
    }
    for r in opts.resources {
        remote_args.push("-r".to_string());
        remote_args.push(r);
    }
    for a in opts.after {
        remote_args.push("--after".to_string());
        remote_args.push(a.to_string());
    }
    for b in opts.before {
        remote_args.push("--before".to_string());
        remote_args.push(b.to_string());
    }
    match opts.exclusive_override {
        Some(true) => remote_args.push("--exclusive".to_string()),
        Some(false) => remote_args.push("--parallel".to_string()),
        None => {}
    }
    if opts.quiet {
        remote_args.push("-q".to_string());
    }
    if let Some(a) = detect_agent(opts.agent) {
        remote_args.push("--agent".to_string());
        remote_args.push(a);
    }
    if let Some(sid) = detect_agent_session_id(opts.agent_session_id) {
        remote_args.push("--session-id".to_string());
        remote_args.push(sid);
    }
    remote_args.push("--".to_string());
    remote_args.extend(opts.command);

    let quoted = remote_args
        .iter()
        .map(|a| shell_escape(a))
        .collect::<Vec<_>>()
        .join(" ");

    let mut ssh_cmd = tokio::process::Command::new("ssh");
    ssh_cmd.args([
        "-T",
        "-o",
        "LogLevel=QUIET",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
    ]);
    // Hold stdin pipe open as a disconnect sentinel: if local `atock` dies (even SIGKILL),
    // SSH immediately sends EOF to remote `atock --watch-stdin-eof`, cancelling/killing the remote job.
    ssh_cmd
        .arg(&ssh_target)
        .arg(&quoted)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());

    let mut child = ssh_cmd
        .spawn()
        .with_context(|| format!("failed launching ssh to {ssh_target}"))?;
    let mut keep_stdin = child.stdin.take();

    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;

    let status = loop {
        tokio::select! {
            res = child.wait() => {
                break res.with_context(|| format!("failed waiting on ssh to {ssh_target}"))?;
            }
            _ = sigint.recv() => {
                drop(keep_stdin.take());
                if let Some(pid) = child.id() {
                    forward_signal(pid, 0, libc::SIGINT);
                }
            }
            _ = sigterm.recv() => {
                drop(keep_stdin.take());
                if let Some(pid) = child.id() {
                    forward_signal(pid, 0, libc::SIGTERM);
                }
            }
            _ = sighup.recv() => {
                drop(keep_stdin.take());
                if let Some(pid) = child.id() {
                    forward_signal(pid, 0, libc::SIGHUP);
                }
            }
        }
    };
    Ok(status.code().unwrap_or(1))
}

fn shell_escape(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '=' | '@'))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn forward_signal(pid: u32, pgid: u32, sig: i32) {
    if pgid > 0 {
        unsafe {
            libc::kill(-(pgid as libc::pid_t), sig);
        }
    } else if pid > 0 {
        unsafe {
            libc::kill(pid as libc::pid_t, sig);
        }
    }
}

fn print_wait_status(
    id: u64,
    pos: usize,
    wait_secs: u64,
    blocked_by: Option<&str>,
    is_tty: bool,
) {
    let eta = if wait_secs == 0 {
        "soon".to_string()
    } else {
        format!("~{}", format_duration(wait_secs))
    };
    let reason = blocked_by
        .map(|r| format!(" ({r})"))
        .unwrap_or_default();
    let msg = format!(
        "{} queued #{id}  pos #{pos}  eta {}{}",
        ui::err_cyan("atock:"),
        ui::err_yellow(&eta),
        ui::err_dim(&reason)
    );
    if is_tty {
        eprint!("\r\x1b[2K{msg}");
        let _ = std::io::stderr().flush();
    } else {
        eprintln!("{msg}");
    }
}

async fn send_msg(
    w: &mut tokio::net::unix::OwnedWriteHalf,
    msg: &ClientExecMsg,
) -> Result<()> {
    let mut s = serde_json::to_string(msg)?;
    s.push('\n');
    w.write_all(s.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}
