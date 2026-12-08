//! The Docker and Podman menus (legacy/server/docker.js, `/api/docker/...` and `/api/podman/...`, the same API for
//! both): the engine of this machine or of a saved SSH server, containers, images and pulls, volumes (with their
//! backup, restore, clone and files), the file manager inside a container, and terminal and log sessions shown in
//! the browser over `/ws/docker` and `/ws/podman`. The engine client is crate::views::docker::containers::engine;
//! this file keeps the web's own connections and sessions (the desktop menu keeps its own in its view).
use super::netops::write_body;
use super::{blocking, body_of, created, no_content, no_store, ui, Fail, Res};
use crate::term::session::{Launch, State};
use crate::term::Session;
use crate::views::docker::containers::engine::{self, Container, Engine, Host, Image, Network, Pruned, Volume, LOCAL, VOLUME_ROOT};
use crate::views::docker::containers::files::{on_target, Target};
use crate::views::docker::containers::ssh::Server;
use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, Query};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::Notify;

type Q = Query<HashMap<String, String>>;
type ER<T> = crate::views::docker::containers::http::R<T>;

mod extra;

pub fn routes() -> Router {
    Router::new().merge(engine_routes("docker")).merge(engine_routes("podman")).merge(extra::routes("docker")).merge(extra::routes("podman"))
}

/// The same routes under /api/<key> (legacy engineRoutes), and the terminal WebSocket /ws/<key>.
fn engine_routes(key: &'static str) -> Router {
    let p = |rest: &str| format!("/api/{key}{rest}");
    Router::new()
        .route(&format!("/ws/{key}"), get(move |ws: WebSocketUpgrade, q: Q| session_ws(key, ws, q)))
        .route(&p("/sessions/{sid}/reopen"), post(move |Path(sid): Path<String>| reopen_session(key, sid)))
        .route(&p("/sessions/{sid}/stop"), post(move |Path(sid): Path<String>| stop_session(key, sid)))
        .route(&p("/sessions/{sid}"), axum::routing::delete(move |Path(sid): Path<String>| remove_session(key, sid)))
        .route(&p("/pulls/clear"), post(move || clear_pulls(key)))
        .route(&p("/pulls/{job}/cancel"), post(move |Path(job): Path<String>| cancel_pull(key, job)))
        .route(&p("/{host}/connect"), post(move |Path(id): Path<String>, b: Option<Json<Value>>| connect(key, id, b)))
        .route(&p("/{host}/disconnect"), post(move |Path(id): Path<String>| disconnect(key, id)))
        .route(&p("/{host}/bulk"), post(move |Path(id): Path<String>, b: Option<Json<Value>>| bulk(key, id, b)))
        .route(&p("/{host}/containers/prune"), post(move |Path(id): Path<String>| prune(key, id, "containers", false)))
        .route(&p("/{host}/build/prune"), post(move |Path(id): Path<String>| prune(key, id, "build-cache", false)))
        .route(&p("/{host}/networks"), get(move |Path(id): Path<String>| networks(key, id)))
        .route(&p("/{host}/networks/prune"), post(move |Path(id): Path<String>| prune(key, id, "networks", false)))
        .route(&p("/{host}/networks/{net}"), axum::routing::delete(move |Path((id, net)): Path<(String, String)>| remove_network(key, id, net)))
        .route(&p("/{host}/containers"), get(move |Path(id): Path<String>| containers(key, id)).post(move |Path(id): Path<String>, b: Option<Json<Value>>| run(key, id, b)))
        .route(&p("/{host}/containers/{cid}"), get(move |Path((id, cid)): Path<(String, String)>| inspect(key, id, cid)).delete(move |Path((id, cid)): Path<(String, String)>, q: Q| remove_container(key, id, cid, q)))
        .route(&p("/{host}/containers/{cid}/terminal"), post(move |Path((id, cid)): Path<(String, String)>, b: Option<Json<Value>>| open_terminal(key, id, cid, b)))
        .route(&p("/{host}/containers/{cid}/logs"), post(move |Path((id, cid)): Path<(String, String)>| open_logs(key, id, cid)))
        .route(&p("/{host}/containers/{cid}/{action}"), post(move |Path((id, cid, action)): Path<(String, String, String)>| container_action(key, id, cid, action)))
        .route(&p("/{host}/images"), get(move |Path(id): Path<String>| images(key, id)))
        .route(&p("/{host}/images/pull"), post(move |Path(id): Path<String>, b: Option<Json<Value>>| pull(key, id, b)))
        .route(&p("/{host}/images/prune"), post(move |Path(id): Path<String>, q: Q| prune(key, id, "images", q.get("all").map(String::as_str) == Some("1"))))
        .route(&p("/{host}/images/{image}"), axum::routing::delete(move |Path((id, image)): Path<(String, String)>, q: Q| remove_image(key, id, image, q)))
        .route(&p("/{host}/df"), get(move |Path(id): Path<String>| disk_usage(key, id)))
        .route(&p("/{host}/volumes"), get(move |Path(id): Path<String>| volumes(key, id)).post(move |Path(id): Path<String>, b: Option<Json<Value>>| create_volume(key, id, b)))
        .route(&p("/{host}/volumes/prune"), post(move |Path(id): Path<String>| prune(key, id, "volumes", false)))
        .route(&p("/{host}/volumes/{name}"), get(move |Path((id, name)): Path<(String, String)>| inspect_volume(key, id, name)).delete(move |Path((id, name)): Path<(String, String)>, q: Q| remove_volume(key, id, name, q)))
        .route(&p("/{host}/volumes/{name}/clone"), post(move |Path((id, name)): Path<(String, String)>, b: Option<Json<Value>>| clone_volume(key, id, name, b)))
        .route(&p("/{host}/volumes/{name}/backup"), get(move |Path((id, name)): Path<(String, String)>| backup_volume(key, id, name)))
        .route(&p("/{host}/volumes/{name}/restore"), put(move |Path((id, name)): Path<(String, String)>, q: Q, body: Body| restore_volume(key, id, name, q, body)))
        .merge(file_routes(key, "containers"))
        .merge(file_routes(key, "volumes"))
}

/// The file manager of a container (`/containers/:cid/files/...`) or of a volume (`/volumes/:name/files/...`, on
/// its helper container, paths under /volume).
fn file_routes(key: &'static str, kind: &'static str) -> Router {
    let p = |op: &str| format!("/api/{key}/{{host}}/{kind}/{{target}}/files/{op}");
    let t = move |target: String| if kind == "volumes" { Target::Volume(target) } else { Target::Container(target) };
    Router::new()
        .route(&p("list"), post(move |Path((id, target)): Path<(String, String)>, b: Option<Json<Value>>| files_list(key, id, t(target), b)))
        .route(&p("read"), post(move |Path((id, target)): Path<(String, String)>, b: Option<Json<Value>>| files_read(key, id, t(target), b)))
        .route(&p("upload"), put(move |Path((id, target)): Path<(String, String)>, q: Q, body: Body| files_upload(key, id, t(target), q, body)))
        .route(&p("mkdir"), post(move |Path((id, target)): Path<(String, String)>, b: Option<Json<Value>>| files_op(key, id, t(target), "mkdir", b)))
        .route(&p("rename"), post(move |Path((id, target)): Path<(String, String)>, b: Option<Json<Value>>| files_op(key, id, t(target), "rename", b)))
        .route(&p("chmod"), post(move |Path((id, target)): Path<(String, String)>, b: Option<Json<Value>>| files_op(key, id, t(target), "chmod", b)))
        .route(&p("delete"), post(move |Path((id, target)): Path<(String, String)>, b: Option<Json<Value>>| files_op(key, id, t(target), "delete", b)))
        .route(&p("download"), get(move |Path((id, target)): Path<(String, String)>, q: Q| files_download(key, id, t(target), q)))
}

// ---------- connections and sessions ----------

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Exec,
    Logs,
}

/// A terminal (`exec -it` in a terminal of its own) or a log stream (written into a terminal with no program).
struct Sess {
    id: String,
    kind: Kind,
    host_id: String,
    container_id: String,
    container_name: String,
    command: String,
    user: String,
    cmd: Vec<String>,
    /// a compose session (no container): the project's folder
    cwd: String,
    term: Arc<Session>,
    /// logs: 0 starting, 1 following, 2 stopped, 3 ended
    log_state: Arc<AtomicU8>,
    log_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    started_at: i64,
    /// told when the terminal is replaced (reopen) or removed: the browser's socket is closed and connects again
    gen: Arc<Notify>,
}

#[derive(Default)]
struct Reg {
    hosts: HashMap<String, Arc<Host>>,
    connecting: HashSet<String>,
    errors: HashMap<String, String>,
    sessions: Vec<Sess>,
}

fn reg(key: &str) -> &'static Mutex<Reg> {
    static D: OnceLock<Mutex<Reg>> = OnceLock::new();
    static P: OnceLock<Mutex<Reg>> = OnceLock::new();
    if key == "podman" { P.get_or_init(Default::default) } else { D.get_or_init(Default::default) }
}

fn eng(key: &str) -> &'static Engine {
    engine::engine(key)
}

fn now_ms() -> i64 {
    crate::views::services::linux::now_ms()
}

fn status_json(key: &str, id: &str) -> Value {
    let r = reg(key).lock();
    if let Some(h) = r.hosts.get(id) {
        let i = h.info();
        return json!({ "connected": true, "via": h.via, "revision": h.revision.load(Ordering::Relaxed), "version": i.version, "apiVersion": i.api_version, "os": i.os, "arch": i.arch, "name": i.name });
    }
    json!({ "connected": false, "connecting": r.connecting.contains(id), "error": r.errors.get(id) })
}

fn session_json(s: &Sess) -> Value {
    let (state, exit) = match s.kind {
        Kind::Exec => match s.term.state() {
            State::Running | State::Stopping => ("running", None),
            State::Stopped => ("stopped", *s.term.exit_code.lock()),
            State::Exited => ("exited", *s.term.exit_code.lock()),
        },
        Kind::Logs => (["starting", "running", "stopped", "exited"][s.log_state.load(Ordering::Relaxed).min(3) as usize], None),
    };
    json!({
        "id": s.id, "kind": if s.kind == Kind::Exec { "exec" } else { "logs" }, "hostId": s.host_id, "containerId": s.container_id,
        "containerName": s.container_name, "command": s.command, "user": s.user, "state": state, "startedAt": s.started_at,
        "endedAt": Value::Null, "exitCode": exit, "hasOutput": true,
    })
}

/// The `docker` / `podman` list of /ws/events: `{ hosts, sessions, pulls }` (legacy DockerManager.view).
pub fn state(key: &str) -> Value {
    let ids: Vec<String> = {
        let r = reg(key).lock();
        r.hosts.keys().chain(r.connecting.iter()).chain(r.errors.keys()).cloned().collect::<HashSet<_>>().into_iter().collect()
    };
    let hosts: serde_json::Map<String, Value> = ids.iter().map(|id| (id.clone(), status_json(key, id))).collect();
    let sessions: Vec<Value> = reg(key).lock().sessions.iter().map(session_json).collect();
    let pulls: Vec<Value> = engine::pulls(eng(key))
        .lock()
        .unwrap()
        .iter()
        .map(|j| {
            let p = j.data.lock().unwrap();
            json!({ "id": p.id, "hostId": p.host_id, "image": p.image, "state": p.state, "status": p.status, "current": p.current, "total": p.total, "layerCount": p.layer_count, "layersDone": p.layers_done, "error": p.error })
        })
        .collect();
    json!({ "hosts": hosts, "sessions": sessions, "pulls": pulls })
}

fn host(key: &str, id: &str) -> Result<Arc<Host>, Fail> {
    reg(key).lock().hosts.get(id).cloned().filter(|h| h.alive.load(Ordering::Relaxed)).ok_or_else(|| Fail::conflict(format!("Not connected to {}. Click Connect first.", eng(key).name)))
}

/// Runs `f` with the connected engine, off the async threads.
async fn on<T: Send + 'static>(key: &'static str, id: String, f: impl FnOnce(&Host) -> ER<T> + Send + 'static) -> Res<T> {
    let h = host(key, &id)?;
    blocking(move || Ok(f(&h)?)).await
}

/// The saved server of a host id (None: this machine), with its saved password decrypted.
async fn server_of(id: &str) -> Result<(Option<Server>, String), Fail> {
    if id == LOCAL {
        return Ok((None, String::new()));
    }
    let id2 = id.to_string();
    let v = ui(move || crate::app::with(|a| a.store.items("servers")).into_iter().find(|s| s["id"].as_str() == Some(&id2))).await?.ok_or_else(|| Fail::not_found("Server not found."))?;
    let s = Server::from_json(&v);
    let pw = if s.password_enc.is_empty() { String::new() } else { crate::secrets::unprotect(&s.password_enc).map_err(|e| Fail::bad(format!("The saved password cannot be decrypted: {e}")))? };
    Ok((Some(s), pw))
}

async fn connect(key: &'static str, id: String, b: Option<Json<Value>>) -> Res {
    if reg(key).lock().hosts.get(&id).is_some_and(|h| h.alive.load(Ordering::Relaxed)) {
        return Ok(Json(status_json(key, &id)));
    }
    let trust = body_of(b)["trustHostKey"].as_str().map(String::from);
    let (server, password) = server_of(&id).await?;
    reg(key).lock().connecting.insert(id.clone());
    let id2 = id.clone();
    let r = tokio::task::spawn_blocking(move || engine::connect(eng(key), &id2, server, &password, trust.as_deref())).await;
    reg(key).lock().connecting.remove(&id);
    let r = r.map_err(|_| Fail::bad("The connection stopped (an error on the server)."))?;
    match r {
        Ok((h, trusted)) => {
            if let Some(fp) = trusted {
                let id2 = id.clone();
                ui(move || {
                    if id2 == LOCAL {
                        engine::set_local_host_key(&fp);
                    } else {
                        crate::views::services::linux::bar::save_host_key(&id2, &fp);
                    }
                })
                .await?;
            }
            {
                let mut r = reg(key).lock();
                r.errors.remove(&id);
                r.hosts.insert(id.clone(), h.clone());
            }
            watch(key, h);
            Ok(Json(status_json(key, &id)))
        }
        Err(engine::ConnectErr::HostKey { fingerprint, key_type, host, port, changed }) => Err(super::host_key_fail(&fingerprint, &key_type, &host, port, changed)),
        Err(engine::ConnectErr::NeedsSudo(m)) => Err(Fail::sudo(m)),
        Err(engine::ConnectErr::Failed(m)) => {
            reg(key).lock().errors.insert(id, m.clone());
            Err(Fail::bad(m))
        }
    }
}

/// Follows the engine's events (each one bumps the host's revision, which the page reloads on) and notices a lost
/// connection; drops idle volume helpers.
fn watch(key: &'static str, host: Arc<Host>) {
    let h = host.clone();
    std::thread::spawn(move || {
        h.remove_leftover_helpers();
        while h.alive.load(Ordering::Relaxed) {
            let _ = h.watch_events(&|| {});
            if !h.alive.load(Ordering::Relaxed) {
                return;
            }
            if let Err(e) = h.ping() {
                drop_host(key, &h, Some(format!("Lost the connection to {}: {}", h.engine.name, e.message)));
                return;
            }
            h.revision.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    });
    std::thread::spawn(move || {
        while host.alive.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_secs(30));
            if let Some(c) = &host.ssh {
                if !c.alive.load(Ordering::Relaxed) && host.alive.load(Ordering::Relaxed) {
                    drop_host(key, &host, Some("The SSH connection was closed.".into()));
                    return;
                }
            }
            host.reap_helpers();
        }
    });
}

/// Ends a connection and its sessions (an error says why, when it was not asked for).
fn drop_host(key: &str, h: &Arc<Host>, error: Option<String>) {
    h.close();
    let mut r = reg(key).lock();
    if r.hosts.get(&h.id).is_some_and(|x| Arc::ptr_eq(x, h)) {
        r.hosts.remove(&h.id);
    }
    match error {
        Some(e) => {
            r.errors.insert(h.id.clone(), e);
        }
        None => {
            r.errors.remove(&h.id);
        }
    }
    for s in r.sessions.iter().filter(|s| s.host_id == h.id) {
        stop(s);
    }
}

async fn disconnect(key: &'static str, id: String) -> Result<Response, Fail> {
    let h = reg(key).lock().hosts.get(&id).cloned();
    match h {
        Some(h) => {
            blocking(move || {
                drop_host(key, &h, None);
                Ok(())
            })
            .await?
        }
        None => {
            reg(key).lock().errors.remove(&id);
        }
    }
    Ok(no_content())
}

// ---------- containers ----------

/// A port as legacy formatPorts: its text ("8080:80/tcp"), the published and the private port, the protocol.
fn port_json(p: &engine::Port) -> Value {
    let (ports, kind) = p.text.split_once('/').unwrap_or((&p.text, "tcp"));
    let private = ports.rsplit(':').next().and_then(|x| x.parse::<u64>().ok());
    json!({ "text": p.text, "public": p.public, "private": private, "type": kind })
}

fn container_json(c: &Container) -> Value {
    json!({
        "id": c.id, "name": c.name, "image": c.image, "imageId": c.image_id, "command": "", "created": c.created, "state": c.state,
        "status": c.status, "ports": c.ports.iter().map(port_json).collect::<Vec<_>>(), "project": c.project, "networks": c.networks,
        "mounts": c.mounts.iter().map(|m| json!({ "type": m.kind, "name": m.name, "source": "", "destination": m.destination, "rw": m.rw })).collect::<Vec<_>>(),
    })
}

async fn containers(key: &'static str, id: String) -> Res {
    let list = on(key, id, |h| h.containers()).await?;
    Ok(Json(json!(list.iter().map(container_json).collect::<Vec<_>>())))
}

async fn inspect(key: &'static str, id: String, cid: String) -> Res {
    Ok(Json(on(key, id, move |h| h.inspect(&cid)).await?))
}

async fn container_action(key: &'static str, id: String, cid: String, action: String) -> Result<Response, Fail> {
    on(key, id, move |h| h.container_action(&cid, &action)).await?;
    Ok(no_content())
}

async fn remove_container(key: &'static str, id: String, cid: String, q: Q) -> Result<Response, Fail> {
    let force = q.get("force").map(String::as_str) == Some("1");
    let volumes = q.get("v").map(String::as_str) == Some("1");
    on(key, id, move |h| h.remove_container(&cid, force, volumes)).await?;
    Ok(no_content())
}

async fn run(key: &'static str, id: String, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let b = body_of(b);
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let input = engine::RunInput { image: s("image"), name: s("name"), ports: s("ports"), env: s("env"), volumes: s("volumes"), command: s("command"), restart: s("restart"), interactive: b["interactive"].as_bool() == Some(true), auto_remove: b["autoRemove"].as_bool() == Some(true) };
    let (cid, warnings) = on(key, id, move |h| h.run(&input)).await?;
    Ok(created(json!({ "id": cid, "warnings": warnings })))
}

// ---------- images and pulls ----------

fn image_json(i: &Image) -> Value {
    json!({ "id": i.id, "tags": i.tags, "digests": [], "size": i.size, "created": i.created })
}

async fn images(key: &'static str, id: String) -> Res {
    let list = on(key, id, |h| h.images()).await?;
    Ok(Json(json!(list.iter().map(image_json).collect::<Vec<_>>())))
}

async fn remove_image(key: &'static str, id: String, image: String, q: Q) -> Res {
    let force = q.get("force").map(String::as_str) == Some("1");
    on(key, id, move |h| h.remove_image(&image, force)).await?;
    Ok(Json(json!([])))
}


async fn pull(key: &'static str, id: String, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let h = host(key, &id)?;
    let image = body_of(b)["image"].as_str().unwrap_or("").to_string();
    let job = engine::start_pull(eng(key), &id, &image)?;
    let j = job.clone();
    std::thread::spawn(move || {
        let r = h.run_pull(&j);
        *j.done.lock().unwrap() = Some(r);
    });
    let p = job.data.lock().unwrap().clone();
    Ok(created(json!({ "id": p.id, "hostId": p.host_id, "image": p.image, "state": p.state, "status": p.status, "current": p.current, "total": p.total, "layerCount": p.layer_count, "layersDone": p.layers_done, "error": p.error })))
}

async fn cancel_pull(key: &'static str, job: String) -> Result<Response, Fail> {
    let list = engine::pulls(eng(key)).lock().unwrap();
    let j = list.iter().find(|j| j.data.lock().unwrap().id == job).ok_or_else(|| Fail::not_found("Pull not found."))?;
    j.cancel.store(true, Ordering::Relaxed);
    Ok(no_content())
}

async fn clear_pulls(key: &'static str) -> Response {
    engine::pulls(eng(key)).lock().unwrap().retain(|j| j.data.lock().unwrap().state == "running");
    no_content()
}

// ---------- volumes ----------

fn volume_json(v: &Volume) -> Value {
    json!({
        "name": v.name, "driver": v.driver, "kind": v.kind, "device": v.device, "mountpoint": v.mountpoint,
        "created": v.created, "options": v.options, "anonymous": v.anonymous, "project": v.project,
    })
}

async fn volumes(key: &'static str, id: String) -> Res {
    let list = on(key, id, |h| h.volumes()).await?;
    Ok(Json(json!(list.iter().map(volume_json).collect::<Vec<_>>())))
}

async fn inspect_volume(key: &'static str, id: String, name: String) -> Res {
    Ok(Json(on(key, id, move |h| h.inspect_volume(&name)).await?))
}

async fn create_volume(key: &'static str, id: String, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let b = body_of(b);
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let kind = if s("kind").is_empty() { "local".to_string() } else { s("kind") };
    let input = engine::VolumeInput { kind, name: s("name"), path: s("path"), server: s("server"), username: s("username"), password: s("password"), domain: s("domain"), options: s("options"), labels: s("labels") };
    let v = on(key, id, move |h| h.create_volume(&input)).await?;
    Ok(created(volume_json(&v)))
}

async fn remove_volume(key: &'static str, id: String, name: String, q: Q) -> Result<Response, Fail> {
    let force = q.get("force").map(String::as_str) == Some("1");
    on(key, id, move |h| h.remove_volume(&name, force)).await?;
    Ok(no_content())
}

// ---------- networks, prunes and bulk actions ----------

fn network_json(n: &Network) -> Value {
    json!({ "id": n.id, "name": n.name, "driver": n.driver, "scope": n.scope, "internal": n.internal, "created": n.created, "builtin": n.builtin })
}

async fn networks(key: &'static str, id: String) -> Res {
    let list = on(key, id, |h| h.networks()).await?;
    Ok(Json(json!(list.iter().map(network_json).collect::<Vec<_>>())))
}

async fn remove_network(key: &'static str, id: String, net: String) -> Result<Response, Fail> {
    on(key, id, move |h| h.remove_network(&net)).await?;
    Ok(no_content())
}

/// One prune (`docker container/image/volume/network/builder prune`): what it deleted and the space it freed.
fn prune_kind(h: &Host, what: &str, all_images: bool) -> ER<Pruned> {
    match what {
        "containers" => h.prune_containers(),
        "images" => h.prune_images(all_images),
        "volumes" => h.prune_volumes(),
        "networks" => h.prune_networks(),
        "build-cache" => h.prune_build_cache(),
        _ => crate::views::docker::containers::http::fail(400, format!("Unknown kind \"{what}\".")),
    }
}

async fn prune(key: &'static str, id: String, what: &'static str, all: bool) -> Res {
    let p = on(key, id, move |h| prune_kind(h, what, all)).await?;
    Ok(Json(json!({ "deleted": p.count, "reclaimed": p.space })))
}

/// The most ids one bulk call takes (the page sends a long run in chunks, for its progress and Cancel).
const BULK_MAX: usize = 500;

/// `POST /api/<engine>/<host>/bulk {action, ids, options}` -> `{results: [{id, ok, error, detail}]}`: each id goes
/// through the same engine call (and its checks) as its single route, one after the other. Actions:
/// container.start / container.stop / container.restart / container.delete (options force, volumes),
/// image.delete (force), volume.delete, network.delete, and prune (ids: containers, images, volumes, networks,
/// build-cache; option imagesAll).
async fn bulk(key: &'static str, id: String, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let action = b["action"].as_str().unwrap_or("").to_string();
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let opt = |k: &str| b["options"][k].as_bool().unwrap_or(false);
    let (force, volumes, all_images) = (opt("force"), opt("volumes"), opt("imagesAll"));
    if ids.is_empty() {
        return Err(Fail::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(Fail::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    let known = ["container.start", "container.stop", "container.restart", "container.delete", "image.delete", "volume.delete", "network.delete", "prune"];
    if !known.contains(&action.as_str()) {
        return Err(Fail::bad(format!("Unknown action \"{action}\".")));
    }
    let results = on(key, id, move |h| {
        let mut out = Vec::new();
        for i in &ids {
            let r: ER<String> = match action.as_str() {
                "container.start" => h.container_action(i, "start").map(|_| String::new()),
                "container.stop" => h.container_action(i, "stop").map(|_| String::new()),
                "container.restart" => h.container_action(i, "restart").map(|_| String::new()),
                "container.delete" => h.remove_container(i, force, volumes).map(|_| String::new()),
                "image.delete" => h.remove_image(i, force).map(|_| String::new()),
                "volume.delete" => h.remove_volume(i, false).map(|_| String::new()),
                "network.delete" => h.remove_network(i).map(|_| String::new()),
                _ => prune_kind(h, i, all_images).map(|p| json!({ "deleted": p.count, "reclaimed": p.space }).to_string()),
            };
            out.push(match r {
                Ok(detail) if action == "prune" => json!({ "id": i, "ok": true, "result": serde_json::from_str::<Value>(&detail).unwrap_or(Value::Null) }),
                Ok(_) => json!({ "id": i, "ok": true }),
                Err(e) => json!({ "id": i, "ok": false, "error": e.message }),
            });
        }
        Ok(out)
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

async fn clone_volume(key: &'static str, id: String, name: String, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let target = body_of(b)["name"].as_str().unwrap_or("").to_string();
    let v = on(key, id, move |h| h.clone_volume(&name, &target)).await?;
    Ok(created(volume_json(&v)))
}

async fn disk_usage(key: &'static str, id: String) -> Res {
    let (d, refused) = on(key, id, |h| Ok((h.disk_usage()?, h.no_build_cache.load(Ordering::Relaxed)))).await?;
    let u = |x: &engine::Usage| json!({ "count": x.count, "active": x.active, "size": x.size, "reclaimable": x.reclaimable });
    let sizes: serde_json::Map<String, Value> = d.volume_sizes.iter().map(|(k, v)| (k.clone(), json!({ "size": v, "refCount": -1 }))).collect();
    // the build cache option shows only when the engine lists one and never refused /build/prune
    let cache = d.has_build_cache && !refused;
    Ok(Json(json!({ "images": u(&d.images), "containers": u(&d.containers), "volumes": u(&d.volumes), "buildCache": u(&d.build_cache), "volumeSizes": sizes, "dangling": d.dangling, "hasBuildCache": cache })))
}

/// A new private temp file here (for archives on their way to or from the engine).
fn temp_file(what: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("neximus-{what}-{}.{ext}", crate::views::firewall::netops::random_hex(8)))
}

/// A local file as a download (removed once sent or when the browser goes away).
async fn send_file(path: std::path::PathBuf, name: &str, mime: &str) -> Result<Response, Fail> {
    let f = tokio::fs::File::open(&path).await.map_err(|e| Fail::bad(e.to_string()))?;
    let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
    // unlinked now: the open file is read to its end, and nothing is left behind if the download stops
    let _ = tokio::fs::remove_file(&path).await;
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(f));
    let disposition = format!("attachment; filename=\"{}\"", name.replace(['"', '\\', '\r', '\n'], "_"));
    Ok(([(header::CONTENT_TYPE, mime.to_string()), (header::CONTENT_DISPOSITION, disposition), (header::CONTENT_LENGTH, len.to_string()), (header::CACHE_CONTROL, "no-store".to_string())], body).into_response())
}

/// A .tar.gz of everything in the volume (made here first, then sent).
async fn backup_volume(key: &'static str, id: String, name: String) -> Result<Response, Fail> {
    let file = temp_file("volume", "tar.gz");
    let (f2, n2) = (file.clone(), name.clone());
    if let Err(e) = on(key, id, move |h| h.backup_volume(&n2, &f2)).await {
        let _ = tokio::fs::remove_file(&file).await;
        return Err(e);
    }
    let (y, m, d) = crate::views::services::linux::civil(now_ms().div_euclid(86_400_000) + crate::views::services::linux::local_offset_min().div_euclid(1440));
    let mins = (now_ms() / 60_000 + crate::views::services::linux::local_offset_min()).rem_euclid(1440);
    send_file(file, &format!("{name}-{y}{m:02}{d:02}-{:02}{:02}.tar.gz", mins / 60, mins % 60), "application/gzip").await
}

/// The browser's .tar / .tar.gz (the request body), unpacked into the volume. ?replace=1 empties it first.
async fn restore_volume(key: &'static str, id: String, name: String, q: Q, body: Body) -> Result<Response, Fail> {
    host(key, &id)?;
    let replace = q.get("replace").map(String::as_str) == Some("1");
    let file = temp_file("restore", "tar");
    write_body(&file, body).await?;
    let f2 = file.clone();
    let r = on(key, id, move |h| h.restore_volume(&name, &f2, replace)).await;
    let _ = tokio::fs::remove_file(&file).await;
    r?;
    Ok(no_content())
}

// ---------- files ----------

/// A path of the file manager: inside a volume, under /volume (and not /volume itself for a change of the top
/// folder), as legacy volumePath.
fn path_of(target: &Target, v: &Value, not_root: bool) -> Result<String, Fail> {
    let p = v.as_str().unwrap_or("").to_string();
    if let Target::Volume(_) = target {
        let p2 = engine::remote_path(&p)?;
        let p2 = if p2.len() > 1 { p2.trim_end_matches('/').to_string() } else { p2 };
        if p2 != VOLUME_ROOT && !p2.starts_with(&format!("{VOLUME_ROOT}/")) {
            return Err(Fail::bad(format!("Paths of a volume start with {VOLUME_ROOT}.")));
        }
        if not_root && p2 == VOLUME_ROOT {
            return Err(Fail::bad("The top folder of a volume cannot be renamed or deleted."));
        }
        return Ok(p2);
    }
    Ok(p)
}

async fn on_files<T: Send + 'static>(key: &'static str, id: String, target: Target, f: impl FnOnce(&Host, &str) -> ER<T> + Send + 'static) -> Res<T> {
    let h = host(key, &id)?;
    blocking(move || Ok(on_target(&h, &target, |cid| f(&h, cid))?)).await
}

async fn files_list(key: &'static str, id: String, target: Target, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let root = if matches!(target, Target::Volume(_)) { VOLUME_ROOT } else { "/" };
    let dir = if b["path"].as_str().unwrap_or("").is_empty() { json!(root) } else { b["path"].clone() };
    let p = path_of(&target, &dir, false)?;
    let l = on_files(key, id, target, move |h, cid| h.list_files(cid, &p, root)).await?;
    Ok(Json(json!({
        "path": l.path, "parent": l.parent, "partial": l.partial, "readOnly": l.read_only, "note": l.note,
        "entries": l.entries.iter().map(|e| json!({ "name": e.name, "dir": e.dir, "link": e.link, "size": e.size, "mtime": e.mtime, "mode": e.mode, "perms": e.perms, "owner": e.owner })).collect::<Vec<_>>(),
    })))
}

async fn files_read(key: &'static str, id: String, target: Target, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let p = path_of(&target, &body_of(b)["path"], false)?;
    let d = on_files(key, id, target, move |h, cid| h.read_file(cid, &p)).await?;
    Ok(no_store(json!({ "path": d.path, "content": d.content, "size": d.content.len(), "mode": d.mode, "owner": d.owner })))
}

/// The editor's Save, "+ File" and uploads: the raw file is the request body.
async fn files_upload(key: &'static str, id: String, target: Target, q: Q, body: Body) -> Result<Response, Fail> {
    let p = path_of(&target, &json!(q.get("path").cloned().unwrap_or_default()), true)?;
    let create = q.get("create").map(String::as_str) == Some("1");
    host(key, &id)?;
    let file = temp_file("file", "bin");
    let size = write_body(&file, body).await?;
    let f2 = file.clone();
    let r = on_files(key, id, target, move |h, cid| {
        let f = crate::os::fs::File::open(&f2).map_err(|e| engine_err(e.to_string()))?;
        h.write_file(cid, &p, Box::new(f), size, create)
    })
    .await;
    let _ = tokio::fs::remove_file(&file).await;
    Ok(created(json!({ "path": r? })))
}

fn engine_err(m: String) -> crate::views::docker::containers::http::ApiError {
    crate::views::docker::containers::http::ApiError::new(400, m)
}

async fn files_op(key: &'static str, id: String, target: Target, op: &'static str, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let b = body_of(b);
    match op {
        "mkdir" => {
            let p = path_of(&target, &b["path"], true)?;
            on_files(key, id, target, move |h, cid| h.mkdir(cid, &p)).await?
        }
        "rename" => {
            let (from, to) = (path_of(&target, &b["from"], true)?, path_of(&target, &b["to"], true)?);
            on_files(key, id, target, move |h, cid| h.rename(cid, &from, &to)).await?
        }
        "chmod" => {
            let p = path_of(&target, &b["path"], false)?;
            let mode = b["mode"].as_str().map(String::from).unwrap_or_else(|| b["mode"].to_string());
            on_files(key, id, target, move |h, cid| h.chmod(cid, &p, &mode)).await?
        }
        _ => {
            let paths: Vec<String> = b["paths"].as_array().cloned().unwrap_or_default().iter().map(|x| path_of(&target, x, true)).collect::<Result<_, _>>()?;
            on_files(key, id, target, move |h, cid| h.remove_files(cid, &paths)).await?
        }
    }
    Ok(no_content())
}

async fn files_download(key: &'static str, id: String, target: Target, q: Q) -> Result<Response, Fail> {
    let p = path_of(&target, &json!(q.get("path").cloned().unwrap_or_default()), false)?;
    let file = temp_file("download", "bin");
    let f2 = file.clone();
    let r = on_files(key, id, target, move |h, cid| {
        let (name, dir) = h.download_name(cid, &p)?;
        h.download(cid, &p, &f2)?;
        Ok((name, dir))
    })
    .await;
    match r {
        Ok((name, dir)) => send_file(file, &name, if dir { "application/x-tar" } else { "application/octet-stream" }).await,
        Err(e) => {
            let _ = tokio::fs::remove_file(&file).await;
            Err(e)
        }
    }
}

// ---------- terminal and log sessions ----------

fn home() -> String {
    crate::store::home().to_string_lossy().into_owned()
}

/// Starts `exec -it` in a terminal of its own (the engine's CLI, as the host is reached).
fn spawn_exec(h: &Host, cid: &str, user: &str, cmd: &[String]) -> Result<Arc<Session>, Fail> {
    let (program, args, env) = h.exec_terminal(cid, user, cmd);
    if crate::agents::which(&program).is_none() {
        return Err(Fail::bad(format!("{program} is not installed on this machine: it is needed for the terminal.")));
    }
    let term = Session::spawn(Launch { program, args, cwd: home(), env, banner: String::new() }, 120, 32).map_err(Fail::bad)?;
    type_ssh_password(h, &term);
    Ok(term)
}

/// Over ssh, a saved password is typed into ssh's first login prompt (as the desktop menu does).
fn type_ssh_password(h: &Host, term: &Arc<Session>) {
    let pw = h.server.as_ref().filter(|_| matches!(h.reach, engine::Reach::Ssh(_))).map(|s| s.password_enc.clone()).filter(|p| !p.is_empty()).and_then(|p| crate::secrets::unprotect(&p).ok());
    if let Some(pw) = pw {
        let t = term.clone();
        std::thread::spawn(move || {
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if !t.is_live() {
                    return;
                }
                if t.text(20).to_lowercase().trim_end().ends_with("password:") {
                    t.write(format!("{pw}\r").as_bytes());
                    return;
                }
            }
        });
    }
}

/// The engine's log stream, written into a terminal with no program (stderr in red), until it ends or is stopped.
fn start_logs(key: &'static str, h: Arc<Host>, cid: String, term: Arc<Session>, state: Arc<AtomicU8>, cancel_slot: Arc<Mutex<Option<Arc<AtomicBool>>>>) {
    state.store(0, Ordering::Relaxed);
    std::thread::spawn(move || {
        let (mut res, multiplexed) = match h.logs(&cid) {
            Ok(r) => r,
            Err(e) => {
                term.feed(format!("\r\n\x1b[31m[neximus] {}\x1b[0m\r\n", e.message).as_bytes());
                state.store(3, Ordering::Relaxed);
                return;
            }
        };
        let cancel = res.cancel_handle();
        *cancel_slot.lock() = Some(cancel.clone());
        state.store(1, Ordering::Relaxed);
        let mut out_tail: Vec<u8> = Vec::new();
        let mut err_tail: Vec<u8> = Vec::new();
        // whole lines only (a line split between two reads would get two colours)
        let emit = |tail: &mut Vec<u8>, data: &[u8], stderr: bool, flush: bool| {
            tail.extend_from_slice(data);
            let cut = if flush { tail.len() } else { tail.iter().rposition(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0) };
            if cut == 0 {
                return;
            }
            let chunk: Vec<u8> = tail.drain(..cut).collect();
            let text = String::from_utf8_lossy(&chunk).replace("\r\n", "\n").replace('\n', "\r\n");
            if stderr && !text.contains('\x1b') {
                term.feed(format!("\x1b[91m{text}\x1b[0m").as_bytes());
            } else {
                term.feed(text.as_bytes());
            }
        };
        if multiplexed {
            while let Ok(Some((t, p))) = crate::views::docker::containers::http::read_frame(&mut res) {
                if t == 2 {
                    emit(&mut err_tail, &p, true, false)
                } else {
                    emit(&mut out_tail, &p, false, false)
                }
            }
        } else {
            use std::io::Read;
            let mut buf = [0u8; 16 * 1024];
            loop {
                match res.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => emit(&mut out_tail, &buf[..n], false, false),
                }
            }
        }
        emit(&mut out_tail, &[], false, true);
        emit(&mut err_tail, &[], true, true);
        let stopped = cancel.load(Ordering::Relaxed);
        let alive = h.alive.load(Ordering::Relaxed);
        let reason = if stopped && alive {
            "stopped from Neximus".to_string()
        } else if !alive {
            format!("disconnected from {}", eng(key).name)
        } else {
            "log stream ended (the container stopped)".to_string()
        };
        term.feed(format!("\r\n\x1b[90m[neximus] {reason}\x1b[0m\r\n").as_bytes());
        state.store(if stopped { 2 } else { 3 }, Ordering::Relaxed);
    });
}

fn stop(s: &Sess) {
    match s.kind {
        Kind::Exec => {
            if s.term.is_live() {
                s.term.stop();
            }
        }
        Kind::Logs => {
            if let Some(c) = s.log_cancel.lock().as_ref() {
                c.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// (name, id, running, paused) of a container.
fn container_info(h: &Host, cid: &str) -> ER<(String, String, bool, bool)> {
    let info = h.inspect(cid)?;
    let id = info["Id"].as_str().unwrap_or(cid).to_string();
    let name = info["Name"].as_str().map(|n| n.trim_start_matches('/').to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| id.chars().take(12).collect());
    Ok((name, id, info["State"]["Running"].as_bool() == Some(true), info["State"]["Paused"].as_bool() == Some(true)))
}

async fn open_terminal(key: &'static str, id: String, cid: String, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let b = body_of(b);
    let text: String = b["command"].as_str().unwrap_or("").trim().chars().take(500).collect();
    let user = b["user"].as_str().unwrap_or("").trim().to_string();
    if !user.is_empty() && !(user.split(':').count() <= 2 && user.split(':').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)))) {
        return Err(Fail::bad("User must be a name or id, optionally with a group (e.g. root or 1000:1000)."));
    }
    let h = host(key, &id)?;
    let cmd = if text.is_empty() { vec!["sh".to_string(), "-c".to_string(), engine::AUTO_SHELL.to_string()] } else { engine::split_args(&text) };
    let (h2, u2, c2) = (h.clone(), user.clone(), cmd.clone());
    let (name, full_id, term) = blocking(move || {
        let (name, full_id, running, paused) = container_info(&h2, &cid)?;
        if paused {
            return Err(Fail::conflict(format!("{name} is paused. Unpause it to open a terminal.")));
        }
        if !running {
            return Err(Fail::conflict(format!("{name} is not running. Start it to open a terminal.")));
        }
        Ok((name, full_id.clone(), spawn_exec(&h2, &full_id, &u2, &c2)?))
    })
    .await?;
    let s = Sess {
        id: crate::agents::uuid(),
        kind: Kind::Exec,
        host_id: id,
        container_id: full_id,
        container_name: name,
        command: if text.is_empty() { "bash (or sh)".into() } else { text },
        user,
        cmd,
        cwd: String::new(),
        term,
        log_state: Arc::new(AtomicU8::new(0)),
        log_cancel: Arc::new(Mutex::new(None)),
        started_at: now_ms(),
        gen: Arc::new(Notify::new()),
    };
    let v = session_json(&s);
    reg(key).lock().sessions.push(s);
    Ok(created(v))
}

async fn open_logs(key: &'static str, id: String, cid: String) -> Result<Response, Fail> {
    let h = host(key, &id)?;
    let h2 = h.clone();
    let (name, full_id, _, _) = blocking(move || Ok(container_info(&h2, &cid)?)).await?;
    let s = Sess {
        id: crate::agents::uuid(),
        kind: Kind::Logs,
        host_id: id,
        container_id: full_id.clone(),
        container_name: name,
        command: format!("logs --follow --tail {}", engine::LOG_TAIL),
        user: String::new(),
        cmd: Vec::new(),
        cwd: String::new(),
        term: Session::viewer(120, 32),
        log_state: Arc::new(AtomicU8::new(0)),
        log_cancel: Arc::new(Mutex::new(None)),
        started_at: now_ms(),
        gen: Arc::new(Notify::new()),
    };
    start_logs(key, h, full_id, s.term.clone(), s.log_state.clone(), s.log_cancel.clone());
    let v = session_json(&s);
    reg(key).lock().sessions.push(s);
    Ok(created(v))
}

fn find_session<T>(key: &str, sid: &str, f: impl FnOnce(&mut Sess) -> T) -> Result<T, Fail> {
    let mut r = reg(key).lock();
    let s = r.sessions.iter_mut().find(|s| s.id == sid).ok_or_else(|| Fail::not_found("Session not found."))?;
    Ok(f(s))
}

async fn stop_session(key: &'static str, sid: String) -> Res {
    Ok(Json(find_session(key, &sid, |s| {
        stop(s);
        session_json(s)
    })?))
}

async fn reopen_session(key: &'static str, sid: String) -> Res {
    let (kind, host_id, cid, user, cmd, running, term, cwd) = find_session(key, &sid, |s| {
        let running = match s.kind {
            Kind::Exec => s.term.is_live(),
            Kind::Logs => s.log_state.load(Ordering::Relaxed) <= 1,
        };
        (s.kind, s.host_id.clone(), s.container_id.clone(), s.user.clone(), s.cmd.clone(), running, s.term.clone(), s.cwd.clone())
    })?;
    if running {
        return Ok(Json(find_session(key, &sid, |s| session_json(s))?));
    }
    let h = match host(key, &host_id) {
        Ok(h) => h,
        Err(e) => {
            term.feed(format!("\r\n\x1b[31m[neximus] {}\x1b[0m\r\n", e.message()).as_bytes());
            return Err(e);
        }
    };
    match kind {
        Kind::Exec => {
            let h2 = h.clone();
            let t2 = term.clone();
            let next = blocking(move || {
                // a compose session runs its command again
                if cid.is_empty() {
                    return extra::spawn_cli(&h2, cmd, &cwd);
                }
                let (name, _, running, _) = container_info(&h2, &cid)?;
                if !running {
                    let e = format!("{name} is not running. Start it first.");
                    t2.feed(format!("\r\n\x1b[31m[neximus] {e}\x1b[0m\r\n").as_bytes());
                    return Err(Fail::conflict(e));
                }
                spawn_exec(&h2, &cid, &user, &cmd)
            })
            .await?;
            find_session(key, &sid, |s| {
                s.term = next;
                s.started_at = now_ms();
                // the browser's terminal connects again, to the new one
                s.gen.notify_waiters();
            })?;
        }
        Kind::Logs => {
            term.feed(b"\x1bc");
            let (state, slot) = find_session(key, &sid, |s| {
                s.started_at = now_ms();
                (s.log_state.clone(), s.log_cancel.clone())
            })?;
            start_logs(key, h, cid, term, state, slot);
        }
    }
    Ok(Json(find_session(key, &sid, |s| session_json(s))?))
}

async fn remove_session(key: &'static str, sid: String) -> Response {
    let mut r = reg(key).lock();
    if let Some(i) = r.sessions.iter().position(|s| s.id == sid) {
        let s = r.sessions.remove(i);
        stop(&s);
        s.gen.notify_waiters();
    }
    no_content()
}

/// `/ws/<key>?id=SESSION`: the session's terminal in the browser (crate::server::ws::terminal), closed when the
/// session gets a new terminal (reopen) or is removed, so the page connects again (or learns it is gone: 4404).
async fn session_ws(key: &'static str, ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let sid = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let found = reg(key).lock().sessions.iter().find(|s| s.id == sid).map(|s| (s.term.clone(), s.gen.clone()));
        match found {
            None => crate::server::ws::terminal(socket, None).await,
            Some((term, gen)) => {
                let changed = gen.notified();
                tokio::select! {
                    _ = crate::server::ws::terminal(socket, Some(term)) => {}
                    _ = changed => {}
                }
            }
        }
    })
}
