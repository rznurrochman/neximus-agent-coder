//! When the guard warns, pauses and resumes: a small state machine over the memory readings, with hysteresis (a
//! pause happens at most every PAUSE_GAP while critical; a resume needs RESUME_HOLD of safe readings first, and the
//! next one RESUME_GAP more, oldest first).
use super::config::Thresholds;
use serde::Serialize;

pub const PAUSE_GAP_MS: i64 = 5_000;
pub const RESUME_HOLD_MS: i64 = 6_000;
pub const RESUME_GAP_MS: i64 = 8_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Critical,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Critical => "critical",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub ram: f64,
    pub swap: f64,
    /// memory PSI, full, avg10
    pub psi_full: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    None,
    /// pause the youngest heavy build tree
    Pause,
    /// resume the oldest paused tree
    Resume,
}

pub fn is_critical(t: &Thresholds, r: &Reading) -> bool {
    r.ram >= t.pause_ram || r.swap >= t.pause_swap || r.psi_full > t.pause_psi
}

pub fn is_warn(t: &Thresholds, r: &Reading) -> bool {
    r.ram >= t.warn_ram || r.swap >= t.warn_swap
}

/// Safe enough to resume: below both resume lines and with little memory stall.
pub fn is_safe(t: &Thresholds, r: &Reading) -> bool {
    r.ram < t.resume_ram && r.swap < t.resume_swap && r.psi_full < t.pause_psi / 2.0
}

#[derive(Clone, Debug, Default)]
pub struct Gate {
    safe_since: Option<i64>,
    last_pause: Option<i64>,
    last_resume: Option<i64>,
}

impl Gate {
    /// The level to show and what to do now. `paused`: how many trees the guard holds; `auto`: pausing is on.
    pub fn step(&mut self, t: &Thresholds, r: &Reading, now: i64, paused: usize, auto: bool) -> (Level, Decision) {
        let critical = is_critical(t, r);
        let safe = is_safe(t, r);
        if safe {
            self.safe_since.get_or_insert(now);
        } else {
            self.safe_since = None;
        }
        let level = if critical {
            Level::Critical
        } else if is_warn(t, r) || (paused > 0 && !safe) {
            Level::Warn
        } else {
            Level::Ok
        };
        let mut decision = Decision::None;
        if critical && auto {
            if self.last_pause.is_none_or(|at| now - at >= PAUSE_GAP_MS) {
                self.last_pause = Some(now);
                decision = Decision::Pause;
            }
        } else if paused > 0 && safe {
            let held = self.safe_since.is_some_and(|s| now - s >= RESUME_HOLD_MS);
            let spaced = self.last_resume.is_none_or(|at| now - at >= RESUME_GAP_MS);
            if held && spaced {
                self.last_resume = Some(now);
                decision = Decision::Resume;
            }
        }
        (level, decision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(ram: f64, swap: f64, psi: f64) -> Reading {
        Reading { ram, swap, psi_full: psi }
    }

    #[test]
    fn levels() {
        let t = Thresholds::default();
        let mut g = Gate::default();
        assert_eq!(g.step(&t, &r(50.0, 10.0, 0.0), 0, 0, true), (Level::Ok, Decision::None));
        assert_eq!(g.step(&t, &r(95.0, 10.0, 0.0), 1000, 0, true), (Level::Warn, Decision::None));
        assert_eq!(g.step(&t, &r(60.0, 80.0, 0.0), 2000, 0, true), (Level::Warn, Decision::None));
        assert_eq!(g.step(&t, &r(97.0, 10.0, 0.0), 3000, 0, true), (Level::Critical, Decision::Pause));
        assert_eq!(g.step(&t, &r(60.0, 90.0, 0.0), 3500, 0, true).0, Level::Critical);
        assert_eq!(g.step(&t, &r(60.0, 10.0, 20.5), 3600, 0, true).0, Level::Critical);
        // psi exactly at the line is not over it
        assert_eq!(is_critical(&t, &r(60.0, 10.0, 20.0)), false);
    }

    #[test]
    fn pause_spacing_and_no_auto() {
        let t = Thresholds::default();
        let mut g = Gate::default();
        assert_eq!(g.step(&t, &r(98.0, 0.0, 0.0), 0, 0, true).1, Decision::Pause);
        assert_eq!(g.step(&t, &r(98.0, 0.0, 0.0), 1500, 1, true).1, Decision::None);
        assert_eq!(g.step(&t, &r(98.0, 0.0, 0.0), 4999, 1, true).1, Decision::None);
        assert_eq!(g.step(&t, &r(98.0, 0.0, 0.0), 5000, 1, true).1, Decision::Pause);
        let mut g = Gate::default();
        assert_eq!(g.step(&t, &r(98.0, 0.0, 0.0), 0, 0, false), (Level::Critical, Decision::None));
    }

    #[test]
    fn hysteresis_resume_oldest_spaced() {
        let t = Thresholds::default();
        let mut g = Gate::default();
        g.step(&t, &r(98.0, 0.0, 0.0), 0, 0, true);
        // between resume and pause lines: nothing resumes, the level stays at warn while trees are held
        assert_eq!(g.step(&t, &r(93.0, 0.0, 0.0), 2000, 2, true), (Level::Warn, Decision::None));
        assert_eq!(g.step(&t, &r(91.0, 0.0, 0.0), 20_000, 2, true), (Level::Warn, Decision::None));
        // swap above its resume line keeps it held too
        assert_eq!(g.step(&t, &r(50.0, 76.0, 0.0), 21_000, 2, true).1, Decision::None);
        // safe: held for RESUME_HOLD first
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 30_000, 2, true), (Level::Ok, Decision::None));
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 35_999, 2, true).1, Decision::None);
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 36_000, 2, true).1, Decision::Resume);
        // the next one RESUME_GAP later
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 40_000, 1, true).1, Decision::None);
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 44_000, 1, true).1, Decision::Resume);
        // a spike resets the hold
        let mut g = Gate::default();
        g.step(&t, &r(80.0, 10.0, 0.0), 0, 1, true);
        g.step(&t, &r(92.0, 10.0, 0.0), 3000, 1, true);
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 7000, 1, true).1, Decision::None);
        assert_eq!(g.step(&t, &r(80.0, 10.0, 0.0), 13_000, 1, true).1, Decision::Resume);
        // a memory stall blocks resuming
        let mut g = Gate::default();
        g.step(&t, &r(50.0, 10.0, 15.0), 0, 1, true);
        assert_eq!(g.step(&t, &r(50.0, 10.0, 15.0), 60_000, 1, true).1, Decision::None);
    }

    #[test]
    fn resumes_even_when_auto_pause_is_off() {
        let t = Thresholds::default();
        let mut g = Gate::default();
        g.step(&t, &r(50.0, 0.0, 0.0), 0, 1, false);
        assert_eq!(g.step(&t, &r(50.0, 0.0, 0.0), 7000, 1, false).1, Decision::Resume);
    }
}
