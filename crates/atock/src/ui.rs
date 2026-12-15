use serde::Serialize;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};

static JSON_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_json_mode(enabled: bool) {
    JSON_MODE.store(enabled, Ordering::Relaxed);
}

pub fn json_mode() -> bool {
    JSON_MODE.load(Ordering::Relaxed)
}

pub fn stdout_color() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::stdout().is_terminal()
}

pub fn stderr_color() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::stderr().is_terminal()
}

fn paint(code: &str, s: &str, color: bool) -> String {
    if !color {
        return s.to_string();
    }
    format!("\x1b[{code}m{s}\x1b[0m")
}

pub fn bold(s: &str) -> String {
    paint("1", s, stdout_color())
}

pub fn dim(s: &str) -> String {
    paint("2", s, stdout_color())
}

pub fn red(s: &str) -> String {
    paint("31", s, stdout_color())
}

pub fn green(s: &str) -> String {
    paint("32", s, stdout_color())
}

pub fn yellow(s: &str) -> String {
    paint("33", s, stdout_color())
}

pub fn cyan(s: &str) -> String {
    paint("36", s, stdout_color())
}

pub fn magenta(s: &str) -> String {
    paint("35", s, stdout_color())
}

pub fn err_red(s: &str) -> String {
    paint("31", s, stderr_color())
}

pub fn err_dim(s: &str) -> String {
    paint("2", s, stderr_color())
}

pub fn err_cyan(s: &str) -> String {
    paint("36", s, stderr_color())
}

pub fn err_yellow(s: &str) -> String {
    paint("33", s, stderr_color())
}

/// Wago-style dimmed syntax highlighting for `<arg>` and `[opt]` inside flag labels.
pub fn dim_help_syntax(value: &str) -> String {
    if !stdout_color() {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 16);
    let mut rest = value;
    while !rest.is_empty() {
        let Some(start) = rest.find(['<', '[']) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let close = if rest.as_bytes()[start] == b'[' {
            ']'
        } else {
            '>'
        };
        let tail = &rest[start + 1..];
        let Some(rel_end) = tail.find(close) else {
            out.push_str(&rest[start..]);
            break;
        };
        let end = start + 1 + rel_end;
        out.push_str(&dim(&rest[start..=end]));
        rest = &rest[end + 1..];
    }
    out
}

pub fn display_path(path: &str) -> String {
    if let Some(home) = dirs::home_dir() {
        let home_str = home.to_string_lossy();
        if path == home_str.as_ref() {
            return "~".to_string();
        }
        if let Some(stripped) = path.strip_prefix(&format!("{home_str}/")) {
            return format!("~/{stripped}");
        }
    }
    path.to_string()
}

pub fn detail(label: &str, value: &str) {
    println!("  {} {}", dim(&format!("{label:<12}")), value);
}

pub fn print_json<T: Serialize>(value: &T) {
    if let Ok(s) = serde_json::to_string_pretty(value) {
        println!("{s}");
    }
}

pub fn fail(exit_code: i32, code: &str, message: &str, hint: Option<&str>) -> ! {
    if json_mode() {
        let mut details = serde_json::json!({
            "code": code,
            "message": message,
        });
        if let Some(h) = hint {
            details["hint"] = serde_json::json!(h);
        }
        let payload = serde_json::json!({ "error": details });
        eprintln!("{}", serde_json::to_string(&payload).unwrap_or_default());
    } else {
        eprintln!("{} {}", err_red("atock:"), message);
        if let Some(h) = hint {
            eprintln!("{} {}", err_dim("hint:"), h);
        }
    }
    std::process::exit(exit_code);
}

pub fn usage_error(message: &str, hint: Option<&str>) -> ! {
    fail(2, "usage_error", message, hint)
}

pub fn op_error(message: &str, hint: Option<&str>) -> ! {
    fail(1, "operational_error", message, hint)
}

pub fn suggest_command(input: &str, candidates: &[&str]) -> Option<&'static str> {
    let mut best: Option<(&str, usize)> = None;
    for &c in candidates {
        let d = edit_distance(input, c);
        if d <= 2 {
            if best.map_or(true, |(_, bd)| d < bd) {
                best = Some((c, d));
            }
        }
    }
    // Leak-free static lookup
    best.and_then(|(matched, _)| {
        match matched {
            "status" => Some("status"),
            "eta" => Some("eta"),
            "ls" => Some("ls"),
            "edit" => Some("edit"),
            "prio" => Some("prio"),
            "cancel" => Some("cancel"),
            "inspect" => Some("inspect"),
            "logs" => Some("logs"),
            "wait" => Some("wait"),
            "host" => Some("host"),
            "run" => Some("run"),
            "help" => Some("help"),
            _ => None,
        }
    })
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        dp[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    dp[a.len()][b.len()]
}
