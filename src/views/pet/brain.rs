//! What the pet feels and says, from the agents' states. No widgets and no clock of its own (the time is given), so
//! that it can be tested; mobile/flutter/lib/pet/brain.dart is the same in Dart: change both.
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mood {
    Idle,
    /// an agent works
    Working,
    /// an agent waits for the user
    Waiting,
    /// an agent just finished its turn
    Done,
    /// an agent's CLI just ended
    Error,
    Sleep,
    Drag,
    Love,
}

/// An agent as the pet sees it; STATUS is workspace::status_label's.
pub struct Seen {
    pub id: String,
    pub name: String,
    pub status: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bubble {
    pub text: String,
    pub agent: String,
}

struct Track {
    status: &'static str,
    since: f64,
    /// it worked long enough before it stopped, and its end was not told yet
    pending: bool,
}

/// A turn shorter than this is not told (a CLI that only redrew its screen).
const WORKED: f64 = 5.0;
/// "your turn" must last this long: between two tools an agent is silent for a moment.
const SETTLED: f64 = 2.0;
const BUBBLE: f64 = 7.0;
const SLEEP: f64 = 180.0;

#[derive(Default)]
pub struct Brain {
    tracks: HashMap<String, Track>,
    flash: Option<(Mood, f64)>,
    queue: VecDeque<Bubble>,
    bubble: Option<(Bubble, f64)>,
    working: bool,
    waiting: bool,
    calm_since: f64,
}

pub fn short(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_string();
    }
    format!("{}…", name.chars().take(max - 1).collect::<String>().trim_end())
}

impl Brain {
    /// Looks at the agents at NOW (seconds). WATCHED is the agent the user looks at: its end needs no bubble.
    pub fn look(&mut self, now: f64, agents: &[Seen], watched: Option<&str>) {
        self.tracks.retain(|id, _| agents.iter().any(|a| &a.id == id));
        for a in agents {
            let Some(t) = self.tracks.get_mut(&a.id) else {
                self.tracks.insert(a.id.clone(), Track { status: a.status, since: now, pending: false });
                continue;
            };
            if t.status != a.status {
                let worked = t.status == "working" && now - t.since >= WORKED;
                let live = matches!(t.status, "working" | "your turn" | "running");
                t.pending = a.status == "your turn" && (worked || t.pending);
                if a.status == "exited" && live {
                    self.flash = Some((Mood::Error, now + 6.0));
                    self.queue.push_back(Bubble { text: format!("{} exited", short(&a.name, 22)), agent: a.id.clone() });
                }
                t.status = a.status;
                t.since = now;
            }
            if t.pending && now - t.since >= SETTLED {
                t.pending = false;
                self.flash = Some((Mood::Done, now + 4.0));
                if watched != Some(a.id.as_str()) {
                    self.queue.push_back(Bubble { text: format!("{}: your turn", short(&a.name, 22)), agent: a.id.clone() });
                }
            }
        }
        self.working = agents.iter().any(|a| a.status == "working");
        self.waiting = agents.iter().any(|a| a.status == "your turn");
        if self.working || self.flash.is_some() {
            self.calm_since = now;
        }
    }

    /// The user touched the pet: awake.
    pub fn touch(&mut self, now: f64) {
        self.calm_since = now;
    }

    pub fn love(&mut self, now: f64) {
        self.calm_since = now;
        self.flash = Some((Mood::Love, now + 2.5));
    }

    pub fn mood(&mut self, now: f64) -> Mood {
        if let Some((m, until)) = self.flash {
            if now < until {
                return m;
            }
            self.flash = None;
        }
        if self.working {
            Mood::Working
        } else if now - self.calm_since > SLEEP {
            Mood::Sleep
        } else if self.waiting {
            Mood::Waiting
        } else {
            Mood::Idle
        }
    }

    /// The bubble to show now: one after the other, a few seconds each.
    pub fn bubble(&mut self, now: f64) -> Option<Bubble> {
        if self.bubble.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.bubble = None;
        }
        if self.bubble.is_none() {
            self.bubble = self.queue.pop_front().map(|b| (b, now + BUBBLE));
        }
        self.bubble.as_ref().map(|(b, _)| b.clone())
    }

    pub fn dismiss(&mut self) {
        self.bubble = None;
    }

    /// The agent a click opens: the bubble's, else one that waits, else one that works.
    pub fn target(&self, agents: &[Seen]) -> Option<String> {
        let of = |s: &str| agents.iter().find(|a| a.status == s).map(|a| a.id.clone());
        self.bubble.as_ref().map(|(b, _)| b.agent.clone()).or_else(|| of("your turn")).or_else(|| of("working"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(status: &'static str) -> Vec<Seen> {
        vec![Seen { id: "1".into(), name: "Api".into(), status }]
    }

    #[test]
    fn a_finished_turn_is_told_once() {
        let mut b = Brain::default();
        b.look(0.0, &a("working"), None);
        assert_eq!(b.mood(1.0), Mood::Working);
        b.look(10.0, &a("your turn"), None);
        assert_eq!(b.bubble(10.0), None, "not settled yet");
        b.look(12.5, &a("your turn"), None);
        assert_eq!(b.mood(12.5), Mood::Done);
        assert_eq!(b.bubble(12.5).unwrap().text, "Api: your turn");
        assert_eq!(b.target(&a("your turn")).as_deref(), Some("1"));
        b.look(13.0, &a("your turn"), None);
        assert_eq!(b.bubble(30.0), None);
        assert_eq!(b.mood(30.0), Mood::Waiting);
    }

    #[test]
    fn short_work_and_pauses_are_silent() {
        let mut b = Brain::default();
        b.look(0.0, &a("working"), None);
        b.look(2.0, &a("your turn"), None);
        b.look(9.0, &a("your turn"), None);
        assert_eq!(b.bubble(9.0), None);
        // a pause between two tools
        b.look(10.0, &a("working"), None);
        b.look(20.0, &a("your turn"), None);
        b.look(21.0, &a("working"), None);
        b.look(24.0, &a("working"), None);
        assert_eq!(b.bubble(24.0), None);
    }

    #[test]
    fn exit_watched_agent_and_sleep() {
        let mut b = Brain::default();
        b.look(0.0, &a("exited"), None);
        assert_eq!(b.bubble(0.0), None, "it had ended before");
        b.look(1.0, &a("running"), None);
        b.look(2.0, &a("exited"), None);
        assert_eq!(b.mood(2.0), Mood::Error);
        assert_eq!(b.bubble(2.0).unwrap().text, "Api exited");
        b.dismiss();
        b.look(10.0, &a("working"), Some("1"));
        b.look(20.0, &a("your turn"), Some("1"));
        b.look(23.0, &a("your turn"), Some("1"));
        assert_eq!(b.mood(23.0), Mood::Done);
        assert_eq!(b.bubble(23.0), None, "the user looks at it");
        assert_eq!(b.mood(23.0 + 200.0), Mood::Sleep);
        b.love(223.0);
        assert_eq!(b.mood(224.0), Mood::Love);
        assert_eq!(b.mood(230.0), Mood::Waiting);
    }
}
