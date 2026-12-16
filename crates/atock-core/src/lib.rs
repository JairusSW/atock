pub mod config;
pub mod model;
pub mod protocol;
pub mod scheduler;
pub mod watchdog;

use anyhow::{Result, bail};

/// Parse human duration strings like "5s", "2m", "1h30m", "90", "500ms".
pub fn parse_duration_secs(input: &str) -> Result<u64> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        bail!("empty duration");
    }
    if let Ok(plain) = s.parse::<u64>() {
        return Ok(plain);
    }
    let mut total_secs: u64 = 0;
    let mut num_buf = String::new();
    let mut unit_buf = String::new();
    let mut chars = s.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            if !unit_buf.is_empty() {
                total_secs += apply_unit(&num_buf, &unit_buf)?;
                num_buf.clear();
                unit_buf.clear();
            }
            num_buf.push(ch);
            chars.next();
        } else if ch.is_ascii_alphabetic() {
            unit_buf.push(ch);
            chars.next();
        } else if ch.is_ascii_whitespace() {
            chars.next();
        } else {
            bail!("invalid duration '{input}'");
        }
    }
    if !num_buf.is_empty() {
        if unit_buf.is_empty() {
            bail!("missing unit in duration '{input}'");
        }
        total_secs += apply_unit(&num_buf, &unit_buf)?;
    } else if !unit_buf.is_empty() {
        bail!("invalid duration '{input}'");
    }
    Ok(total_secs)
}

fn apply_unit(num: &str, unit: &str) -> Result<u64> {
    let n: u64 = num.parse()?;
    match unit {
        "ms" => Ok(n.div_ceil(1000)),
        "s" | "sec" | "secs" => Ok(n),
        "m" | "min" | "mins" => Ok(n * 60),
        "h" | "hr" | "hrs" => Ok(n * 3600),
        "d" => Ok(n * 86400),
        _ => bail!("unknown duration unit '{unit}'"),
    }
}

/// Format seconds concisely like "0s", "12s", "4m", "4m12s", "1h20m".
pub fn format_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    let rem_s = secs % 60;
    if mins < 60 {
        if rem_s == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m{rem_s}s")
        }
    } else {
        let hrs = mins / 60;
        let rem_m = mins % 60;
        if rem_m == 0 {
            format!("{hrs}h")
        } else {
            format!("{hrs}h{rem_m}m")
        }
    }
}

/// Compact pill duration for topbar ("0s", "45s", "4m", "1.5h").
pub fn format_duration_compact(secs: u64) -> String {
    if secs == 0 {
        return "free".to_string();
    }
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3600 {
        let m = secs.div_ceil(60);
        return format!("{m}m");
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if m == 0 {
        format!("{h}h")
    } else {
        format!("{h}h{m}m")
    }
}

/// Normalize a command vector into a stable history lookup key.
pub fn command_signature(cmd: &[String]) -> String {
    cmd.iter()
        .take(4)
        .map(|part| {
            // Strip obvious volatile paths/timestamps if super long, keep binary + subcommand + key flags
            if part.len() > 80 {
                format!("{}...", &part[..40])
            } else {
                part.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration_secs("5s").unwrap(), 5);
        assert_eq!(parse_duration_secs("2m").unwrap(), 120);
        assert_eq!(parse_duration_secs("1h30m").unwrap(), 5400);
        assert_eq!(parse_duration_secs("2m15s").unwrap(), 135);
        assert_eq!(parse_duration_secs("45").unwrap(), 45);
        assert!(parse_duration_secs("abc").is_err());
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(42), "42s");
        assert_eq!(format_duration(120), "2m");
        assert_eq!(format_duration(135), "2m15s");
        assert_eq!(format_duration(3660), "1h1m");
        assert_eq!(format_duration_compact(0), "free");
        assert_eq!(format_duration_compact(61), "2m");
    }
}
