//! Cron expressions (the five fields of crontab, names, steps, ranges, @macros): parsing, a description in words, and
//! the next runs. Times are wall times (no zone): the tool feeds the local time of the machine.
use super::timefmt::{civil_from_days, days_from_civil, days_in_month, weekday_of_days};

#[derive(Clone, Debug, PartialEq)]
pub struct Cron {
    pub minute: u64,
    pub hour: u64,
    pub dom: u64,
    pub month: u64,
    pub dow: u64,
    dom_star: bool,
    dow_star: bool,
    /// the five fields as written (after the macros)
    pub fields: [String; 5],
    pub reboot: bool,
}

const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const MONTH_NAMES: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn value(s: &str, min: u32, max: u32, names: &[&str], name_base: u32, field: &str) -> Result<u32, String> {
    let up = s.to_ascii_uppercase();
    if let Some(i) = names.iter().position(|n| *n == up) {
        return Ok(i as u32 + name_base);
    }
    let v: u32 = s.parse().map_err(|_| format!("{field}: '{s}' is not a number"))?;
    if v < min || v > max {
        return Err(format!("{field}: {v} is outside {min}-{max}"));
    }
    Ok(v)
}

/// The bits of one field. `max` for the day of the week is 7 (7 = Sunday, folded to 0).
fn field(spec: &str, min: u32, max: u32, names: &[&str], name_base: u32, label: &str) -> Result<u64, String> {
    let mut bits = 0u64;
    for part in spec.split(',') {
        if part.is_empty() {
            return Err(format!("{label}: an empty item in '{spec}'"));
        }
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().map_err(|_| format!("{label}: bad step '{s}'"))?),
            None => (part, 1),
        };
        if step == 0 {
            return Err(format!("{label}: a step of 0"));
        }
        let (lo, hi) = if range == "*" || range == "?" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a, min, max, names, name_base, label)?, value(b, min, max, names, name_base, label)?)
        } else {
            let v = value(range, min, max, names, name_base, label)?;
            (v, if part.contains('/') { max } else { v })
        };
        if lo > hi {
            return Err(format!("{label}: {lo}-{hi} goes backwards"));
        }
        let mut v = lo;
        while v <= hi {
            bits |= 1 << v;
            v += step;
        }
    }
    Ok(bits)
}

pub fn parse(expr: &str) -> Result<Cron, String> {
    let e = expr.trim();
    let e = match e.to_ascii_lowercase().as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *".to_string(),
        "@monthly" => "0 0 1 * *".into(),
        "@weekly" => "0 0 * * 0".into(),
        "@daily" | "@midnight" => "0 0 * * *".into(),
        "@hourly" => "0 * * * *".into(),
        "@reboot" => {
            return Ok(Cron { minute: 0, hour: 0, dom: 0, month: 0, dow: 0, dom_star: true, dow_star: true, fields: Default::default(), reboot: true });
        }
        _ => e.to_string(),
    };
    let f: Vec<&str> = e.split_whitespace().collect();
    if f.len() != 5 {
        return Err(format!("A cron expression has 5 fields (minute hour day-of-month month day-of-week); this has {}.", f.len()));
    }
    let mut dow = field(f[4], 0, 7, &DAYS, 0, "Day of the week")?;
    if dow & (1 << 7) != 0 {
        dow = (dow | 1) & !(1 << 7);
    }
    Ok(Cron {
        minute: field(f[0], 0, 59, &[], 0, "Minute")?,
        hour: field(f[1], 0, 23, &[], 0, "Hour")?,
        dom: field(f[2], 1, 31, &[], 0, "Day of the month")?,
        month: field(f[3], 1, 12, &MONTHS, 1, "Month")?,
        dow,
        dom_star: f[2].starts_with('*') || f[2] == "?",
        dow_star: f[4].starts_with('*') || f[4] == "?",
        fields: [f[0].into(), f[1].into(), f[2].into(), f[3].into(), f[4].into()],
        reboot: false,
    })
}

impl Cron {
    fn day_matches(&self, y: i64, m: i64, d: i64) -> bool {
        let dom_ok = self.dom & (1 << d) != 0;
        let dow_ok = self.dow & (1 << weekday_of_days(days_from_civil(y, m, d))) != 0;
        match (self.dom_star, self.dow_star) {
            (false, false) => dom_ok || dow_ok,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            (true, true) => true,
        }
    }

    /// The next `n` runs strictly after the wall time (y, m, d, h, mi).
    pub fn next_runs(&self, start: (i64, i64, i64, i64, i64), n: usize) -> Vec<(i64, i64, i64, i64, i64)> {
        let mut out = Vec::new();
        if self.reboot || self.month == 0 {
            return out;
        }
        let (mut y, mut mo, mut d, mut h, mut mi) = start;
        mi += 1;
        // normalise
        if mi > 59 {
            mi = 0;
            h += 1;
        }
        if h > 23 {
            h = 0;
            let (ny, nm, nd) = civil_from_days(days_from_civil(y, mo, d) + 1);
            (y, mo, d) = (ny, nm, nd);
        }
        let limit_year = y + 30;
        while out.len() < n && y <= limit_year {
            if self.month & (1 << mo) == 0 {
                mo += 1;
                if mo > 12 {
                    mo = 1;
                    y += 1;
                }
                d = 1;
                h = 0;
                mi = 0;
                continue;
            }
            if d > days_in_month(y, mo) || !self.day_matches(y, mo, d) {
                // the next day (a new month is checked against the month field at the top)
                if d >= days_in_month(y, mo) {
                    d = 1;
                    mo += 1;
                    if mo > 12 {
                        mo = 1;
                        y += 1;
                    }
                } else {
                    d += 1;
                }
                h = 0;
                mi = 0;
                continue;
            }
            if self.hour & (1 << h) == 0 {
                h += 1;
                mi = 0;
                if h > 23 {
                    h = 0;
                    let (ny, nm, nd) = civil_from_days(days_from_civil(y, mo, d) + 1);
                    (y, mo, d) = (ny, nm, nd);
                }
                continue;
            }
            if self.minute & (1 << mi) == 0 {
                mi += 1;
                if mi > 59 {
                    mi = 0;
                    h += 1;
                    if h > 23 {
                        h = 0;
                        let (ny, nm, nd) = civil_from_days(days_from_civil(y, mo, d) + 1);
                        (y, mo, d) = (ny, nm, nd);
                    }
                }
                continue;
            }
            out.push((y, mo, d, h, mi));
            mi += 1;
            if mi > 59 {
                mi = 0;
                h += 1;
                if h > 23 {
                    h = 0;
                    let (ny, nm, nd) = civil_from_days(days_from_civil(y, mo, d) + 1);
                    (y, mo, d) = (ny, nm, nd);
                }
            }
        }
        out
    }
}

fn bits_list(bits: u64, lo: u32, hi: u32) -> Vec<u32> {
    (lo..=hi).filter(|i| bits & (1 << i) != 0).collect()
}

fn join_words(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        _ => format!("{} and {}", items[..items.len() - 1].join(", "), items[items.len() - 1]),
    }
}

/// Runs of consecutive values written as ranges: [1,2,3,5] -> ["1 through 3", "5"].
fn ranges(vals: &[u32], name: &dyn Fn(u32) -> String) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < vals.len() {
        let mut j = i;
        while j + 1 < vals.len() && vals[j + 1] == vals[j] + 1 {
            j += 1;
        }
        if j >= i + 2 {
            out.push(format!("{} through {}", name(vals[i]), name(vals[j])));
        } else {
            for v in &vals[i..=j] {
                out.push(name(*v));
            }
        }
        i = j + 1;
    }
    out
}

fn step_of(spec: &str) -> Option<u32> {
    spec.strip_prefix("*/").and_then(|s| s.parse().ok())
}

/// The expression in words: "At 09:00, Monday through Friday".
pub fn describe(c: &Cron) -> String {
    if c.reboot {
        return "Once, when the machine starts (@reboot)".into();
    }
    let mins = bits_list(c.minute, 0, 59);
    let hours = bits_list(c.hour, 0, 23);
    let [fm, fh, _, _, _] = &c.fields;
    let mut s = if mins.len() * hours.len() <= 4 && fm != "*" && fh != "*" {
        let times: Vec<String> = hours.iter().flat_map(|h| mins.iter().map(move |m| format!("{h:02}:{m:02}"))).collect();
        format!("At {}", join_words(&times))
    } else {
        let minute_part = if fm == "*" {
            "Every minute".to_string()
        } else if let Some(n) = step_of(fm) {
            format!("Every {n} minutes")
        } else if mins.len() == 1 {
            format!("At minute {}", mins[0])
        } else {
            format!("At minutes {}", join_words(&ranges(&mins, &|v| v.to_string())))
        };
        let hour_part = if fh == "*" {
            if fm == "*" || step_of(fm).is_some() { String::new() } else { " of every hour".into() }
        } else if let Some(n) = step_of(fh) {
            format!(", every {n} hours")
        } else if hours.len() == 1 {
            if fm == "*" || step_of(fm).is_some() { format!(", from {:02}:00 to {:02}:59", hours[0], hours[0]) } else { format!(", past {:02}:00", hours[0]) }
        } else {
            let r = ranges(&hours, &|v| format!("{v:02}:00"));
            if r.len() == 1 && r[0].contains("through") {
                format!(", between {:02}:00 and {:02}:59", hours[0], hours[hours.len() - 1])
            } else {
                format!(", in the hours {}", join_words(&r))
            }
        };
        minute_part + &hour_part
    };
    let doms = bits_list(c.dom, 1, 31);
    let dows = bits_list(c.dow, 0, 6);
    let dom_part = if c.dom_star {
        None
    } else if let Some(n) = step_of(&c.fields[2]) {
        Some(format!("every {n} days of the month"))
    } else {
        Some(format!("on day{} {} of the month", if doms.len() > 1 { "s" } else { "" }, join_words(&ranges(&doms, &|v| v.to_string()))))
    };
    let dow_part = if c.dow_star { None } else { Some(join_words(&ranges(&dows, &|v| DAY_NAMES[v as usize].to_string()))) };
    match (dom_part, dow_part) {
        (Some(a), Some(b)) => s.push_str(&format!(", {a} or on {b}")),
        (Some(a), None) => s.push_str(&format!(", {a}")),
        (None, Some(b)) => s.push_str(&format!(", {b}")),
        (None, None) => {}
    }
    if c.fields[3] != "*" {
        let months = bits_list(c.month, 1, 12);
        s.push_str(&format!(", in {}", join_words(&ranges(&months, &|v| MONTH_NAMES[v as usize - 1].to_string()))));
    }
    s
}

/// The tool: the description and the next `n` runs from now (local time).
pub fn report(expr: &str, n: usize) -> Result<String, String> {
    if expr.trim().is_empty() {
        return Ok(String::new());
    }
    let c = parse(expr)?;
    let mut out = format!("{}\n", describe(&c));
    if c.reboot {
        return Ok(out);
    }
    let fields = ["minute", "hour", "day of month", "month", "day of week"];
    out.push('\n');
    for (i, f) in c.fields.iter().enumerate() {
        out.push_str(&format!("  {:<14} {f}\n", fields[i]));
    }
    let now = super::timefmt::now_ms();
    let (l, zone) = super::timefmt::local(now);
    let runs = c.next_runs((l.y, l.mo, l.d, l.h, l.mi), n);
    out.push_str(&format!("\nNext {} runs ({zone})\n", runs.len()));
    for (y, mo, d, h, mi) in runs {
        let wd = weekday_of_days(days_from_civil(y, mo, d));
        let ms = super::timefmt::local_to_ms(y, mo, d, h, mi, 0);
        out.push_str(&format!("  {} {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}   {}\n", &DAY_NAMES[wd as usize][..3], super::timefmt::relative(ms, now)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rejects() {
        let c = parse("*/15 9-17 * * MON-FRI").unwrap();
        assert_eq!(bits_list(c.minute, 0, 59), vec![0, 15, 30, 45]);
        assert_eq!(bits_list(c.hour, 0, 23).len(), 9);
        assert_eq!(bits_list(c.dow, 0, 6), vec![1, 2, 3, 4, 5]);
        assert_eq!(bits_list(parse("0 0 * * 7").unwrap().dow, 0, 6), vec![0]);
        assert_eq!(bits_list(parse("5/20 * * * *").unwrap().minute, 0, 59), vec![5, 25, 45]);
        assert!(parse("60 * * * *").is_err());
        assert!(parse("* * *").is_err());
        assert!(parse("*/0 * * * *").is_err());
        assert!(parse("@daily").is_ok());
    }

    #[test]
    fn next_runs() {
        // 2024-05-01 is a Wednesday
        let c = parse("0 9 * * 1-5").unwrap();
        let r = c.next_runs((2024, 5, 3, 10, 0), 3);
        assert_eq!(r, vec![(2024, 5, 6, 9, 0), (2024, 5, 7, 9, 0), (2024, 5, 8, 9, 0)]);
        let c = parse("30 2 29 2 *").unwrap();
        assert_eq!(c.next_runs((2024, 3, 1, 0, 0), 1), vec![(2028, 2, 29, 2, 30)]);
        let c = parse("*/20 * * * *").unwrap();
        assert_eq!(c.next_runs((2024, 12, 31, 23, 50), 2), vec![(2025, 1, 1, 0, 0), (2025, 1, 1, 0, 20)]);
        // day of month OR day of week when both are given
        let c = parse("0 0 13 * 5").unwrap();
        assert_eq!(c.next_runs((2024, 9, 1, 0, 0), 3), vec![(2024, 9, 6, 0, 0), (2024, 9, 13, 0, 0), (2024, 9, 20, 0, 0)]);
        let c = parse("0 0 31 * *").unwrap();
        assert_eq!(c.next_runs((2024, 4, 1, 0, 0), 2), vec![(2024, 5, 31, 0, 0), (2024, 7, 31, 0, 0)]);
        assert_eq!(parse("@hourly").unwrap().next_runs((2024, 1, 1, 5, 0), 1), vec![(2024, 1, 1, 6, 0)]);
    }

    #[test]
    fn words() {
        assert_eq!(describe(&parse("0 9 * * 1-5").unwrap()), "At 09:00, Monday through Friday");
        assert_eq!(describe(&parse("*/5 * * * *").unwrap()), "Every 5 minutes");
        assert_eq!(describe(&parse("15 * * * *").unwrap()), "At minute 15 of every hour");
        assert_eq!(describe(&parse("0 0 1 1 *").unwrap()), "At 00:00, on day 1 of the month, in January");
        assert_eq!(describe(&parse("0 8,17 * * 0,6").unwrap()), "At 08:00 and 17:00, Sunday and Saturday");
        assert_eq!(describe(&parse("*/10 9-17 * * *").unwrap()), "Every 10 minutes, between 09:00 and 17:59");
        assert!(report("0 9 * * *", 10).unwrap().contains("Next 10 runs"));
    }
}
