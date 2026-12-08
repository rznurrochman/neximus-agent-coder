//! The WebSockets of the web UI: `/ws/events` (the live lists: agents...) and the terminals (`/ws/term?id=AGENT`),
//! with the messages of the Electron app's server: `{t:"replay"|"out", d}` out, `{t:"in", d}` and
//! `{t:"resize", cols, rows}` in, close code 4404 for a terminal that does not exist.
use super::on_ui;
use crate::app;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::Query;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

pub fn routes() -> Router {
    Router::new().route("/ws/events", get(events)).route("/ws/term", get(agent_term))
}

// ---------- the live lists ----------

async fn events(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|mut socket| async move {
        // each list is sent when it changes (looked at every second)
        let mut last: HashMap<&'static str, String> = HashMap::new();
        loop {
            let lists: Vec<(&'static str, Value)> = match on_ui(|| {
                let mut l = vec![
                    ("agents", super::api::all_agents()),
                    ("publish", super::api_publish::publish_state()),
                    ("linux", super::api_system::linux_state()),
                    ("monitor", super::api_system::monitor_state()),
                    ("docker", super::api_system::container_state("docker")),
                    ("podman", super::api_system::container_state("podman")),
                    ("sql", super::api_sql::state()),
                    // the agents' nx-vault requests waiting for the user (any page shows them)
                    ("vaultRequests", Value::Array(crate::vault::access::pending())),
                    // Background tasks: the indicator of every page (the running jobs, the latest failures)
                    ("tasks", crate::tasks::events_json()),
                ];
                // todos, notes, clis, konsole, accounts, local (the sudo status)
                l.extend(super::api_workspace::event_lists());
                // servers, transfers (and local again: sent once)
                l.extend(super::api_remote::event_lists().into_iter().filter(|(k, _)| *k != "local"));
                l
            })
            .await
            {
                Ok(l) => l,
                Err(_) => break,
            };
            for (kind, list) in lists {
                let text = list.to_string();
                if last.get(kind) != Some(&text) {
                    if socket.send(Message::Text(json!({ "type": kind, kind: list }).to_string().into())).await.is_err() {
                        return;
                    }
                    last.insert(kind, text);
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                msg = socket.recv() => match msg {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                    _ => {}
                },
            }
        }
    })
}

// ---------- terminals ----------

async fn agent_term(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = on_ui(move || app::with(|a| a.manager.session(&id))).await.ok().flatten();
        terminal(socket, session).await;
    })
}

/// Shows a session in a browser terminal until either side goes (for every terminal of the web UI: an agent's, a
/// shell tab's, a Konsole tab's, an SSH session's...). None: closed with 4404, as the pages expect.
pub async fn terminal(mut socket: WebSocket, session: Option<std::sync::Arc<crate::term::Session>>) {
    let Some(session) = session else {
        let _ = socket.send(Message::Close(Some(CloseFrame { code: 4404, reason: "Not found".into() }))).await;
        return;
    };
    let (tap, replay, mut rx) = session.tap();
    if socket.send(Message::Text(json!({ "t": "replay", "d": replay }).to_string().into())).await.is_err() {
        session.untap(tap);
        return;
    }
    // bytes of a character cut by the end of a read wait for the rest of it
    let mut carry: Vec<u8> = Vec::new();
    loop {
        tokio::select! {
            out = rx.recv() => {
                let Some(bytes) = out else { break };
                carry.extend(bytes);
                // (more that came meanwhile goes in the same message)
                while let Ok(more) = rx.try_recv() {
                    carry.extend(more);
                }
                let whole = match std::str::from_utf8(&carry) {
                    Ok(s) => s.len(),
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    Err(_) => carry.len(),
                };
                let text = String::from_utf8_lossy(&carry[..whole]).into_owned();
                carry.drain(..whole);
                if !text.is_empty() && socket.send(Message::Text(json!({ "t": "out", "d": text }).to_string().into())).await.is_err() {
                    break;
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    match v["t"].as_str() {
                        Some("in") => {
                            if let Some(d) = v["d"].as_str() {
                                session.write(d.as_bytes());
                            }
                        }
                        Some("resize") => {
                            let n = |k: &str, lo: u64, hi: u64| v[k].as_u64().filter(|x| (lo..=hi).contains(x)).map(|x| x as u16);
                            if let (Some(c), Some(r)) = (n("cols", 10, 500), n("rows", 4, 300)) {
                                session.resize(c, r, 8, 16);
                            }
                        }
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    session.untap(tap);
}
