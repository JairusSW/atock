use atock_core::model::HostVitals;
use atock_core::watchdog::{ProcNode, ProcessTreeStats};
use std::collections::{HashMap, HashSet};
use std::process::Command;

/// Returns a value that uniquely identifies the current OS boot session.
/// Changes after any reboot or unexpected power loss; stays constant across sleep/wake.
pub fn current_boot_id() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(s) = std::fs::read_to_string("/proc/sys/kernel/random/boot_id") {
            let t = s.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // `sysctl -n kern.boottime` returns `{ sec = 1765..., usec = ... } ...`
        if let Ok(out) = Command::new("sysctl").args(["-n", "kern.boottime"]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(sec_part) = s.split("sec =").nth(1) {
                if let Some(sec) = sec_part.split(',').next() {
                    let trimmed = sec.trim();
                    if !trimmed.is_empty() {
                        return format!("mac-boot-{trimmed}");
                    }
                }
            }
        }
    }
    "unknown-boot".to_string()
}

/// Best-effort process start timestamp (for detecting PID reuse after reboot/crash).
pub fn process_start_time(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = stat.rsplit_once(')')?.1;
        // Field 22 (1-indexed) is starttime; after ') ' field 3 is index 0 -> index 19
        let fields: Vec<&str> = after_comm.split_whitespace().collect();
        return fields.get(19)?.parse::<u64>().ok();
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "lstart="])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            return None;
        }
        // Hash lstart string into a stable u64 fingerprint
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        Some(h.finish())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Checks if a process is alive (not missing, not zombie) and matches expected start time if given.
pub fn pid_is_alive(pid: u32, expected_start: Option<u64>) -> bool {
    if pid == 0 {
        return false;
    }
    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if !alive {
        return false;
    }
    if is_zombie(pid) {
        return false;
    }
    if let Some(exp) = expected_start {
        if let Some(actual) = process_start_time(pid) {
            if actual != exp {
                return false;
            }
        }
    }
    true
}

pub fn pgid_is_alive(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(-(pgid as libc::pid_t), 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn signal_process_group(pgid: u32, sig: i32) {
    if pgid > 0 {
        unsafe {
            libc::kill(-(pgid as libc::pid_t), sig);
        }
    }
}

pub fn signal_target(pid: Option<u32>, pgid: Option<u32>, sig: i32) {
    if let Some(g) = pgid {
        if g > 0 {
            signal_process_group(g, sig);
            return;
        }
    }
    if let Some(p) = pid {
        if p > 0 {
            unsafe {
                libc::kill(p as libc::pid_t, sig);
            }
        }
    }
}

pub fn is_zombie(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some((_, after)) = stat.rsplit_once(')') {
                if let Some(state) = after.split_whitespace().next() {
                    return state == "Z" || state == "X";
                }
            }
        }
        false
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "state="])
            .output()
        {
            let s = String::from_utf8_lossy(&out.stdout);
            return s.trim().starts_with('Z');
        }
        false
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        false
    }
}

/// Returns true if the process is currently stopped (`T` / `t`, e.g. SIGSTOP/SIGTTIN/SIGTTOU).
pub fn is_stopped(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some((_, after)) = stat.rsplit_once(')') {
                if let Some(state) = after.split_whitespace().next() {
                    return state == "T" || state == "t";
                }
            }
        }
        false
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "state="])
            .output()
        {
            let s = String::from_utf8_lossy(&out.stdout);
            return s.trim().starts_with('T');
        }
        false
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        false
    }
}

/// Snapshot CPU, RSS, state, and command names across the entire descendant process tree
/// rooted at `root_pid` (and/or belonging to `pgid`). Called on-demand for watchdog suspects only.
pub fn sample_process_tree(root_pid: Option<u32>, pgid: Option<u32>) -> Option<ProcessTreeStats> {
    if root_pid.is_none() && pgid.is_none() {
        return None;
    }
    let out = Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,state=,%cpu=,rss=,comm="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    struct Row {
        pid: u32,
        ppid: u32,
        pgid: u32,
        state: String,
        cpu: f32,
        rss_mb: f32,
        comm: String,
    }
    let mut rows = Vec::new();
    let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(p_pgid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(state) = parts.next() else { continue };
        let cpu = parts.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
        let rss_kb = parts.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
        let comm = parts.collect::<Vec<_>>().join(" ");
        let short_comm = comm
            .rsplit('/')
            .next()
            .unwrap_or(&comm)
            .to_string();
        children_by_ppid.entry(ppid).or_default().push(pid);
        rows.push(Row {
            pid,
            ppid,
            pgid: p_pgid,
            state: state.to_string(),
            cpu,
            rss_mb: (rss_kb / 1024.0 * 10.0).round() / 10.0,
            comm: short_comm,
        });
    }

    let mut matched: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = Vec::new();
    if let Some(rp) = root_pid {
        if rp > 0 {
            matched.insert(rp);
            stack.push(rp);
        }
    }
    if let Some(g) = pgid {
        if g > 0 {
            for r in &rows {
                if r.pgid == g && matched.insert(r.pid) {
                    stack.push(r.pid);
                }
            }
        }
    }
    while let Some(p) = stack.pop() {
        if let Some(kids) = children_by_ppid.get(&p) {
            for &k in kids {
                if matched.insert(k) {
                    stack.push(k);
                }
            }
        }
    }
    let _ = rows.iter().map(|r| r.ppid).count();

    let mut nodes: Vec<ProcNode> = rows
        .into_iter()
        .filter(|r| matched.contains(&r.pid))
        .map(|r| ProcNode {
            pid: r.pid,
            state: r.state,
            cpu_pct: (r.cpu * 10.0).round() / 10.0,
            rss_mb: r.rss_mb,
            comm: r.comm,
        })
        .collect();

    if nodes.is_empty() {
        return None;
    }

    let process_count = nodes.len();
    let total_cpu_pct = (nodes.iter().map(|n| n.cpu_pct).sum::<f32>() * 10.0).round() / 10.0;
    let total_rss_mb = (nodes.iter().map(|n| n.rss_mb).sum::<f32>() * 10.0).round() / 10.0;
    nodes.sort_by(|a, b| {
        b.cpu_pct
            .partial_cmp(&a.cpu_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.rss_mb
                    .partial_cmp(&a.rss_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    nodes.truncate(6);

    Some(ProcessTreeStats {
        process_count,
        total_cpu_pct,
        total_rss_mb,
        top_procs: nodes,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct ProcSample {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub cpu_pct: f32,
    pub rss_mb: f32,
    pub cpu_time_ms: u64,
    pub stopped: bool,
}

/// Sample CPU%, RSS MB, cumulative CPU time (ms), and stopped state for a process group or PID.
pub fn sample_process_group(pgid: Option<u32>, pid: Option<u32>) -> Option<ProcSample> {
    #[cfg(target_os = "linux")]
    {
        sample_linux_pg(pgid, pid)
    }
    #[cfg(target_os = "macos")]
    {
        sample_macos_pg(pgid, pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (pgid, pid);
        None
    }
}

#[cfg(target_os = "linux")]
fn sample_linux_pg(pgid: Option<u32>, pid: Option<u32>) -> Option<ProcSample> {
    let target_pgid = pgid.or(pid)?;
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;

    let mut total_ticks: u64 = 0;
    let mut total_rss_pages: u64 = 0;
    let mut found = false;
    let mut all_stopped = true;

    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, after)) = stat.rsplit_once(')') else {
            continue;
        };
        let fields: Vec<&str> = after.split_whitespace().collect();
        if fields.len() < 22 {
            continue;
        }
        let state = fields[0];
        let proc_pgid: u32 = fields[2].parse().unwrap_or(0);
        let proc_pid: u32 = name_str.parse().unwrap_or(0);
        if proc_pgid != target_pgid && Some(proc_pid) != pid {
            continue;
        }
        found = true;
        if state != "T" && state != "t" {
            all_stopped = false;
        }
        let utime: u64 = fields[11].parse().unwrap_or(0);
        let stime: u64 = fields[12].parse().unwrap_or(0);
        let rss: u64 = fields[21].parse().unwrap_or(0);
        total_ticks = total_ticks.saturating_add(utime).saturating_add(stime);
        total_rss_pages = total_rss_pages.saturating_add(rss);
    }

    if !found {
        return None;
    }
    let cpu_time_ms = (total_ticks * 1000) / ticks_per_sec;
    let rss_mb = (total_rss_pages * page_size) as f32 / (1024.0 * 1024.0);
    Some(ProcSample {
        cpu_pct: 0.0, // computed via delta in state loop
        rss_mb,
        cpu_time_ms,
        stopped: all_stopped,
    })
}

#[cfg(target_os = "macos")]
fn sample_macos_pg(pgid: Option<u32>, pid: Option<u32>) -> Option<ProcSample> {
    let target = pgid.or(pid)?;
    let mut cmd = Command::new("ps");
    if let Some(g) = pgid {
        cmd.args(["-g", &g.to_string(), "-o", "pcpu=,rss=,time=,state="]);
    } else {
        cmd.args(["-p", &target.to_string(), "-o", "pcpu=,rss=,time=,state="]);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut cpu_pct = 0.0f32;
    let mut rss_kb = 0.0f32;
    let mut cpu_time_ms = 0u64;
    let mut found = false;
    let mut all_stopped = true;

    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        found = true;
        cpu_pct += cols[0].parse::<f32>().unwrap_or(0.0);
        rss_kb += cols[1].parse::<f32>().unwrap_or(0.0);
        cpu_time_ms = cpu_time_ms.saturating_add(parse_ps_time_ms(cols[2]));
        if !cols[3].starts_with('T') {
            all_stopped = false;
        }
    }
    if !found {
        return None;
    }
    Some(ProcSample {
        cpu_pct,
        rss_mb: rss_kb / 1024.0,
        cpu_time_ms,
        stopped: all_stopped,
    })
}

#[cfg(target_os = "macos")]
fn parse_ps_time_ms(s: &str) -> u64 {
    // Format: MM:SS.cc or HH:MM:SS.cc
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => {
            let mins: f64 = parts[0].parse().unwrap_or(0.0);
            let secs: f64 = parts[1].parse().unwrap_or(0.0);
            ((mins * 60.0 + secs) * 1000.0) as u64
        }
        3 => {
            let hrs: f64 = parts[0].parse().unwrap_or(0.0);
            let mins: f64 = parts[1].parse().unwrap_or(0.0);
            let secs: f64 = parts[2].parse().unwrap_or(0.0);
            ((hrs * 3600.0 + mins * 60.0 + secs) * 1000.0) as u64
        }
        _ => 0,
    }
}

/// Lightweight host vitals (CPU load + RAM). Skipped when `telemetry_paused` is true.
pub fn sample_host_vitals(telemetry_paused: bool) -> HostVitals {
    if telemetry_paused {
        return HostVitals {
            cpu_pct: 0.0,
            mem_used_mb: 0,
            mem_total_mb: 0,
            load_avg_1m: 0.0,
            telemetry_paused: true,
        };
    }

    let load_avg_1m = sample_load_avg_1m();
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f32)
        .unwrap_or(4.0);
    let cpu_pct = ((load_avg_1m / cpus) * 100.0).clamp(0.0, 100.0);
    let (mem_used_mb, mem_total_mb) = sample_memory_mb();

    HostVitals {
        cpu_pct,
        mem_used_mb,
        mem_total_mb,
        load_avg_1m,
        telemetry_paused: false,
    }
}

fn sample_load_avg_1m() -> f32 {
    let mut loads = [0.0f64; 3];
    let n = unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) };
    if n >= 1 {
        loads[0] as f32
    } else {
        0.0
    }
}

#[cfg(target_os = "linux")]
fn sample_memory_mb() -> (u64, u64) {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return (0, 0);
    };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    (used_kb / 1024, total_kb / 1024)
}

#[cfg(target_os = "macos")]
fn sample_memory_mb() -> (u64, u64) {
    let total_bytes = Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok())
        .unwrap_or(0);
    let total_mb = total_bytes / (1024 * 1024);

    let vm = Command::new("vm_stat").output().ok();
    if let Some(out) = vm {
        let text = String::from_utf8_lossy(&out.stdout);
        let page_size = text
            .lines()
            .next()
            .and_then(|l| l.split("page size of ").nth(1))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(16384);
        let mut active = 0u64;
        let mut wired = 0u64;
        let mut compressed = 0u64;
        for line in text.lines() {
            let val = |prefix: &str| -> Option<u64> {
                line.strip_prefix(prefix)?
                    .trim()
                    .trim_end_matches('.')
                    .parse::<u64>()
                    .ok()
            };
            if let Some(v) = val("Pages active:") {
                active = v;
            } else if let Some(v) = val("Pages wired down:") {
                wired = v;
            } else if let Some(v) = val("Pages occupied by compressor:") {
                compressed = v;
            }
        }
        let used_mb = ((active + wired + compressed) * page_size) / (1024 * 1024);
        return (used_mb.min(total_mb), total_mb);
    }
    (0, total_mb)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sample_memory_mb() -> (u64, u64) {
    (0, 0)
}
