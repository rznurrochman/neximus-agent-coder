//! Agents asking the Vault for a value: `nx-vault get NAME [--field FIELD]` in an agent's terminal.
//!
//! The command (a two-line script in <data>/bin that runs `neximus --vault ...`) talks to the running Neximus (the
//! desktop app or the web version's server) over a socket of this user, as the agent it was started for: Neximus
//! gives each agent's terminal its id and a token made from a key of this machine, so a command cannot speak for
//! another agent. Unless the item allows that agent always, the user is asked (a dialog on the desktop, a prompt
//! and a notification in the web version): allow once, allow always for this agent, or refuse. The value goes
//! back to the command only (printed on its standard output); it is not written to any log. What was asked and
//! the answer are kept in a local log (not synced).
use crate::store::Store;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use crate::os::posix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

/// How long a request waits for the user.
const WAIT: Duration = Duration::from_secs(120);
/// The local log of requests (a "local…" collection: never synced).
const LOG: &str = "localVaultAccess";
const LOG_KEEP: usize = 300;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Decision {
    Once,
    Always,
    Deny,
}

impl Decision {
    pub fn parse(s: &str) -> Option<Decision> {
        match s {
            "once" => Some(Decision::Once),
            "always" => Some(Decision::Always),
            "deny" => Some(Decision::Deny),
            _ => None,
        }
    }
}

struct Pending {
    id: String,
    agent_id: String,
    agent_name: String,
    item_id: String,
    item_name: String,
    field: String,
    at: String,
    reply: mpsc::Sender<Decision>,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());
/// Called (on the socket's thread) when a request waits for the user: the desktop shows its dialog from it.
static NOTIFY: Mutex<Option<fn()>> = Mutex::new(None);

pub fn set_notifier(f: fn()) {
    *NOTIFY.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

pub fn socket_path() -> PathBuf {
    crate::term::daemon::socket_path().with_file_name("neximus-vault.sock")
}

/// The key the agents' tokens are made with (made once, readable by this user only).
fn key() -> Vec<u8> {
    let path = crate::store::data_dir().join("vault-agents.key");
    if let Ok(k) = crate::os::fs::read(&path) {
        if k.len() == 32 {
            return k;
        }
    }
    let k = crate::views::settings::local::crypto::random(32);
    let _ = crate::os::fs::create_dir_all(crate::store::data_dir());
    use crate::os::posix::fs::OpenOptionsExt;
    if let Ok(mut f) = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path) {
        let _ = f.write_all(&k);
    }
    k
}

fn token(agent_id: &str) -> String {
    let mut data = key();
    data.extend_from_slice(agent_id.as_bytes());
    crate::views::settings::local::crypto::hex(&crate::views::settings::local::crypto::sha256(&data))[..32].to_string()
}

/// The program `nx-vault` runs: the AppImage when Neximus is one, else this binary.
fn program() -> String {
    std::env::var("APPIMAGE").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "neximus".into()))
}

/// <data>/bin with the nx-vault script in it (written when missing or different).
fn bin_dir() -> PathBuf {
    let dir = crate::store::data_dir().join("bin");
    let script = "#!/bin/sh\n# Neximus Vault for agents: nx-vault get NAME [--field FIELD] | nx-vault list | nx-vault help\nexec \"${NEXIMUS_BIN:-neximus}\" --vault \"$@\"\n";
    let path = dir.join("nx-vault");
    if crate::os::fs::read_to_string(&path).ok().as_deref() != Some(script) {
        let _ = crate::os::fs::create_dir_all(&dir);
        let _ = crate::os::fs::write(&path, script);
        use crate::os::posix::fs::PermissionsExt;
        let _ = crate::os::fs::set_permissions(&path, crate::os::fs::Permissions::from_mode(0o755));
    }
    dir
}

/// The environment of an agent's terminals (and its shell tabs) for nx-vault.
pub fn agent_env(agent_id: &str) -> Vec<(String, String)> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    vec![
        ("NEXIMUS_VAULT_SOCK".into(), socket_path().to_string_lossy().into_owned()),
        ("NEXIMUS_VAULT_TOKEN".into(), token(agent_id)),
        ("NEXIMUS_BIN".into(), program()),
        ("PATH".into(), format!("{}:{path}", bin_dir().display())),
    ]
}

/// Starts listening for the agents' requests (the desktop app and the web version's server, once).
pub fn start() {
    let path = socket_path();
    // a socket left by a Neximus that ended without removing it
    if UnixStream::connect(&path).is_err() {
        let _ = crate::os::fs::remove_file(&path);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("neximus: the Vault cannot listen for agents on {}: {e}", path.display());
            return;
        }
    };
    use crate::os::posix::fs::PermissionsExt;
    let _ = crate::os::fs::set_permissions(&path, crate::os::fs::Permissions::from_mode(0o600));
    let _ = std::thread::Builder::new().name("vault-agents".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = std::thread::Builder::new().name("vault-request".into()).spawn(move || serve(conn));
        }
    });
}

fn answer(conn: &mut UnixStream, v: Value) {
    let _ = writeln!(conn, "{v}");
}

fn serve(mut conn: UnixStream) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
    let mut line = String::new();
    if BufReader::new(&conn).read_line(&mut line).is_err() {
        return;
    }
    let Ok(req) = serde_json::from_str::<Value>(&line) else {
        return answer(&mut conn, json!({ "error": "Bad request." }));
    };
    let s = |k: &str| req[k].as_str().unwrap_or("").to_string();
    let agent_id = s("agent");
    if agent_id.is_empty() || s("token") != token(&agent_id) {
        return answer(&mut conn, json!({ "error": "This terminal is not an agent's of this Neximus (start the agent again after an update)." }));
    }
    let Ok(store) = Store::open() else {
        return answer(&mut conn, json!({ "error": "Neximus cannot open its data." }));
    };
    let agent_name = store.items("agents").into_iter().find(|a| a["id"].as_str() == Some(&agent_id)).and_then(|a| a["name"].as_str().map(String::from)).unwrap_or_else(|| "An agent".into());
    match s("op").as_str() {
        "list" => {
            // names and fields only, no value: what the agent can ask for
            let list: Vec<Value> = super::items(&store)
                .iter()
                .map(|i| {
                    let k = super::kind(i["kind"].as_str().unwrap_or(""));
                    let mut fields: Vec<&str> = k.fields.iter().map(|d| d.key).collect();
                    fields.extend(i["fields"].as_array().into_iter().flatten().filter_map(|f| f["name"].as_str()));
                    fields.push("notes");
                    json!({ "name": i["name"], "kind": k.key, "fields": fields })
                })
                .collect();
            answer(&mut conn, json!({ "items": list }))
        }
        "get" => {
            let field = Some(s("field")).filter(|f| !f.is_empty()).unwrap_or_else(|| "password".into());
            let item = match super::by_name(&store, &s("name")) {
                Ok(i) => i,
                Err(e) => return answer(&mut conn, json!({ "error": e })),
            };
            // check the field before asking the user about it
            if let Err(e) = super::value_of(&item, &field) {
                return answer(&mut conn, json!({ "error": e }));
            }
            let item_id = item["id"].as_str().unwrap_or("").to_string();
            let item_name = item["name"].as_str().unwrap_or("").to_string();
            let allowed = item["agentsAllowed"].as_array().into_iter().flatten().any(|a| a.as_str() == Some(&agent_id));
            let decision = if allowed { Decision::Once } else { ask(&agent_id, &agent_name, &item_id, &item_name, &field) };
            log(&store, &agent_name, &item_name, &field, if allowed { "allowed always" } else { match decision {
                Decision::Once => "allowed once",
                Decision::Always => "allowed (always from now on)",
                Decision::Deny => "refused",
            } });
            if decision == Decision::Deny {
                return answer(&mut conn, json!({ "error": format!("The user refused (or did not answer within {} s).", WAIT.as_secs()) }));
            }
            if decision == Decision::Always {
                if let Some(mut it) = super::find(&store, &item_id) {
                    let mut list: Vec<Value> = it["agentsAllowed"].as_array().cloned().unwrap_or_default();
                    if !list.iter().any(|a| a.as_str() == Some(&agent_id)) {
                        list.push(json!(agent_id));
                    }
                    it["agentsAllowed"] = json!(list);
                    store.put(super::COLLECTION, &item_id, &it);
                }
            }
            // the item as it is now (it may have changed while the user was asked)
            match super::find(&store, &item_id).ok_or("The item was deleted meanwhile.".to_string()).and_then(|i| super::value_of(&i, &field)) {
                Ok(v) => answer(&mut conn, json!({ "value": v })),
                Err(e) => answer(&mut conn, json!({ "error": e })),
            }
        }
        _ => answer(&mut conn, json!({ "error": "Unknown request." })),
    }
}

/// Puts a request in front of the user and waits for the answer (refused after WAIT).
fn ask(agent_id: &str, agent_name: &str, item_id: &str, item_name: &str, field: &str) -> Decision {
    let (tx, rx) = mpsc::channel();
    let id = crate::views::settings::local::crypto::hex(&crate::views::settings::local::crypto::random(8));
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).push(Pending {
        id: id.clone(),
        agent_id: agent_id.into(),
        agent_name: agent_name.into(),
        item_id: item_id.into(),
        item_name: item_name.into(),
        field: field.into(),
        at: crate::agents::chrono_now(),
        reply: tx,
    });
    if let Some(f) = *NOTIFY.lock().unwrap_or_else(|e| e.into_inner()) {
        f();
    }
    let what = if field.is_empty() { item_name.to_string() } else { format!("{field} of {item_name}") };
    crate::server::notify::push(
        "vault.request",
        &format!("{agent_name} asks the Vault"),
        &format!("For {what}: allow once, always, or deny."),
        json!({ "requestId": id, "agentId": agent_id, "agent": agent_name, "item": item_name, "field": field }),
    );
    let d = rx.recv_timeout(WAIT).unwrap_or(Decision::Deny);
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p.id != id);
    // (answered anywhere, or timed out: the other phones take its notification away)
    crate::server::notify::push("vault.decided", "", "", json!({ "requestId": id }));
    d
}

/// The requests waiting for the user: [{id, agentId, agent, itemId, item, field, at}].
pub fn pending() -> Vec<Value> {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|p| json!({ "id": p.id, "agentId": p.agent_id, "agent": p.agent_name, "itemId": p.item_id, "item": p.item_name, "field": p.field, "at": p.at }))
        .collect()
}

/// The user's answer to a request.
pub fn decide(id: &str, d: Decision) -> Result<(), String> {
    let mut list = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let i = list.iter().position(|p| p.id == id).ok_or("This request is no longer waiting (answered, or it timed out).")?;
    let p = list.remove(i);
    let _ = p.reply.send(d);
    Ok(())
}

pub(crate) fn log(store: &Store, agent: &str, item: &str, field: &str, result: &str) {
    let at = crate::agents::chrono_now();
    let id = crate::views::settings::local::crypto::hex(&crate::views::settings::local::crypto::random(8));
    store.put(LOG, &id, &json!({ "id": id, "at": at, "agent": agent, "item": item, "field": field, "result": result }));
    let mut all = store.items(LOG);
    if all.len() > LOG_KEEP {
        all.sort_by(|a, b| a["at"].as_str().cmp(&b["at"].as_str()));
        for old in &all[..all.len() - LOG_KEEP] {
            store.delete(LOG, old["id"].as_str().unwrap_or(""));
        }
    }
}

/// The log of the agents' requests, newest first.
pub fn access_log(store: &Store) -> Vec<Value> {
    let mut all = store.items(LOG);
    all.sort_by(|a, b| b["at"].as_str().cmp(&a["at"].as_str()));
    all
}

pub fn clear_log(store: &Store) {
    for x in store.items(LOG) {
        store.delete(LOG, x["id"].as_str().unwrap_or(""));
    }
}

/// `neximus --vault get NAME [--field FIELD] | list | help`: run by nx-vault in an agent's terminal.
pub fn cli(args: &[String]) -> i32 {
    let help = "nx-vault: ask the Neximus Vault for a value (from an agent's terminal)\n\n  nx-vault list                      the items and their fields (no values)\n  nx-vault get NAME                  the item's password\n  nx-vault get NAME --field FIELD    another field (username, url, notes, a field of its own...)\n\nThe user is asked to allow it (once, or always for this agent). The value is printed on standard output.\n";
    let op = args.first().map(String::as_str).unwrap_or("help");
    if matches!(op, "help" | "-h" | "--help") {
        print!("{help}");
        return 0;
    }
    let (Ok(sock), Ok(agent), Ok(tok)) = (std::env::var("NEXIMUS_VAULT_SOCK"), std::env::var("NEXIMUS_AGENT_ID"), std::env::var("NEXIMUS_VAULT_TOKEN")) else {
        eprintln!("nx-vault works in the terminal of a Neximus agent only (started after Neximus got the Vault).");
        return 2;
    };
    let req = match op {
        "list" => json!({ "op": "list", "agent": agent, "token": tok }),
        "get" => {
            let Some(name) = args.get(1).filter(|n| !n.starts_with("--")) else {
                eprint!("{help}");
                return 2;
            };
            let field = args.iter().position(|a| a == "--field" || a == "-f").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
            json!({ "op": "get", "agent": agent, "token": tok, "name": name, "field": field })
        }
        _ => {
            eprint!("{help}");
            return 2;
        }
    };
    let mut conn = match UnixStream::connect(&sock) {
        Ok(c) => c,
        Err(_) => {
            eprintln!("nx-vault: Neximus is not running (open it, or start the web version's service), so the Vault cannot answer.");
            return 3;
        }
    };
    let _ = conn.set_read_timeout(Some(WAIT + Duration::from_secs(10)));
    if writeln!(conn, "{req}").is_err() {
        eprintln!("nx-vault: Neximus did not take the request.");
        return 3;
    }
    if op == "get" {
        eprintln!("nx-vault: waiting for the user to allow it in Neximus…");
    }
    let mut line = String::new();
    let _ = BufReader::new(&conn).read_line(&mut line);
    let v: Value = serde_json::from_str(&line).unwrap_or(json!({ "error": "No answer from Neximus." }));
    if let Some(e) = v["error"].as_str() {
        eprintln!("nx-vault: {e}");
        return 1;
    }
    if let Some(items) = v["items"].as_array() {
        for i in items {
            let fields: Vec<&str> = i["fields"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).collect();
            println!("{}  ({})  fields: {}", i["name"].as_str().unwrap_or(""), i["kind"].as_str().unwrap_or(""), fields.join(", "));
        }
        return 0;
    }
    println!("{}", v["value"].as_str().unwrap_or(""));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_asks_and_the_user_answers() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-vault-access-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        store.put("agents", "ag1", &json!({"id": "ag1", "name": "Builder"}));
        super::super::save(&store, &json!({"kind": "login", "name": "Deploy", "values": {"username": "ci", "password": "pw!"}})).unwrap();
        // the socket in a folder of the test (the path the agents are given)
        let sock = dir.join("v.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                std::thread::spawn(move || serve(c));
            }
        });
        let request = |v: Value| -> Value {
            let mut c = UnixStream::connect(&sock).unwrap();
            writeln!(c, "{v}").unwrap();
            let mut line = String::new();
            BufReader::new(&c).read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let tok = token("ag1");
        // a wrong token, a list without values
        assert!(request(json!({"op": "list", "agent": "ag1", "token": "x"}))["error"].is_string());
        let l = request(json!({"op": "list", "agent": "ag1", "token": tok}));
        assert_eq!(l["items"][0]["name"], "Deploy");
        assert!(!l.to_string().contains("pw!"));
        // an unknown field is refused at once (nobody is asked)
        assert!(request(json!({"op": "get", "agent": "ag1", "token": tok, "name": "Deploy", "field": "nope"}))["error"].as_str().unwrap().contains("no field"));
        // the user answers from another thread: refuse, then allow always
        let answer_next = |d: Decision| {
            std::thread::spawn(move || {
                for _ in 0..200 {
                    if let Some(p) = pending().first() {
                        assert_eq!((p["agent"].as_str().unwrap(), p["item"].as_str().unwrap()), ("Builder", "Deploy"));
                        decide(p["id"].as_str().unwrap(), d).unwrap();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
        };
        let t = answer_next(Decision::Deny);
        assert!(request(json!({"op": "get", "agent": "ag1", "token": tok, "name": "Deploy"}))["error"].as_str().unwrap().contains("refused"));
        t.join().unwrap();
        let t = answer_next(Decision::Always);
        assert_eq!(request(json!({"op": "get", "agent": "ag1", "token": tok, "name": "deploy", "field": "username"}))["value"], "ci");
        t.join().unwrap();
        // allowed always now: no question
        assert_eq!(request(json!({"op": "get", "agent": "ag1", "token": tok, "name": "Deploy"}))["value"], "pw!");
        assert!(pending().is_empty());
        let log = access_log(&store);
        assert_eq!(log.len(), 3);
        assert!(log.iter().any(|l| l["result"] == "refused") && log.iter().any(|l| l["result"] == "allowed always"));
        assert!(decide("nope", Decision::Once).is_err());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
