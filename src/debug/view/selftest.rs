//! A scripted check of the menu without a window: `NEXIMUS_DEBUG_SELFTEST=<dir> NEXIMUS_VIEW=debug neximus --test`
//! (with NEXIMUS_DATA on a copy of the data). `<dir>` holds t.c built as `t` (gcc -g); when `<dir>/.venv` has
//! debugpy, t.py is debugged too. It debugs them through the real screens and prints one `debug-selftest:` line per
//! step; it also follows a log file it writes.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::debugcore::launch;
use super::session::{self, Run};
use super::{logview, panes, st};
use raven::*;
use serde_json::json;
use std::time::{Duration, Instant};

fn pump(until: impl Fn() -> bool, secs: f64) -> bool {
    let t = Instant::now();
    while t.elapsed().as_secs_f64() < secs {
        if until() {
            return true;
        }
        unsafe { Rdraw_frame() };
        std::thread::sleep(Duration::from_millis(5));
    }
    until()
}

fn say(s: &str) {
    println!("debug-selftest: {s}");
}

fn stopped() -> bool {
    session::state() == Some(Run::Stopped) && st(|s| s.sess.as_ref().is_some_and(|x| !x.frames.is_empty()))
}

fn top() -> String {
    st(|s| s.sess.as_ref().and_then(|x| x.frames.get(x.frame).map(|f| format!("{} {}:{}", f.name, std::path::Path::new(&f.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), f.line)))).unwrap_or_default()
}

fn vars_text() -> String {
    st(|s| {
        s.sess
            .as_ref()
            .map(|x| {
                x.vars
                    .iter()
                    .map(|sc| format!("{}[{}]", sc.name, sc.children.iter().flatten().map(|v| format!("{}={}", v.name, v.value)).collect::<Vec<_>>().join(", ")))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    })
}

fn vars_loaded() -> bool {
    st(|s| s.sess.as_ref().is_some_and(|x| !x.vars.is_empty() && x.vars.iter().filter(|v| v.expanded).all(|v| v.children.is_some())))
}

fn pick(name: &str) {
    st(|s| s.proj.last_config = name.to_string());
    super::load_configs();
}

fn ended() -> bool {
    !session::has_session()
}

pub fn run(dir: &str) {
    let dir = dir.trim_end_matches('/').to_string();
    super::set_project(&dir);
    say(&format!("project {} ({} configurations before)", dir, st(|s| s.configs.len())));
    let c = format!("{dir}/t.c");
    // a launch configuration saved through the same code as the dialog, with a comment kept
    let _ = crate::os::fs::create_dir_all(format!("{dir}/.vscode"));
    let _ = crate::os::fs::write(format!("{dir}/.vscode/launch.json"), "{\n  // made by the self test\n  \"version\": \"0.2.0\",\n  \"configurations\": [],\n}\n");
    let r = launch::save(&dir, None, &json!({"name": "C test", "type": "cppdbg", "request": "launch", "program": "${workspaceFolder}/t", "args": ["one"], "cwd": "${workspaceFolder}", "environment": [{"name": "NX_SELFTEST", "value": "1"}]}));
    say(&format!("saved launch.json: {r:?}"));
    pick("C test");
    say(&format!("configurations: {:?}", st(|s| s.configs.iter().map(|c| c["name"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>())));
    panes::open_source(&c, None);
    pump(|| st(|s| s.src.path == c && !s.src.lines.is_empty()), 5.0);
    say(&format!("source lines: {}", st(|s| s.src.lines.len())));
    // breakpoints: one in add(), one with a condition in the loop
    panes::toggle_bp(3);
    panes::toggle_bp(8);
    st(|s| {
        if let Some(i) = s.proj.find(&c, 8) {
            s.proj.breakpoints[i].condition = "i == 2".into();
        }
    });
    super::save_project();
    say(&format!("breakpoints: {:?}", st(|s| s.proj.breakpoints.iter().map(|b| format!("{}:{} {}", b.line, b.enabled, b.condition)).collect::<Vec<_>>())));
    st(|s| s.proj.watches = vec!["total".into(), "a + b".into()]);
    session::start_picked();
    let ok = pump(stopped, 20.0);
    say(&format!("stopped={ok} at {} status=\"{}\"", top(), unsafe { text(Rlabel_get_text(super::w("debug.status"))) }));
    pump(vars_loaded, 5.0);
    say(&format!("variables: {}", vars_text()));
    pump(|| st(|s| s.watch_vals.iter().all(|w| !w.0.is_empty())), 5.0);
    say(&format!("watches: {:?}", st(|s| s.watch_vals.clone())));
    say(&format!("stack: {:?}", st(|s| s.sess.as_ref().map(|x| x.frames.iter().map(|f| f.name.clone()).collect::<Vec<_>>()).unwrap_or_default())));
    say(&format!("bp verified: {:?}", st(|s| s.sess.as_ref().map(|x| x.verified.values().map(|v| v.0).collect::<Vec<_>>()).unwrap_or_default())));
    // set a value (b of add) and read it back
    let path = st(|s| {
        let x = s.sess.as_ref()?;
        x.vars.iter().enumerate().find_map(|(i, sc)| sc.children.as_ref()?.iter().position(|v| v.name == "b").map(|j| vec![i, j]))
    });
    if let Some(p) = path {
        session::set_value(p, "40".into());
        pump(|| vars_text().contains("b=40"), 5.0);
        say(&format!("after set b=40: {}", vars_text()));
    }
    // the REPL: an expression in gdb's REPL is evaluated as a watch
    let got = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let g2 = got.clone();
    session::evaluate("a * 10", "repl", move |v, e| *g2.lock().unwrap() = format!("{v} (error={e})"));
    pump(|| !got.lock().unwrap().is_empty(), 5.0);
    say(&format!("repl a * 10 → {}", got.lock().unwrap()));
    // the prompt an agent would get
    let p = session::stopped_prompt().unwrap_or_default();
    say(&format!("agent prompt: {} lines, has stack={} has locals={}", p.lines().count(), p.contains("Call stack"), p.contains("Variables:")));
    // step out of add, then over a line
    session::step("stepOut");
    pump(|| stopped() && top().starts_with("main"), 10.0);
    say(&format!("after step out: {}", top()));
    session::step("next");
    pump(stopped, 10.0);
    say(&format!("after step over: {}", top()));
    // remove the breakpoint of add: the conditional one stops when i == 2
    panes::toggle_bp(3);
    session::step("continue");
    pump(|| stopped() && top().contains(":8"), 10.0);
    pump(vars_loaded, 5.0);
    say(&format!("conditional stop at {} with {}", top(), vars_text()));
    session::step("continue");
    pump(ended, 15.0);
    let out: Vec<String> = st(|s| s.console.iter().filter(|c| c.0 <= 1).map(|c| c.1.clone()).collect());
    say(&format!("ended={} program output: {:?}", ended(), out));
    // restart and stop
    session::start_picked();
    pump(stopped, 20.0);
    session::stop();
    pump(ended, 10.0);
    say(&format!("stop: ended={}", ended()));

    // Python through debugpy, when the project has a virtualenv with it
    let py = format!("{dir}/t.py");
    if std::path::Path::new(&format!("{dir}/.venv/bin/python")).nx_exists() && std::path::Path::new(&py).nx_exists() {
        let _ = launch::save(&dir, None, &json!({"name": "Py test", "type": "debugpy", "request": "launch", "program": "${file}", "justMyCode": true}));
        panes::open_source(&py, None);
        pump(|| st(|s| s.src.path == py && !s.src.lines.is_empty()), 5.0);
        pick("Py test");
        panes::toggle_bp(4);
        session::start_picked();
        let ok = pump(stopped, 30.0);
        pump(vars_loaded, 5.0);
        say(&format!("python stopped={ok} at {} vars: {}", top(), vars_text().chars().take(300).collect::<String>()));
        session::step("continue");
        let ended_ok = pump(|| ended() || (stopped() && top().contains("boom")), 20.0);
        say(&format!("python after continue: ended={} stopped={} at {} exception={:?}", ended(), stopped(), top(), st(|s| s.sess.as_ref().map(|x| x.exception.clone()))));
        let _ = ended_ok;
        if !ended() {
            session::stop();
            pump(ended, 10.0);
        }
        let out: Vec<String> = st(|s| s.console.iter().rev().take(12).map(|c| c.1.clone()).collect());
        say(&format!("python console tail: {:?}", out));
    } else {
        say("python: skipped (no .venv with debugpy)");
    }

    // the log viewer: a file followed, levels, a filter
    let log = format!("{dir}/app.log");
    let _ = crate::os::fs::write(&log, "2024-11-16T10:00:00Z INFO started\n2024-11-16T10:00:02Z ERROR boom\n    at main()\n");
    st(|s| s.logs.started = true);
    logview::add_source(super::super::debugcore::sources::Kind::File(log.clone()));
    pump(|| st(|s| s.logs.buf.entries.len() >= 3), 5.0);
    {
        use std::io::Write;
        let mut f = crate::os::fs::OpenOptions::new().append(true).open(&log).unwrap();
        let _ = writeln!(f, "2024-11-16T10:00:01Z WARN late but earlier");
    }
    pump(|| st(|s| s.logs.buf.entries.len() >= 4), 5.0);
    for _ in 0..3 {
        logview::tick();
        unsafe { Rdraw_frame() };
    }
    say(&format!("log entries (time order): {:?}", st(|s| s.logs.buf.entries.iter().map(|e| format!("{:?} {}", e.level, e.text)).collect::<Vec<_>>())));
    st(|s| {
        let _ = s.logs.filter.set_text("boom|late", true);
    });
    st(|s| s.logs.dirty = true);
    logview::tick();
    say(&format!("shown with regex boom|late: {}", st(|s| s.logs.shown.len())));
    let _ = crate::os::fs::remove_file(&log);
}
