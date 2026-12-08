//! The HTTP load test: virtual users (threads) sending one request again and again, started over a ramp-up, for a
//! duration or a number of requests. Live numbers per second (requests, errors, latency), percentiles, status codes
//! and errors by kind; a summary kept to compare runs.
use super::client::{self, HttpReq};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Config {
    pub req: HttpReq,
    pub users: usize,
    /// seconds; 0 when `count` decides
    pub duration_s: f64,
    /// total requests; 0 when the duration decides
    pub count: u64,
    pub ramp_s: f64,
    /// pause of each user between its requests
    pub think_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Second {
    pub requests: u64,
    pub errors: u64,
    pub latency_sum: f64,
    pub users: usize,
    pub latencies: Vec<f64>,
}

#[derive(Default)]
struct Shared {
    seconds: Vec<Second>,
    latencies: Vec<f64>,
    statuses: BTreeMap<u16, u64>,
    errors: BTreeMap<String, u64>,
    bytes: u64,
}

pub struct Run {
    pub cfg: Config,
    pub started: Instant,
    pub stop: Arc<AtomicBool>,
    sent: Arc<AtomicU64>,
    active: Arc<AtomicUsize>,
    shared: Arc<Mutex<Shared>>,
    finished: Arc<AtomicBool>,
}

/// Nearest-rank percentile of sorted values.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub requests: u64,
    pub errors: u64,
    pub seconds: f64,
    pub rps: f64,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
    pub p50: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub statuses: BTreeMap<u16, u64>,
    pub errors_by_kind: BTreeMap<String, u64>,
    pub bytes: u64,
    pub users: usize,
}

pub fn summarize(latencies: &[f64], errors: u64, seconds: f64) -> Summary {
    let mut s: Vec<f64> = latencies.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let requests = s.len() as u64 + errors;
    Summary {
        requests,
        errors,
        seconds,
        rps: if seconds > 0.0 { requests as f64 / seconds } else { 0.0 },
        mean: if s.is_empty() { 0.0 } else { s.iter().sum::<f64>() / s.len() as f64 },
        min: s.first().copied().unwrap_or(0.0),
        max: s.last().copied().unwrap_or(0.0),
        p50: percentile(&s, 50.0),
        p90: percentile(&s, 90.0),
        p95: percentile(&s, 95.0),
        p99: percentile(&s, 99.0),
        ..Default::default()
    }
}

impl Summary {
    pub fn to_json(&self, name: &str, url: &str) -> Value {
        json!({"id": crate::agents::uuid(), "name": name, "url": url, "at": crate::agents::iso(super::vars::now_ms()),
               "requests": self.requests, "errors": self.errors, "seconds": self.seconds, "rps": self.rps, "mean": self.mean,
               "min": self.min, "max": self.max, "p50": self.p50, "p90": self.p90, "p95": self.p95, "p99": self.p99, "users": self.users,
               "bytes": self.bytes, "statuses": self.statuses.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
               "errorsByKind": self.errors_by_kind})
    }
    pub fn from_json(v: &Value) -> Summary {
        let f = |k: &str| v[k].as_f64().unwrap_or(0.0);
        Summary {
            requests: v["requests"].as_u64().unwrap_or(0),
            errors: v["errors"].as_u64().unwrap_or(0),
            seconds: f("seconds"),
            rps: f("rps"),
            mean: f("mean"),
            min: f("min"),
            max: f("max"),
            p50: f("p50"),
            p90: f("p90"),
            p95: f("p95"),
            p99: f("p99"),
            statuses: v["statuses"].as_object().into_iter().flatten().filter_map(|(k, x)| Some((k.parse().ok()?, x.as_u64()?))).collect(),
            errors_by_kind: v["errorsByKind"].as_object().into_iter().flatten().filter_map(|(k, x)| Some((k.clone(), x.as_u64()?))).collect(),
            bytes: v["bytes"].as_u64().unwrap_or(0),
            users: v["users"].as_u64().unwrap_or(0) as usize,
        }
    }
}

/// How a run compares with another: (label, this, other, change in %, better?).
pub fn compare(a: &Summary, b: &Summary) -> Vec<(String, f64, f64, f64, bool)> {
    let pct = |x: f64, y: f64| if y == 0.0 { 0.0 } else { (x - y) / y * 100.0 };
    let err_rate = |s: &Summary| if s.requests == 0 { 0.0 } else { s.errors as f64 / s.requests as f64 * 100.0 };
    vec![
        ("Requests/s".into(), a.rps, b.rps, pct(a.rps, b.rps), a.rps >= b.rps),
        ("Mean (ms)".into(), a.mean, b.mean, pct(a.mean, b.mean), a.mean <= b.mean),
        ("p50 (ms)".into(), a.p50, b.p50, pct(a.p50, b.p50), a.p50 <= b.p50),
        ("p90 (ms)".into(), a.p90, b.p90, pct(a.p90, b.p90), a.p90 <= b.p90),
        ("p95 (ms)".into(), a.p95, b.p95, pct(a.p95, b.p95), a.p95 <= b.p95),
        ("p99 (ms)".into(), a.p99, b.p99, pct(a.p99, b.p99), a.p99 <= b.p99),
        ("Errors (%)".into(), err_rate(a), err_rate(b), err_rate(a) - err_rate(b), err_rate(a) <= err_rate(b)),
    ]
}

impl Run {
    pub fn start(cfg: Config) -> Run {
        let run = Run {
            cfg: cfg.clone(),
            started: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            sent: Arc::new(AtomicU64::new(0)),
            active: Arc::new(AtomicUsize::new(0)),
            shared: Arc::new(Mutex::new(Shared::default())),
            finished: Arc::new(AtomicBool::new(false)),
        };
        let users = cfg.users.clamp(1, 1000);
        let (stop, sent, active, shared, finished) = (run.stop.clone(), run.sent.clone(), run.active.clone(), run.shared.clone(), run.finished.clone());
        let started = run.started;
        std::thread::spawn(move || {
            let mut handles = vec![];
            for u in 0..users {
                let delay = if users > 1 { cfg.ramp_s * u as f64 / (users - 1) as f64 } else { 0.0 };
                // wait for this user's turn in the ramp-up
                while started.elapsed().as_secs_f64() < delay && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let (cfg, stop, sent, active, shared) = (cfg.clone(), stop.clone(), sent.clone(), active.clone(), shared.clone());
                active.fetch_add(1, Ordering::Relaxed);
                handles.push(std::thread::spawn(move || {
                    loop {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if cfg.duration_s > 0.0 && started.elapsed().as_secs_f64() >= cfg.duration_s {
                            break;
                        }
                        if cfg.count > 0 && sent.fetch_add(1, Ordering::Relaxed) >= cfg.count {
                            break;
                        }
                        let t0 = Instant::now();
                        let r = client::send(&cfg.req, None);
                        let lat = t0.elapsed().as_secs_f64() * 1000.0;
                        let sec = started.elapsed().as_secs() as usize;
                        let n_active = active.load(Ordering::Relaxed);
                        let mut sh = shared.lock().unwrap();
                        while sh.seconds.len() <= sec {
                            sh.seconds.push(Second::default());
                        }
                        let s = &mut sh.seconds[sec];
                        s.requests += 1;
                        s.users = s.users.max(n_active);
                        match r {
                            Ok(resp) => {
                                s.latency_sum += lat;
                                s.latencies.push(lat);
                                sh.latencies.push(lat);
                                *sh.statuses.entry(resp.status).or_default() += 1;
                                sh.bytes += resp.wire_size as u64;
                            }
                            Err(e) => {
                                s.errors += 1;
                                *sh.errors.entry(e.kind.to_string()).or_default() += 1;
                            }
                        }
                        drop(sh);
                        if cfg.think_ms > 0 {
                            std::thread::sleep(Duration::from_millis(cfg.think_ms));
                        }
                    }
                    active.fetch_sub(1, Ordering::Relaxed);
                }));
            }
            for h in handles {
                let _ = h.join();
            }
            finished.store(true, Ordering::Relaxed);
        });
        run
    }

    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn active_users(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    /// (requests/s, mean latency ms, p95 ms, users) for each second so far.
    pub fn series(&self) -> Vec<(f64, f64, f64, usize)> {
        let sh = self.shared.lock().unwrap();
        sh.seconds
            .iter()
            .map(|s| {
                let ok = s.requests - s.errors;
                let mut l = s.latencies.clone();
                l.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                (s.requests as f64, if ok > 0 { s.latency_sum / ok as f64 } else { 0.0 }, percentile(&l, 95.0), s.users)
            })
            .collect()
    }

    pub fn summary(&self) -> Summary {
        let sh = self.shared.lock().unwrap();
        let errors: u64 = sh.errors.values().sum();
        let mut s = summarize(&sh.latencies, errors, self.started.elapsed().as_secs_f64().min(if self.cfg.duration_s > 0.0 { self.cfg.duration_s.max(0.001) } else { f64::MAX }));
        s.statuses = sh.statuses.clone();
        s.errors_by_kind = sh.errors.clone();
        s.bytes = sh.bytes;
        s.users = self.cfg.users;
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let v: Vec<f64> = (1..=100).map(|x| x as f64).collect();
        assert_eq!((percentile(&v, 50.0), percentile(&v, 90.0), percentile(&v, 99.0), percentile(&v, 100.0)), (50.0, 90.0, 99.0, 100.0));
        assert_eq!(percentile(&[5.0], 99.0), 5.0);
        assert_eq!(percentile(&[], 50.0), 0.0);
        let s = summarize(&[10.0, 20.0, 30.0, 40.0], 1, 2.0);
        assert_eq!((s.requests, s.rps, s.mean, s.p50, s.p99), (5, 2.5, 25.0, 20.0, 40.0));
        let c = compare(&Summary { rps: 110.0, p95: 90.0, ..Default::default() }, &Summary { rps: 100.0, p95: 100.0, ..Default::default() });
        assert_eq!(c[0].3.round(), 10.0);
        assert!(c[0].4 && c[4].4);
        let back = Summary::from_json(&s.to_json("x", "u"));
        assert_eq!(back.p50, s.p50);
    }

    #[test]
    fn runs_against_the_mock_server() {
        let srv = super::super::mock::start("127.0.0.1", 0, vec![], |_| {}).unwrap();
        let req = HttpReq { method: "GET".into(), url: format!("http://127.0.0.1:{}/x", srv.port), timeout_ms: 5000, ..Default::default() };
        let run = Run::start(Config { req, users: 4, duration_s: 0.0, count: 40, ramp_s: 0.1, think_ms: 0 });
        let t = Instant::now();
        while !run.finished() && t.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = run.summary();
        assert_eq!(s.requests, 40);
        assert_eq!(s.statuses.get(&200), Some(&40));
        assert!(s.p99 >= s.p50);
        assert!(!run.series().is_empty());
    }
}
