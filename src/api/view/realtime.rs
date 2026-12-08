//! The WebSocket · SSE page: connect, send text or JSON, the messages with their time, close.
use super::super::apicore::ws::{self, Event, Out};
use super::{combo_get, enable, on_combo, on_table_select, scope_for, set_editor, st, table_add, table_fill, toast, toast_error, w};
use crate::rt;
use crate::ui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

#[derive(Default)]
pub struct RtSt {
    pub tx: Option<Sender<Out>>,
    pub sse_stop: Option<Arc<AtomicBool>>,
    /// (time ms, direction, text)
    pub log: Vec<(i64, String, String)>,
    pub generation: u64,
}

const LOG_KEPT: usize = 5000;

pub fn bind() {
    on_combo(w("api.rt.mode"), |i| {
        ui::visible(w("api.rt.send"), i == 0);
        let sse = i == 1;
        ui::set_attr(w("api.rt.url"), "Placeholder", if sse { "https://example.com/events   ·   {{variables}} work" } else { "wss://echo.example.com/socket   ·   {{variables}} work" });
    });
    on_table_select(w("api.rt.log"), |i| {
        let m = st(|s| s.rt.log.get(i.max(0) as usize).map(|x| x.2.clone()));
        if let Some(m) = m {
            let pretty = crate::views::tools::tools_core::http::pretty_json(&m).unwrap_or(m);
            set_editor(w("api.rt.view"), &pretty);
        }
    });
    ui::on_text_committed(w("api.rt.url"), |_| connect());
    rt::on("api.rt.connect", connect);
    rt::on("api.rt.close", close);
    rt::on("api.rt.clear", || {
        st(|s| s.rt.log.clear());
        table_fill(w("api.rt.log"), &[]);
        ui::set_text(w("api.rt.count"), "");
    });
    rt::on("api.rt.copy", || {
        let t: String = st(|s| s.rt.log.iter().map(|(t, d, m)| format!("{} {d} {m}", super::clock(*t))).collect::<Vec<_>>().join("\n"));
        ui::clipboard_set(&t);
        toast("Copied the messages.");
    });
    rt::on_arg("api.rt.send", |kind, _| send(kind));
}

fn log(dir: &str, text: &str) {
    let now = super::super::apicore::vars::now_ms();
    let one_line: String = text.replace('\n', " ⏎ ").chars().take(400).collect();
    st(|s| {
        s.rt.log.push((now, dir.to_string(), text.to_string()));
        if s.rt.log.len() > LOG_KEPT {
            s.rt.log.remove(0);
        }
    });
    let n = st(|s| s.rt.log.len());
    if n >= LOG_KEPT {
        // the table follows the log once it is full
        let rows: Vec<Vec<String>> = st(|s| s.rt.log.iter().map(|(t, d, m)| vec![super::clock(*t), d.clone(), m.replace('\n', " ⏎ ").chars().take(400).collect()]).collect());
        table_fill(w("api.rt.log"), &rows);
    } else {
        table_add(w("api.rt.log"), &[super::clock(now), dir.to_string(), one_line]);
    }
    unsafe { raven::Rtable_scroll_to_row(w("api.rt.log"), n as i32 - 1) };
    ui::set_text(w("api.rt.count"), &super::plural(n, "message"));
}

fn state(text: &str, connected: bool) {
    ui::set_text(w("api.rt.state"), text);
    enable(w("api.rt.connect"), !connected);
    enable(w("api.rt.close"), connected);
}

pub fn connect() {
    if st(|s| s.rt.tx.is_some() || s.rt.sse_stop.is_some()) {
        return;
    }
    let scope = scope_for(None);
    let url = scope.r(ui::input_text(w("api.rt.url")).trim());
    if url.is_empty() {
        toast_error("Type an address.");
        return;
    }
    let headers: Vec<(String, String)> = crate::views::tools::tools_core::http::parse_headers(&scope.r(&ui::editor_text(w("api.rt.headers"))));
    let sse = combo_get(w("api.rt.mode")) == 1;
    let gen = st(|s| {
        s.rt.generation += 1;
        s.rt.generation
    });
    state("Connecting…", true);
    if sse {
        let stop = Arc::new(AtomicBool::new(false));
        st(|s| s.rt.sse_stop = Some(stop.clone()));
        log("·", &format!("GET {url} (event stream)"));
        let url2 = if url.contains("://") { url.clone() } else { format!("http://{url}") };
        let opened = Arc::new(AtomicBool::new(false));
        ws::sse(&url2, headers, true, stop.clone(), move |ev| {
            let first = !opened.swap(true, Ordering::Relaxed);
            rt::post(move || {
                if st(|s| s.rt.generation) != gen {
                    return;
                }
                if first {
                    state("Streaming", true);
                }
                match ev {
                    Ok(e) => {
                        let head = if e.event == "message" { String::new() } else { format!("[{}] ", e.event) };
                        let id = if e.id.is_empty() { String::new() } else { format!(" (id {})", e.id) };
                        log("↓", &format!("{head}{}{id}", e.data));
                    }
                    Err(e) => {
                        log("✗", &e);
                        closed("Closed");
                    }
                }
            });
        });
        // the reader ends quietly when the server closes: watch the flag
        return;
    }
    let ws_url = if url.starts_with("ws://") || url.starts_with("wss://") {
        url.clone()
    } else if let Some(r) = url.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = url.strip_prefix("http://") {
        format!("ws://{r}")
    } else {
        format!("ws://{url}")
    };
    log("·", &format!("connecting to {ws_url}"));
    let conn = ws::connect(&ws_url, headers, true, move |ev| {
        rt::post(move || {
            if st(|s| s.rt.generation) != gen {
                return;
            }
            match ev {
                Event::Open(h) => {
                    let proto = h.iter().find(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-protocol")).map(|(_, v)| format!(" · {v}")).unwrap_or_default();
                    state(&format!("Connected{proto}"), true);
                    log("·", "connected");
                }
                Event::Text(t) => log("↓", &t),
                Event::Binary(b) => log("↓", &format!("(binary, {}) {}", crate::views::tools::tools_core::http::size(b.len()), b.iter().take(32).map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" "))),
                Event::Ping => {}
                Event::Closed(code, reason) => {
                    log("·", &format!("closed{}{}", code.map(|c| format!(" {c}")).unwrap_or_default(), if reason.is_empty() { String::new() } else { format!(": {reason}") }));
                    closed("Closed");
                }
                Event::Error(e) => {
                    log("✗", &e);
                    closed("Error");
                }
            }
        });
    });
    st(|s| s.rt.tx = Some(conn.tx));
}

fn closed(text: &str) {
    st(|s| {
        s.rt.tx = None;
        s.rt.sse_stop = None;
    });
    state(text, false);
}

pub fn close() {
    let (tx, stop) = st(|s| (s.rt.tx.take(), s.rt.sse_stop.take()));
    if let Some(tx) = tx {
        let _ = tx.send(Out::Close);
        state("Closing…", false);
    }
    if let Some(stop) = stop {
        stop.store(true, Ordering::Relaxed);
        log("·", "stopped");
        state("Stopped", false);
    }
}

fn send(kind: &str) {
    let Some(tx) = st(|s| s.rt.tx.clone()) else {
        toast_error("Not connected (Server-Sent Events only receive).");
        return;
    };
    let text = super::scope_for(None).r(&ui::editor_text(w("api.rt.msg")));
    let out = match kind {
        "ping" => {
            log("↑", "(ping)");
            Out::Ping
        }
        "json" => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => {
                let t = v.to_string();
                log("↑", &t);
                Out::Text(t)
            }
            Err(e) => {
                toast_error(&format!("Not JSON: {e}"));
                return;
            }
        },
        _ => {
            if text.is_empty() {
                return;
            }
            log("↑", &text);
            Out::Text(text)
        }
    };
    if tx.send(out).is_err() {
        closed("Closed");
    }
}
