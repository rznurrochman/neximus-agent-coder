//! What the phone app shows as notifications: `GET /ws/notify?since=ID`, a WebSocket of JSON events
//! `{id, kind, title, body, at, data}` (agent.waiting, agent.exited, agent.limit, vault.request, vault.decided, guard,
//! monitor, publish). The app's parts call [`push`] where the desktop raises its own notification; the last 100
//! events are kept, so a phone that reconnects gets what it missed (`since` = the last id it saw).
//!
//! Ids grow by one per event, from the time the server started (in ms): after a restart they are still above the
//! ones a phone saw before, so its `since` replays the new events instead of hiding them.
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::broadcast;

/// events kept for a reconnect
const KEEP: usize = 100;
const PING: Duration = Duration::from_secs(25);

/// On only in the web version (`server::start`): the desktop app has nobody to tell, and pays nothing.
static ON: AtomicBool = AtomicBool::new(false);

struct Hub {
    next: u64,
    ring: VecDeque<Arc<Value>>,
    tx: broadcast::Sender<Arc<Value>>,
}

fn hub() -> &'static Mutex<Hub> {
    static H: OnceLock<Mutex<Hub>> = OnceLock::new();
    H.get_or_init(|| {
        let (tx, _) = broadcast::channel(256);
        Mutex::new(Hub { next: now_ms().max(1) as u64, ring: VecDeque::with_capacity(KEEP), tx })
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Called by `server::start`.
pub fn enable() {
    ON.store(true, Ordering::Relaxed);
}

/// How many phones (and pages) listen now: Background tasks shows it.
pub fn listeners() -> usize {
    hub().lock().tx.receiver_count()
}

/// Tells the phones (cheap and never blocking: a lock, a small JSON; nothing at all outside the web version).
pub fn push(kind: &str, title: &str, body: &str, data: Value) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    record(kind, title, body, data);
}

fn record(kind: &str, title: &str, body: &str, data: Value) -> u64 {
    let mut h = hub().lock();
    let id = h.next;
    h.next += 1;
    let ev = Arc::new(json!({ "id": id, "kind": kind, "title": title, "body": body, "at": now_ms(), "data": data }));
    if h.ring.len() >= KEEP {
        h.ring.pop_front();
    }
    h.ring.push_back(ev.clone());
    // (Err when nobody listens: nothing to do)
    let _ = h.tx.send(ev);
    id
}

/// The kept events newer than `since`, oldest first.
fn since(since: u64) -> Vec<Arc<Value>> {
    hub().lock().ring.iter().filter(|e| e["id"].as_u64().unwrap_or(0) > since).cloned().collect()
}

// ---------- the socket ----------

use super::devices;
use super::Caller;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::Query;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use std::collections::HashMap;

pub fn routes() -> Router {
    Router::new().route("/ws/notify", get(notify_ws))
}

async fn notify_ws(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>, caller: Option<Extension<Caller>>) -> Response {
    let from: u64 = q.get("since").and_then(|s| s.parse().ok()).unwrap_or(u64::MAX);
    let device = caller.and_then(|c| c.0.device);
    ws.on_upgrade(move |socket| run(socket, from, device))
}

/// Sends the missed events, then each new one, until the phone goes or its device is revoked. No `since`: only
/// the new ones (a first connect is not flooded with the past).
async fn run(mut socket: WebSocket, from: u64, device: Option<String>) {
    // (subscribed before the replay is read, in one lock: an event between the two is then sent once, not lost)
    let (mut rx, next) = {
        let h = hub().lock();
        (h.tx.subscribe(), h.next)
    };
    let mut revoked = devices::revocations();
    let mut last = if from == u64::MAX { next.saturating_sub(1) } else { from };
    for ev in since(last) {
        last = ev["id"].as_u64().unwrap_or(last);
        if socket.send(Message::Text(ev.to_string().into())).await.is_err() {
            return;
        }
    }
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING, PING);
    loop {
        tokio::select! {
            ev = rx.recv() => {
                let list = match ev {
                    Ok(ev) => vec![ev],
                    // (too slow a reader: what it missed is taken from the kept events)
                    Err(broadcast::error::RecvError::Lagged(_)) => since(last),
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                for ev in list {
                    let id = ev["id"].as_u64().unwrap_or(0);
                    if id <= last {
                        continue;
                    }
                    last = id;
                    if socket.send(Message::Text(ev.to_string().into())).await.is_err() {
                        return;
                    }
                }
            }
            r = revoked.recv() => {
                let gone = match r {
                    Ok(id) => device.as_deref() == Some(id.as_str()),
                    // (missed revocations: whether its token still counts)
                    Err(broadcast::error::RecvError::Lagged(_)) => device.as_deref().is_some_and(|d| !devices::exists(d)),
                    Err(broadcast::error::RecvError::Closed) => false,
                };
                if gone {
                    let _ = socket.send(Message::Close(Some(CloseFrame { code: 4401, reason: "Revoked".into() }))).await;
                    return;
                }
            }
            _ = ping.tick() => {
                if socket.send(Message::Text(json!({ "kind": "ping", "at": now_ms() }).to_string().into())).await.is_err() {
                    return;
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) if t.trim() == "ping" => {
                    if socket.send(Message::Text(json!({ "kind": "pong", "at": now_ms() }).to_string().into())).await.is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_the_last_and_replays_since() {
        // (other tests of the process may record too: only this test's events are looked at)
        let first = record("test.ring", "t0", "", json!({ "n": 0 }));
        for n in 1..150 {
            record("test.ring", &format!("t{n}"), "", json!({ "n": n }));
        }
        let mine = |list: Vec<Arc<Value>>| list.into_iter().filter(|e| e["kind"] == "test.ring").map(|e| e["data"]["n"].as_u64().unwrap()).collect::<Vec<_>>();
        let all = mine(since(0));
        assert!(all.len() <= KEEP && *all.last().unwrap() == 149);
        // ids grow by one: since = an id replays exactly the events after it
        let after = mine(since(first + 144));
        assert_eq!(after, vec![145, 146, 147, 148, 149]);
        assert!(mine(since(first + 149)).is_empty());
        let ev = since(first + 148);
        let ev = ev.iter().find(|e| e["kind"] == "test.ring").unwrap();
        assert_eq!((ev["id"].as_u64(), ev["title"].as_str()), (Some(first + 149), Some("t149")));
        assert!(ev["at"].as_i64().unwrap() > 0 && ev["body"].is_string());
    }

    #[test]
    fn push_is_off_until_the_server_starts() {
        let before = hub().lock().next;
        if !ON.load(Ordering::Relaxed) {
            push("test.off", "x", "", Value::Null);
            assert!(since(before - 1).iter().all(|e| e["kind"] != "test.off"));
        }
    }
}
