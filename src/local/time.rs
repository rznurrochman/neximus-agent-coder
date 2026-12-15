//! Times as JavaScript has them (milliseconds since 1970): parsing the ISO stamps of the CLIs' logs, local midnight,
//! local dates for "resets 3pm", and short texts ("5 min ago", "Tue 15:00").

use crate::os::posix::libc;
pub fn now_ms() -> i64 {
    crate::term::session::now_ms()
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Date.parse of an ISO 8601 stamp: "2025-01-02T03:04:05.678Z", "+07:00" offsets, or a date only (UTC).
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> { s.get(a..z)?.parse::<i64>().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let mut ms = days_from_civil(y, mo, d) * 86_400_000;
    if b.len() == 10 {
        return Some(ms);
    }
    if !(b[10] == b'T' || b[10] == b' ') || b.len() < 16 {
        return None;
    }
    let (h, mi) = (num(11, 13)?, num(14, 16)?);
    let mut i = 16;
    let mut sec = 0;
    if b.len() > 18 && b[16] == b':' {
        sec = num(17, 19)?;
        i = 19;
    }
    let mut frac = 0i64;
    if i < b.len() && b[i] == b'.' {
        let start = i + 1;
        let mut end = start;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        let digits = &s[start..end];
        let mut v = 0i64;
        for (k, c) in digits.chars().take(3).enumerate() {
            v += (c as i64 - '0' as i64) * [100, 10, 1][k];
        }
        frac = v;
        i = end;
    }
    ms += h * 3_600_000 + mi * 60_000 + sec * 1000 + frac;
    let rest = &s[i..];
    if rest.is_empty() {
        // no zone: local time, as JavaScript does
        return Some(ms - local_offset_ms(ms));
    }
    if rest == "Z" || rest == "z" {
        return Some(ms);
    }
    let sign = match rest.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let z = rest[1..].replace(':', "");
    let oh: i64 = z.get(0..2)?.parse().ok()?;
    let om: i64 = z.get(2..4).and_then(|x| x.parse().ok()).unwrap_or(0);
    Some(ms - sign * (oh * 3_600_000 + om * 60_000))
}

/// The local fields of a time: (year, month 1-12, day, hour, minute, second, weekday 0 = Sunday).
pub fn local_fields(ms: i64) -> (i32, i32, i32, i32, i32, i32, i32) {
    unsafe {
        let t: libc::time_t = (ms.div_euclid(1000)) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_wday)
    }
}

fn local_offset_ms(ms: i64) -> i64 {
    unsafe {
        let t: libc::time_t = (ms.div_euclid(1000)) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff as i64 * 1000
    }
}

/// A local date and time as milliseconds (mktime: day 32 rolls into the next month).
pub fn local_ms(year: i32, month: i32, day: i32, hour: i32, minute: i32) -> i64 {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year - 1900;
        tm.tm_mon = month - 1;
        tm.tm_mday = day;
        tm.tm_hour = hour;
        tm.tm_min = minute;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64 * 1000
    }
}

/// Today's local midnight.
pub fn local_midnight(now: i64) -> i64 {
    let (y, m, d, ..) = local_fields(now);
    local_ms(y, m, d, 0, 0)
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// "Tue 15:04" (as toLocaleString([], { weekday: 'short', hour, minute })).
pub fn short_when(ms: i64) -> String {
    let (_, _, _, h, mi, _, wd) = local_fields(ms);
    format!("{} {:02}:{:02}", DAYS[wd as usize % 7], h, mi)
}

/// "Nov 15, 2026, 15:04".
pub fn long_when(ms: i64) -> String {
    let (y, m, d, h, mi, ..) = local_fields(ms);
    format!("{} {}, {}, {:02}:{:02}", MONTHS[(m - 1).clamp(0, 11) as usize], d, y, h, mi)
}

/// "just now", "5 min ago", "3 h ago", "2 d ago" (legacy/public/js/usage.js ago()).
pub fn ago(t: Option<i64>) -> String {
    let Some(t) = t.filter(|t| *t > 0) else { return "never".into() };
    let s = ((now_ms() - t) as f64 / 1000.0).max(0.0);
    if s < 60.0 {
        "just now".into()
    } else if s < 3600.0 {
        format!("{} min ago", (s / 60.0).floor())
    } else if s < 86400.0 {
        format!("{} h ago", (s / 3600.0).floor())
    } else {
        format!("{} d ago", (s / 86400.0).floor())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso() {
        assert_eq!(super::parse_iso("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(super::parse_iso("2024-03-01T07:00:00+07:00"), Some(1709251200000));
        assert_eq!(super::parse_iso("2024-03-01T00:00:00.123456Z"), Some(1709251200123));
    }
}
