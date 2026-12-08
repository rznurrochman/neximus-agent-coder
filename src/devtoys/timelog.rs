//! Time tracking per project: spans of what each agent does ("working", "waiting" for you, "running" idle) and of the
//! time its window is open, recorded every 30 s and merged while they continue; manual entries; a report per project,
//! per agent and per day; CSV. The spans are the documents of the "timeLog" collection:
//! `{id, agentId, agentName, project, kind, start, end, manual, note}` (times in ms since the epoch).
use serde_json::{json, Value};
use std::collections::HashMap;

pub const COLLECTION: &str = "timeLog";
pub const INTERVAL_MS: i64 = 30_000;
/// The window counts as "open time" only while something was live less than this long ago.
pub const IDLE_MS: i64 = 5 * 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub project: String,
    /// working | waiting | running | open | manual
    pub kind: String,
    pub start: i64,
    pub end: i64,
    pub manual: bool,
    pub note: String,
}

impl Span {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "agentId": self.agent_id, "agentName": self.agent_name, "project": self.project, "kind": self.kind,
            "start": self.start, "end": self.end, "manual": self.manual, "note": self.note,
        })
    }

    pub fn from_json(v: &Value) -> Option<Span> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let start = v.get("start")?.as_i64()?;
        let end = v.get("end")?.as_i64()?;
        Some(Span {
            id: s("id"),
            agent_id: s("agentId"),
            agent_name: s("agentName"),
            project: s("project"),
            kind: s("kind"),
            start,
            end: end.max(start),
            manual: v.get("manual").and_then(|x| x.as_bool()).unwrap_or(false),
            note: s("note"),
        })
    }

    pub fn ms(&self) -> i64 {
        self.end - self.start
    }
}

/// What an agent is at one tick.
#[derive(Clone, Debug)]
pub struct Sample {
    pub agent_id: String,
    pub agent_name: String,
    pub project: String,
    /// crate::views::workspace::status_label
    pub status: String,
    /// its window is the one shown
    pub open: bool,
}

pub fn kind_of_status(status: &str) -> Option<&'static str> {
    match status {
        "working" => Some("working"),
        "your turn" => Some("waiting"),
        "running" => Some("running"),
        _ => None,
    }
}

/// The spans that are still going, by agent and kind, and when the last tick and the last live agent were.
#[derive(Default)]
pub struct Tracker {
    pub current: HashMap<String, Span>,
    pub last_tick: i64,
    pub last_live: i64,
}

impl Tracker {
    /// Takes back the spans that ended a moment ago (after a restart they continue).
    pub fn resume(&mut self, spans: &[Span], now: i64) {
        for s in spans.iter().filter(|s| !s.manual && now - s.end <= INTERVAL_MS * 5 / 2 && s.end <= now) {
            let key = format!("{}|{}", s.agent_id, s.kind);
            if self.current.get(&key).is_none_or(|c| c.end < s.end) {
                self.current.insert(key, s.clone());
            }
            if s.kind != "open" {
                self.last_live = self.last_live.max(s.end);
            }
            self.last_tick = self.last_tick.max(s.end);
        }
    }

    /// One tick: the time since the previous tick goes to what is sampled now. Returns the spans to save.
    pub fn tick(&mut self, samples: &[Sample], now: i64, new_id: &mut dyn FnMut() -> String) -> Vec<Span> {
        let gap_ok = self.last_tick > 0 && now - self.last_tick <= INTERVAL_MS * 5 / 2 && now > self.last_tick;
        let from = if gap_ok { self.last_tick } else { now };
        self.last_tick = now;
        let any_live = samples.iter().any(|s| kind_of_status(&s.status).is_some());
        if any_live {
            self.last_live = now;
        }
        let not_idle = any_live || (self.last_live > 0 && now - self.last_live <= IDLE_MS);
        let mut changed = Vec::new();
        for s in samples {
            let mut kinds: Vec<&str> = Vec::new();
            if let Some(k) = kind_of_status(&s.status) {
                kinds.push(k);
            }
            if s.open && not_idle {
                kinds.push("open");
            }
            for kind in kinds {
                let key = format!("{}|{kind}", s.agent_id);
                match self.current.get_mut(&key) {
                    // the same span goes on (it ended at the previous tick)
                    Some(span) if span.end >= from && from < now && span.project == s.project => {
                        span.end = now;
                        span.agent_name = s.agent_name.clone();
                        changed.push(span.clone());
                    }
                    _ => {
                        if from >= now {
                            // the first tick: nothing measured yet; a span starts here
                            let span = Span { id: new_id(), agent_id: s.agent_id.clone(), agent_name: s.agent_name.clone(), project: s.project.clone(), kind: kind.into(), start: now, end: now, manual: false, note: String::new() };
                            self.current.insert(key, span);
                            continue;
                        }
                        let span = Span { id: new_id(), agent_id: s.agent_id.clone(), agent_name: s.agent_name.clone(), project: s.project.clone(), kind: kind.into(), start: from, end: now, manual: false, note: String::new() };
                        self.current.insert(key, span.clone());
                        changed.push(span);
                    }
                }
            }
        }
        // spans not continued now are finished
        self.current.retain(|_, sp| sp.end == now);
        changed
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub working: i64,
    pub waiting: i64,
    pub running: i64,
    pub open: i64,
    pub manual: i64,
}

impl Totals {
    fn add(&mut self, kind: &str, ms: i64) {
        match kind {
            "working" => self.working += ms,
            "waiting" => self.waiting += ms,
            "running" => self.running += ms,
            "open" => self.open += ms,
            _ => self.manual += ms,
        }
    }
    /// Working time: the agent worked, or a manual entry.
    pub fn work(&self) -> i64 {
        self.working + self.manual
    }
    /// The agent was running (working, waiting or idle).
    pub fn live(&self) -> i64 {
        self.working + self.waiting + self.running
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub total: Totals,
    /// (project, totals), the largest work first
    pub projects: Vec<(String, Totals)>,
    /// (agent id, agent name, project, totals)
    pub agents: Vec<(String, String, String, Totals)>,
    /// (day start, work ms, open ms) for each given day
    pub days: Vec<(i64, i64, i64)>,
}

fn overlap(s: &Span, from: i64, to: i64) -> i64 {
    (s.end.min(to) - s.start.max(from)).max(0)
}

/// The report of the spans inside the days (each [start, end)); `project` keeps only one project when not empty.
pub fn report(spans: &[Span], days: &[(i64, i64)], project: &str) -> Report {
    let mut r = Report::default();
    let (Some(first), Some(last)) = (days.first(), days.last()) else { return r };
    let (from, to) = (first.0, last.1);
    let mut projects: HashMap<String, Totals> = HashMap::new();
    let mut agents: HashMap<String, (String, String, Totals)> = HashMap::new();
    for s in spans.iter().filter(|s| project.is_empty() || s.project == project) {
        let ms = overlap(s, from, to);
        if ms <= 0 {
            continue;
        }
        r.total.add(&s.kind, ms);
        projects.entry(s.project.clone()).or_default().add(&s.kind, ms);
        let a = agents.entry(format!("{}|{}", s.agent_id, s.project)).or_insert_with(|| (s.agent_name.clone(), s.project.clone(), Totals::default()));
        if !s.agent_name.is_empty() {
            a.0 = s.agent_name.clone();
        }
        a.2.add(&s.kind, ms);
    }
    r.projects = projects.into_iter().collect();
    r.projects.sort_by(|a, b| (b.1.work() + b.1.open).cmp(&(a.1.work() + a.1.open)).then(a.0.cmp(&b.0)));
    r.agents = agents.into_iter().map(|(k, (n, p, t))| (k.split('|').next().unwrap_or("").to_string(), n, p, t)).collect();
    r.agents.sort_by(|a, b| (b.3.work() + b.3.open).cmp(&(a.3.work() + a.3.open)).then(a.1.cmp(&b.1)));
    for &(ds, de) in days {
        let mut t = Totals::default();
        for s in spans.iter().filter(|s| project.is_empty() || s.project == project) {
            t.add(&s.kind, overlap(s, ds, de));
        }
        r.days.push((ds, t.work(), t.open));
    }
    r
}

/// The local days of a range: today, this week (Monday first), or from..to (dates, inclusive).
pub fn days_between(first_day_ms: i64, last_day_ms: i64) -> Vec<(i64, i64)> {
    use super::timefmt::{local, local_to_ms};
    let mut out = Vec::new();
    let mut day = super::timefmt::local_midnight(first_day_ms);
    let end = super::timefmt::local_midnight(last_day_ms);
    while day <= end && out.len() < 400 {
        let (l, _) = local(day);
        // the next midnight, found from the date (days of 23 or 25 hours)
        let (y, m, d) = super::timefmt::civil_from_days(super::timefmt::days_from_civil(l.y, l.mo, l.d) + 1);
        let next = local_to_ms(y, m, d, 0, 0, 0);
        out.push((day, next));
        day = next;
    }
    out
}

pub fn week_start(now: i64) -> i64 {
    let (l, _) = super::timefmt::local(now);
    let back = (l.wday + 6) % 7;
    let (y, m, d) = super::timefmt::civil_from_days(super::timefmt::days_from_civil(l.y, l.mo, l.d) - back);
    super::timefmt::local_to_ms(y, m, d, 0, 0, 0)
}

/// "3 h 05" / "42 min".
pub fn hm(ms: i64) -> String {
    let m = (ms + 30_000) / 60_000;
    if m >= 60 { format!("{} h {:02}", m / 60, m % 60) } else { format!("{m} min") }
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

/// The spans of the range as CSV (cut to the range), then the totals per project and agent.
pub fn csv(spans: &[Span], days: &[(i64, i64)], project: &str) -> String {
    let mut out = String::from("date,start,end,minutes,project,agent,kind,note\n");
    let (Some(first), Some(last)) = (days.first(), days.last()) else { return out };
    let (from, to) = (first.0, last.1);
    let mut rows: Vec<&Span> = spans.iter().filter(|s| (project.is_empty() || s.project == project) && overlap(s, from, to) > 0).collect();
    rows.sort_by_key(|s| s.start);
    for s in rows {
        let (a, b) = (s.start.max(from), s.end.min(to));
        let start = super::timefmt::local_str(a);
        out.push_str(&format!(
            "{},{},{},{:.1},{},{},{},{}\n",
            &start[..10],
            &start[11..16],
            &super::timefmt::local_str(b)[11..16],
            (b - a) as f64 / 60_000.0,
            csv_cell(&s.project),
            csv_cell(&s.agent_name),
            s.kind,
            csv_cell(&s.note)
        ));
    }
    let r = report(spans, days, project);
    out.push_str("\nproject,agent,working minutes,waiting minutes,running minutes,open minutes,manual minutes\n");
    for (_, name, p, t) in &r.agents {
        out.push_str(&format!("{},{},{},{},{},{},{}\n", csv_cell(p), csv_cell(name), t.working / 60_000, t.waiting / 60_000, t.running / 60_000, t.open / 60_000, t.manual / 60_000));
    }
    out
}

/// Working minutes (agent working + manual entries) of one agent among `spans` in [from, to).
pub fn minutes_of(spans: &[Span], agent_id: &str, from: i64, to: i64) -> u64 {
    let ms: i64 = spans.iter().filter(|s| s.agent_id == agent_id && (s.kind == "working" || s.kind == "manual")).map(|s| overlap(s, from, to)).sum();
    (ms / 60_000).max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, status: &str, open: bool) -> Sample {
        Sample { agent_id: id.into(), agent_name: format!("Agent {id}"), project: format!("/p/{id}"), status: status.into(), open }
    }

    #[test]
    fn spans_merge_and_split() {
        let mut t = Tracker::default();
        let mut n = 0;
        let mut id = || {
            n += 1;
            format!("s{n}")
        };
        let t0 = 1_000_000_000_000;
        assert!(t.tick(&[sample("a", "working", true)], t0, &mut id).is_empty());
        let c = t.tick(&[sample("a", "working", true)], t0 + 30_000, &mut id);
        assert_eq!(c.len(), 2);
        let c = t.tick(&[sample("a", "working", true)], t0 + 60_000, &mut id);
        let w = c.iter().find(|s| s.kind == "working").unwrap();
        assert_eq!((w.start, w.end), (t0, t0 + 60_000));
        // waiting now: the working span ends, a waiting span starts at the previous tick
        let c = t.tick(&[sample("a", "your turn", true)], t0 + 90_000, &mut id);
        let wait = c.iter().find(|s| s.kind == "waiting").unwrap();
        assert_eq!((wait.start, wait.end), (t0 + 60_000, t0 + 90_000));
        assert!(c.iter().all(|s| s.kind != "working"));
        // stopped but the window stays open: open time continues for 5 minutes, then idle
        let mut now = t0 + 90_000;
        let mut open_end = 0;
        for _ in 0..14 {
            now += 30_000;
            for s in t.tick(&[sample("a", "stopped", true)], now, &mut id) {
                assert_eq!(s.kind, "open");
                open_end = s.end;
            }
        }
        assert_eq!(open_end, t0 + 90_000 + IDLE_MS);
        // a gap (the app was closed): a new span
        let c = t.tick(&[sample("a", "working", false)], now + 600_000, &mut id);
        assert!(c.is_empty());
        let c = t.tick(&[sample("a", "working", false)], now + 630_000, &mut id);
        assert_eq!(c[0].start, now + 600_000);
    }

    #[test]
    fn resume_after_restart() {
        let s = Span { id: "x".into(), agent_id: "a".into(), agent_name: "A".into(), project: "/p/a".into(), kind: "working".into(), start: 0, end: 100_000, manual: false, note: String::new() };
        let mut t = Tracker::default();
        t.resume(&[s], 120_000);
        let c = t.tick(&[sample("a", "working", false)], 130_000, &mut || "new".into());
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].id.as_str(), c[0].start, c[0].end), ("x", 0, 130_000));
    }

    #[test]
    fn reports_and_csv() {
        let mk = |agent: &str, project: &str, kind: &str, start: i64, end: i64| Span {
            id: format!("{agent}{start}"),
            agent_id: agent.into(),
            agent_name: agent.to_uppercase(),
            project: project.into(),
            kind: kind.into(),
            start,
            end,
            manual: kind == "manual",
            note: if kind == "manual" { "review, notes".into() } else { String::new() },
        };
        let h = 3_600_000;
        let spans = vec![mk("a", "/x", "working", 0, 2 * h), mk("a", "/x", "open", 0, 3 * h), mk("b", "/y", "waiting", h, 2 * h), mk("b", "/y", "manual", 30 * h, 31 * h)];
        let days = vec![(0, 24 * h), (24 * h, 48 * h)];
        let r = report(&spans, &days, "");
        assert_eq!(r.total.working, 2 * h);
        assert_eq!(r.total.open, 3 * h);
        assert_eq!(r.total.work(), 3 * h);
        assert_eq!(r.projects[0].0, "/x");
        assert_eq!(r.days, vec![(0, 2 * h, 3 * h), (24 * h, h, 0)]);
        let only_y = report(&spans, &days, "/y");
        assert_eq!(only_y.total.live(), h);
        // cut to the range
        assert_eq!(report(&spans, &[(h, 24 * h)], "").total.working, h);
        let c = csv(&spans, &days, "");
        assert!(c.starts_with("date,start,end,minutes,project,agent,kind,note\n"));
        assert!(c.contains(",120.0,/x,A,working,"));
        assert!(c.contains("\"review, notes\""));
        assert!(c.contains("/x,A,120,0,0,180,0"));
        assert_eq!(minutes_of(&spans, "b", 0, 48 * h), 60);
        assert_eq!(hm(3 * h + 5 * 60_000), "3 h 05");
        let back = Span::from_json(&spans[0].to_json()).unwrap();
        assert_eq!(back, spans[0]);
    }

    #[test]
    fn local_days() {
        let now = super::super::timefmt::now_ms();
        let d = days_between(now - 6 * 86_400_000, now);
        assert_eq!(d.len(), 7);
        assert!(d.windows(2).all(|w| w[0].1 == w[1].0));
        let ws = week_start(now);
        assert!(ws <= now && now - ws < 8 * 86_400_000);
        assert_eq!(super::super::timefmt::local(ws).0.wday, 1);
    }
}
