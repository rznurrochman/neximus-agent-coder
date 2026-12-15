//! Dates: civil date math (UTC), the local time of the machine (libc), other time zones (the system `date`), ISO 8601
//! parsing, and the timestamp <-> date tool.

use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 0 = Sunday.
pub fn weekday_of_days(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

pub fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 }
        }
    }
}

pub fn iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86400));
    let rem = secs.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, ms.rem_euclid(1000))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The local time of the machine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Local {
    pub y: i64,
    pub mo: i64,
    pub d: i64,
    pub h: i64,
    pub mi: i64,
    pub s: i64,
    /// 0 = Sunday
    pub wday: i64,
    /// seconds east of UTC
    pub offset: i64,
}

pub fn local(ms: i64) -> (Local, String) {
    unsafe {
        let t = ms.div_euclid(1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        let zone = if tm.tm_zone.is_null() { String::new() } else { std::ffi::CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned() };
        (
            Local {
                y: tm.tm_year as i64 + 1900,
                mo: tm.tm_mon as i64 + 1,
                d: tm.tm_mday as i64,
                h: tm.tm_hour as i64,
                mi: tm.tm_min as i64,
                s: tm.tm_sec as i64,
                wday: tm.tm_wday as i64,
                offset: tm.tm_gmtoff as i64,
            },
            zone,
        )
    }
}

/// The moment of a local wall time (mktime: a time in a DST gap moves forward).
pub fn local_to_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = (y - 1900) as i32;
        tm.tm_mon = (mo - 1) as i32;
        tm.tm_mday = d as i32;
        tm.tm_hour = h as i32;
        tm.tm_min = mi as i32;
        tm.tm_sec = s as i32;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64 * 1000
    }
}

/// Midnight (local) of the day of `ms`.
pub fn local_midnight(ms: i64) -> i64 {
    let (l, _) = local(ms);
    local_to_ms(l.y, l.mo, l.d, 0, 0, 0)
}

/// "+07:00"
pub fn offset_str(secs: i64) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let a = secs.abs();
    format!("{sign}{:02}:{:02}", a / 3600, a % 3600 / 60)
}

/// "2024-05-01 14:03:00"
pub fn local_str(ms: i64) -> String {
    let (l, _) = local(ms);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", l.y, l.mo, l.d, l.h, l.mi, l.s)
}

/// "2024-05-01"
pub fn local_date(ms: i64) -> String {
    let (l, _) = local(ms);
    format!("{:04}-{:02}-{:02}", l.y, l.mo, l.d)
}

/// ISO 8601 with the local offset: "2024-05-01T14:03:00+07:00".
pub fn local_iso(ms: i64) -> String {
    let (l, _) = local(ms);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}", l.y, l.mo, l.d, l.h, l.mi, l.s, offset_str(l.offset))
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn weekday_name(w: i64) -> &'static str {
    WEEKDAYS[w.rem_euclid(7) as usize]
}

/// RFC 2822 / HTTP date (UTC): "Wed, 01 May 2024 07:03:00 GMT".
pub fn http_date(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let rem = secs.rem_euclid(86400);
    format!("{}, {d:02} {} {y:04} {:02}:{:02}:{:02} GMT", &WEEKDAYS[weekday_of_days(days) as usize][..3], MONTHS[(m - 1) as usize], rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Parses a date: "2024-05-01", "2024-05-01 14:03", "2024-05-01T14:03:00.250Z", "...+07:00", "20240501T140300Z".
/// Without a zone, the time is local. Returns ms since the epoch.
pub fn parse_datetime(s: &str) -> Result<i64, String> {
    let s = s.trim();
    let bad = || format!("Not a date: {s} (e.g. 2024-05-01, 2024-05-01 14:03:00, 2024-05-01T07:03:00Z)");
    let digits = |t: &str| -> Option<i64> { (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit())).then(|| t.parse().ok()).flatten() };
    let (date, rest) = match s.find(['T', 't', ' ']) {
        Some(i) => (&s[..i], s[i + 1..].trim()),
        None => (s, ""),
    };
    let (y, mo, d) = if date.len() == 8 && digits(date).is_some() {
        (digits(&date[0..4]).ok_or_else(bad)?, digits(&date[4..6]).ok_or_else(bad)?, digits(&date[6..8]).ok_or_else(bad)?)
    } else {
        let p: Vec<&str> = date.split(['-', '/']).collect();
        if p.len() != 3 {
            return Err(bad());
        }
        (digits(p[0]).ok_or_else(bad)?, digits(p[1]).ok_or_else(bad)?, digits(p[2]).ok_or_else(bad)?)
    };
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) {
        return Err(bad());
    }
    // the zone at the end
    let (time, zone): (&str, Option<i64>) = if rest.is_empty() {
        ("", None)
    } else if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t.trim(), Some(0))
    } else if let Some(i) = rest.rfind(['+', '-']).filter(|&i| i > 0) {
        let z = &rest[i + 1..].replace(':', "");
        let sign = if rest.as_bytes()[i] == b'-' { -1 } else { 1 };
        let (zh, zm) = match z.len() {
            2 => (digits(z).ok_or_else(bad)?, 0),
            4 if z.is_ascii() => (digits(&z[..2]).ok_or_else(bad)?, digits(&z[2..]).ok_or_else(bad)?),
            _ => return Err(bad()),
        };
        (rest[..i].trim(), Some(sign * (zh * 3600 + zm * 60)))
    } else {
        (rest, None)
    };
    let (mut h, mut mi, mut sec, mut ms) = (0, 0, 0, 0);
    if !time.is_empty() {
        let (hms, frac) = match time.split_once(['.', ',']) {
            Some((a, b)) => (a, b),
            None => (time, ""),
        };
        let parts: Vec<&str> = if hms.contains(':') {
            hms.split(':').collect()
        } else if hms.len() == 6 || hms.len() == 4 {
            hms.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap_or("")).collect()
        } else {
            vec![hms]
        };
        h = digits(parts[0]).ok_or_else(bad)?;
        mi = parts.get(1).map(|p| digits(p).ok_or_else(bad)).transpose()?.unwrap_or(0);
        sec = parts.get(2).map(|p| digits(p).ok_or_else(bad)).transpose()?.unwrap_or(0);
        if !frac.is_empty() {
            let f: String = frac.chars().chain("000".chars()).take(3).collect();
            ms = digits(&f).ok_or_else(bad)?;
        }
        if h > 23 || mi > 59 || sec > 60 {
            return Err(bad());
        }
    }
    Ok(match zone {
        Some(off) => (days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec - off) * 1000 + ms,
        None => local_to_ms(y, mo, d, h, mi, sec) + ms,
    })
}

/// "3 hours ago", "in 2 days".
pub fn relative(ms: i64, now: i64) -> String {
    let diff = (ms - now) / 1000;
    let a = diff.abs();
    let (n, unit) = if a < 45 {
        return "now".into();
    } else if a < 3600 {
        ((a + 30) / 60, "minute")
    } else if a < 86400 {
        ((a + 1800) / 3600, "hour")
    } else if a < 86400 * 30 {
        ((a + 43200) / 86400, "day")
    } else if a < 86400 * 365 {
        ((a + 86400 * 15) / (86400 * 30), "month")
    } else {
        ((a + 86400 * 182) / (86400 * 365), "year")
    };
    let s = if n == 1 { "" } else { "s" };
    if diff < 0 { format!("{n} {unit}{s} ago") } else { format!("in {n} {unit}{s}") }
}

/// A duration in words: "2 h 05 min", "45 s".
pub fn duration(secs: i64) -> String {
    let a = secs.abs();
    let sign = if secs < 0 { "-" } else { "" };
    if a < 60 {
        format!("{sign}{a} s")
    } else if a < 3600 {
        format!("{sign}{} min {:02} s", a / 60, a % 60)
    } else if a < 86400 {
        format!("{sign}{} h {:02} min", a / 3600, a % 3600 / 60)
    } else {
        format!("{sign}{} d {} h", a / 86400, a % 86400 / 3600)
    }
}

/// The time zones of the system (tzdata), e.g. "Asia/Jakarta".
pub fn zone_exists(zone: &str) -> bool {
    !zone.is_empty() && !zone.contains("..") && std::path::Path::new("/usr/share/zoneinfo").join(zone).nx_is_file()
}

/// The wall time of `ms` in `zone`, from the system `date`: "2024-05-01 14:03:00 WIB (+07:00)".
pub fn zone_time(ms: i64, zone: &str) -> Result<String, String> {
    if zone.eq_ignore_ascii_case("UTC") {
        let s = iso_utc(ms);
        return Ok(format!("{} {} UTC (+00:00)", &s[..10], &s[11..19]));
    }
    if !zone_exists(zone) {
        return Err(format!("Unknown time zone {zone}"));
    }
    let out = crate::os::process::Command::new("date")
        .env("TZ", zone)
        .args(["-d", &format!("@{}", ms.div_euclid(1000)), "+%Y-%m-%d %H:%M:%S %Z (%:z)"])
        .output()
        .map_err(|e| format!("date: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// What the timestamp tool shows for its input: a number (s, ms, µs or ns by its size, or as `unit` says), "now",
/// or a date.
pub fn timestamp_report(input: &str, unit: &str, zones: &[String]) -> Result<String, String> {
    let t = input.trim();
    let now = now_ms();
    let ms = if t.is_empty() || t.eq_ignore_ascii_case("now") {
        now
    } else if let Ok(n) = t.parse::<i128>() {
        let unit = match unit {
            "Seconds" | "Milliseconds" | "Microseconds" | "Nanoseconds" => unit,
            _ => {
                let a = n.abs();
                if a < 100_000_000_000 {
                    "Seconds"
                } else if a < 100_000_000_000_000 {
                    "Milliseconds"
                } else if a < 100_000_000_000_000_000 {
                    "Microseconds"
                } else {
                    "Nanoseconds"
                }
            }
        };
        let v = match unit {
            "Seconds" => n * 1000,
            "Milliseconds" => n,
            "Microseconds" => n / 1000,
            _ => n / 1_000_000,
        };
        if v.abs() > 253_402_300_799_000 {
            return Err("Out of range (after the year 9999)".into());
        }
        v as i64
    } else if let Ok(f) = t.parse::<f64>() {
        (f * 1000.0).round() as i64
    } else {
        parse_datetime(t)?
    };
    let (l, zone) = local(ms);
    let mut out = String::new();
    out.push_str(&format!("Unix seconds       {}\n", ms.div_euclid(1000)));
    out.push_str(&format!("Unix milliseconds  {ms}\n"));
    out.push_str(&format!("ISO 8601 (UTC)     {}\n", iso_utc(ms)));
    out.push_str(&format!("ISO 8601 (local)   {}\n", local_iso(ms)));
    out.push_str(&format!("Local              {} {} {zone} ({})\n", weekday_name(l.wday), local_str(ms), offset_str(l.offset)));
    out.push_str(&format!("HTTP / RFC 2822    {}\n", http_date(ms)));
    out.push_str(&format!("Relative           {}\n", relative(ms, now)));
    let days = ms.div_euclid(86_400_000);
    let (y, _, _) = civil_from_days(days);
    let doy = days - days_from_civil(y, 1, 1) + 1;
    out.push_str(&format!("Day of the year    {doy}\n"));
    // ISO week
    let wd = (weekday_of_days(days) + 6) % 7; // Monday 0
    let thursday = days - wd + 3;
    let (ty, _, _) = civil_from_days(thursday);
    let week = (thursday - days_from_civil(ty, 1, 1)) / 7 + 1;
    out.push_str(&format!("ISO week           {ty}-W{week:02}\n"));
    if !zones.is_empty() {
        out.push_str("\nTime zones\n");
        for z in zones {
            match zone_time(ms, z) {
                Ok(s) => out.push_str(&format!("  {z:<20} {s}\n")),
                Err(e) => out.push_str(&format!("  {z:<20} {e}\n")),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        for d in [-1000, 0, 11017, 19876, 40000] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(weekday_of_days(0), 4); // a Thursday
        assert_eq!(iso_utc(1_714_547_000_250), "2024-05-01T07:03:20.250Z");
        assert_eq!(http_date(1_714_547_000_000), "Wed, 01 May 2024 07:03:20 GMT");
    }

    #[test]
    fn parse_dates() {
        assert_eq!(parse_datetime("2024-05-01T07:03:20.25Z").unwrap(), 1_714_547_000_250);
        assert_eq!(parse_datetime("2024-05-01T14:03:20+07:00").unwrap(), 1_714_547_000_000);
        assert_eq!(parse_datetime("20240501T070320Z").unwrap(), 1_714_547_000_000);
        assert_eq!(parse_datetime("2024-05-01 07:03:20-0000").unwrap(), 1_714_547_000_000);
        assert!(parse_datetime("2024-02-30").is_err());
        assert!(parse_datetime("hello").is_err());
        // local: whatever the zone of the machine, the wall time comes back
        let ms = parse_datetime("2024-05-01 10:20:30").unwrap();
        assert_eq!(local_str(ms), "2024-05-01 10:20:30");
    }

    #[test]
    fn report_and_words() {
        let r = timestamp_report("1714547000", "Auto", &["UTC".to_string()]).unwrap();
        assert!(r.contains("2024-05-01T07:03:20.000Z") && r.contains("1714547000000") && r.contains("2024-W18"), "{r}");
        let r = timestamp_report("1714547000250", "Auto", &[]).unwrap();
        assert!(r.contains("07:03:20.250Z"));
        assert_eq!(relative(0, 3 * 3600 * 1000), "3 hours ago");
        assert_eq!(relative(2 * 86400 * 1000, 0), "in 2 days");
        assert_eq!(duration(3725), "1 h 02 min");
    }
}
