//! The DAP client against the real gdb (`gdb -i dap`, gdb 14+): a small C program built with gcc -g is launched,
//! stopped at a conditional breakpoint, inspected (stack, scopes, variables, evaluate, setVariable) and run to its
//! end. Skipped when gcc or a DAP-capable gdb is missing.
use super::adapters;
use super::dap::{initialize_args, Client, Incoming};
use serde_json::{json, Value};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

const SRC: &str = r#"#include <stdio.h>
int add(int a, int b) { int s = a + b; return s; }
int main(void) {
    int total = 0;
    for (int i = 0; i < 4; i++) {
        total = add(total, i);
        printf("i=%d total=%d\n", i, total);
    }
    return total == 6 ? 0 : 3;
}
"#;

fn wait_event(rx: &mpsc::Receiver<Incoming>, name: &str, out: &mut Vec<String>) -> Option<Value> {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Incoming::Event(e, b)) => {
                if e == "output" {
                    out.push(b["output"].as_str().unwrap_or("").to_string());
                }
                if e == name {
                    return Some(b);
                }
            }
            Ok(Incoming::Closed(_)) => return None,
            _ => {}
        }
    }
    None
}

#[test]
fn gdb_dap_session() {
    let has = |p: &str| crate::agents::which(p).is_some();
    if !has("gcc") || !has("gdb") {
        eprintln!("skipped: gcc or gdb missing");
        return;
    }
    let dir = std::env::temp_dir().join(format!("nxdbg-gdb-{}", std::process::id()));
    let _ = crate::os::fs::remove_dir_all(&dir);
    crate::os::fs::create_dir_all(&dir).unwrap();
    let c = dir.join("t.c");
    crate::os::fs::write(&c, SRC).unwrap();
    let bin = dir.join("t");
    let ok = crate::os::process::Command::new("gcc").args(["-g", "-O0", "-o"]).arg(&bin).arg(&c).status().map(|s| s.success()).unwrap_or(false);
    assert!(ok, "gcc failed");
    let project = dir.to_string_lossy().into_owned();
    let t = match adapters::transport("gdb", &project, &Value::Null) {
        Ok(t) => t,
        Err(m) => {
            eprintln!("skipped: {}", m.text);
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let client = Client::start(t, move |m| {
        let _ = tx.lock().unwrap().send(m);
    })
    .unwrap();
    let caps = client.request_wait("initialize", initialize_args("gdb"), Duration::from_secs(20)).unwrap();
    assert_eq!(caps["supportsConfigurationDoneRequest"], true);
    let cfg = json!({"type": "cppdbg", "request": "launch", "program": bin.to_string_lossy(), "cwd": project});
    let args = adapters::request_args("gdb", &cfg, &project);
    let (ltx, lrx) = mpsc::channel();
    client.request("launch", args, move |r| {
        let _ = ltx.send(r);
    });
    let mut out = Vec::new();
    wait_event(&rx, "initialized", &mut out).expect("initialized");
    let bps = client
        .request_wait("setBreakpoints", json!({"source": {"path": c.to_string_lossy()}, "breakpoints": [{"line": 6, "condition": "i == 2"}]}), Duration::from_secs(10))
        .unwrap();
    assert_eq!(bps["breakpoints"].as_array().unwrap().len(), 1);
    client.request_wait("setExceptionBreakpoints", json!({"filters": []}), Duration::from_secs(10)).unwrap();
    client.request_wait("configurationDone", Value::Null, Duration::from_secs(10)).unwrap();
    lrx.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
    let stop = wait_event(&rx, "stopped", &mut out).expect("stopped");
    let thread = stop["threadId"].as_i64().unwrap();
    let st = client.request_wait("stackTrace", json!({"threadId": thread, "startFrame": 0, "levels": 20}), Duration::from_secs(10)).unwrap();
    let frame = &st["stackFrames"][0];
    assert_eq!(frame["name"], "main");
    assert_eq!(frame["line"], 6);
    let fid = frame["id"].as_i64().unwrap();
    let scopes = client.request_wait("scopes", json!({"frameId": fid}), Duration::from_secs(10)).unwrap();
    let locals = scopes["scopes"].as_array().unwrap().iter().find(|s| s["name"] == "Locals").unwrap()["variablesReference"].as_i64().unwrap();
    let vars = client.request_wait("variables", json!({"variablesReference": locals}), Duration::from_secs(10)).unwrap();
    let get = |vars: &Value, n: &str| vars["variables"].as_array().unwrap().iter().find(|v| v["name"] == n).map(|v| v["value"].as_str().unwrap_or("").to_string());
    assert_eq!(get(&vars, "i").as_deref(), Some("2"), "the condition held: {vars}");
    assert_eq!(get(&vars, "total").as_deref(), Some("1"));
    // an expression, as a watch (gdb's REPL runs commands)
    let ev = client.request_wait("evaluate", json!({"expression": "total + i * 10", "frameId": fid, "context": "watch"}), Duration::from_secs(10)).unwrap();
    assert_eq!(ev["result"], "21");
    let e = client.request_wait("evaluate", json!({"expression": "total + 1", "frameId": fid, "context": "repl"}), Duration::from_secs(10));
    if let Err(e) = e {
        assert!(adapters::repl_retry_as_watch("gdb", &e), "{e}");
    }
    // change a value: the program ends differently (exit code 3)
    client.request_wait("setVariable", json!({"variablesReference": locals, "name": "total", "value": "100"}), Duration::from_secs(10)).unwrap();
    let vars = client.request_wait("variables", json!({"variablesReference": locals}), Duration::from_secs(10)).unwrap();
    assert_eq!(get(&vars, "total").as_deref(), Some("100"));
    client.request_wait("setBreakpoints", json!({"source": {"path": c.to_string_lossy()}, "breakpoints": []}), Duration::from_secs(10)).unwrap();
    client.request_wait("continue", json!({"threadId": thread}), Duration::from_secs(10)).unwrap();
    let exited = wait_event(&rx, "exited", &mut out).expect("exited");
    assert_eq!(exited["exitCode"], 3);
    let all = out.join("");
    assert!(all.contains("i=3 total=105"), "output: {all}");
    let _ = client.request_wait("disconnect", json!({"terminateDebuggee": true}), Duration::from_secs(5));
    client.kill();
    let _ = crate::os::fs::remove_dir_all(&dir);
}
