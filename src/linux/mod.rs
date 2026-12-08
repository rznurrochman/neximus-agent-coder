//! What the Services, Cron Jobs and Monitor menus share (legacy/server/linux.js, monitor*.js): the host model (this
//! machine or a saved SSH server, one connection per host for all three menus), sudo on that host, the parsers of
//! systemctl, crontab and /proc output, the history file of the Monitor menu, and a few widgets.
//!
//! Declared from src/views/services.rs; the other menus reach it as `crate::views::services::linux`.
pub mod bar;
pub mod collect;
pub mod cron;
pub mod host;
pub mod mondb;
pub mod monitor;
pub mod ssh;
pub mod systemd;
pub mod widgets;

use base64::Engine;

/// Single-quotes a text for sh.
pub fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

/// Writes text to a file without a temp file on this PC: the content travels inside the command.
pub fn write_file_cmd(file: &str, text: &str) -> String {
    format!("printf %s {} | base64 -d > {file}", shq(&b64(text)))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Bytes as the legacy page wrote them (formatBytes in legacy/public/js/ui.js): 1024-based, one decimal.
pub fn fmt_bytes(n: f64) -> String {
    let n = n.max(0.0);
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} B", v.round() as i64)
    } else if v >= 100.0 {
        format!("{:.0} {}", v, UNITS[i])
    } else {
        format!("{:.1} {}", v, UNITS[i])
    }
}

pub fn fmt_rate(n: f64) -> String {
    format!("{}/s", fmt_bytes(n))
}

/// (year, month 1-12, day 1-31) of a day count since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// 0 = Sunday.
pub fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

pub const WEEKDAYS: [&str; 8] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
pub const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// A moment shown on a clock `offset_min` from UTC: "Sun 3 Jan 02:00".
pub fn clock_text(ms: i64, offset_min: i64) -> String {
    let local = ms.div_euclid(60_000) + offset_min;
    let days = local.div_euclid(1440);
    let mins = local.rem_euclid(1440);
    let (_, m, d) = civil(days);
    format!("{} {} {} {:02}:{:02}", &WEEKDAYS[weekday(days) as usize][..3], d, MONTHS[(m - 1) as usize], mins / 60, mins % 60)
}

/// A moment as "2026-11-15 14:03:07" on this machine's clock (the offset of `date +%z` here).
pub fn local_stamp(ms: i64) -> String {
    let off = local_offset_min();
    let secs = ms.div_euclid(1000) + off * 60;
    let days = secs.div_euclid(86_400);
    let s = secs.rem_euclid(86_400);
    let (y, m, d) = civil(days);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// The UTC offset of this machine in minutes (asked once).
pub fn local_offset_min() -> i64 {
    static OFF: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        let out = crate::os::process::Command::new("date").arg("+%z").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        parse_tz(&out)
    })
}

/// "+0700" -> 420.
pub fn parse_tz(s: &str) -> i64 {
    let b = s.trim().as_bytes();
    if b.len() != 5 || !(b[0] == b'+' || b[0] == b'-') || !b[1..].iter().all(u8::is_ascii_digit) {
        return 0;
    }
    let h: i64 = s[1..3].parse().unwrap_or(0);
    let m: i64 = s[3..5].parse().unwrap_or(0);
    (h * 60 + m) * if b[0] == b'-' { -1 } else { 1 }
}

/// The last lines of an error output, as the legacy server reported a failed script.
pub fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(weekday(0), 4);
        // 2026-11-15 is a Sunday
        let days = 20_772;
        assert_eq!(civil(days), (2026, 11, 15));
        assert_eq!(weekday(days), 0);
        assert_eq!(parse_tz("+0700"), 420);
        assert_eq!(parse_tz("-0130"), -90);
        assert_eq!(clock_text(days * 86_400_000 + 2 * 3_600_000, 0), "Sun 15 Nov 02:00");
        assert_eq!(shq("it's"), r"'it'\''s'");
        assert_eq!(fmt_bytes(1536.0), "1.5 KB");
    }
}
