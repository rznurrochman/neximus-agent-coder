//! The Virtual machines page: the VMs Neximus runs with QEMU and the libvirt domains, on this machine or on a saved
//! SSH server (src/vms/, the menu src/views/vms.rs). The screen is the VM's VNC socket proxied over a WebSocket for
//! noVNC (`/ws/vms/screen`), the serial console and SSH are terminal sessions (`/ws/vms/console`).
//!
//! The web version keeps its own state here (like the desktop menu keeps its own): the servers it logged in to,
//! what each host has installed, the last poll of each host and the live graphs, what is busy, and the template
//! jobs. Every change the desktop menu makes with a dialog is a call here; the page asks its questions first.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{blocking, now_ms, str_of};
use crate::app;
use crate::server::{on_ui, ApiError, ApiResult};
use crate::term::{Launch, Session};
use crate::views::vms as view;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use view::vmcore::def::{Disk, Forward, Share, VmDef, COLLECTION};
use view::vmcore::host::{self, Caps, Host, LoginError, Stream};
use view::vmcore::libvirt::{self, DomStats, Domain};
use view::vmcore::qemu::{self, Paths};
use view::vmcore::stats::{self, History, Rates, Sample};
use view::vmcore::{self as vc, cloudinit, img, serial, templates, usb};

const LOCAL: &str = "";
/// Points kept for the graphs (one poll every 2 s: 4 minutes), as the desktop menu.
const HISTORY: usize = 120;

pub fn routes() -> Router {
    Router::new()
        .route("/api/vms/hosts", get(hosts))
        .route("/api/vms/hosts/{id}/connect", post(connect))
        .route("/api/vms/hosts/{id}/disconnect", post(disconnect))
        .route("/api/vms", get(list))
        .route("/api/vms/op", post(op))
        .route("/api/vms/storage", get(storage))
        .route("/api/vms/snapshots", get(snapshots))
        .route("/api/vms/usb", get(usb_list))
        .route("/api/vms/network", get(network))
        .route("/api/vms/console", post(console_open).delete(console_close))
        .route("/api/vms/wizard", get(wizard_info))
        .route("/api/vms/create", post(create))
        .route("/api/vms/templates", get(templates_info).post(template_start))
        .route("/api/vms/jobs/{id}/cancel", post(job_cancel))
        .route("/api/vms/jobs/{id}", axum::routing::delete(job_close))
        .route("/api/vms/files", get(files))
        .route("/ws/vms/screen", get(screen_ws))
        .route("/ws/vms/console", get(console_ws))
}

// ---------- state ----------

#[derive(Default)]
struct HostInfo {
    caps: Option<Caps>,
    version: String,
    connecting: bool,
    error: Option<String>,
}

/// What the last poll of a host read.
#[derive(Default)]
struct Polled {
    at: Option<Instant>,
    pids: HashMap<String, u32>,
    status: HashMap<String, String>,
    domains: Vec<Domain>,
    libvirt_error: Option<String>,
}

#[derive(Default)]
struct Stats {
    prev: HashMap<String, Sample>,
    dom_prev: HashMap<String, (f64, DomStats)>,
    rates: HashMap<String, Rates>,
    hist: HashMap<String, History>,
}

/// The end of a piece of work, shown once by the page (it toasts it when `at` is new).
struct Done {
    ok: bool,
    message: String,
    at: i64,
}

/// A template being made (as the desktop menu's job card).
#[derive(Default)]
struct JobInfo {
    host: String,
    title: String,
    text: String,
    /// 0..1, or -1 when unknown
    frac: f32,
    done: bool,
    error: Option<String>,
    download: Option<Arc<templates::Download>>,
    cancelled: bool,
    /// the key of the VM made
    key: String,
}

type Job = Arc<Mutex<JobInfo>>;

#[derive(Default)]
struct St {
    /// the servers logged in to (this machine is always there)
    hosts: HashMap<String, Host>,
    info: HashMap<String, HostInfo>,
    polled: HashMap<String, Polled>,
    polling: HashSet<String>,
    stats: HashMap<String, Stats>,
    /// "host|key" → what it is doing
    busy: HashMap<String, String>,
    done: HashMap<String, Done>,
    jobs: Vec<(String, Job)>,
    /// "host|key" → (kind, session) of the console tab
    consoles: HashMap<String, (String, Arc<Session>)>,
    /// bytes of each screen proxied (the estimate of a user-mode NAT VM's network subtracts them)
    screen_bytes: HashMap<String, Arc<AtomicU64>>,
}

static ST: LazyLock<Mutex<St>> = LazyLock::new(|| Mutex::new(St::default()));

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    f(&mut ST.lock())
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, msg.into())
}

fn bkey(host: &str, key: &str) -> String {
    format!("{host}|{key}")
}

fn host_of(id: &str) -> Option<Host> {
    if id == LOCAL {
        return Some(Host::Local);
    }
    st(|s| s.hosts.get(id).cloned()).filter(|h| h.alive())
}

fn need_host(id: &str) -> ApiResult<Host> {
    host_of(id).ok_or_else(|| conflict("Not connected to this host: connect first."))
}

/// What a host has installed (found once per connection, in a thread), and its QEMU version.
async fn caps_of(id: &str, h: &Host) -> Caps {
    if let Some(c) = st(|s| s.info.get(id).and_then(|i| i.caps.clone())) {
        return c;
    }
    let h2 = h.clone();
    let (caps, version) = blocking(move || {
        let caps = host::detect(&h2);
        let version = caps
            .bin("qemu-system-x86_64")
            .and_then(|q| h2.run(&[q.to_string(), "--version".into()]).ok())
            .and_then(|o| o.stdout.lines().next().map(|l| l.replace("QEMU emulator version ", "").split_whitespace().next().unwrap_or("").to_string()))
            .unwrap_or_default();
        (caps, version)
    })
    .await
    .unwrap_or_default();
    st(|s| {
        let i = s.info.entry(id.to_string()).or_default();
        i.caps = Some(caps.clone());
        i.version = version;
    });
    caps
}

fn gib(mib: u64) -> String {
    if mib >= 1024 && mib % 1024 == 0 {
        format!("{} GiB", mib / 1024)
    } else if mib >= 1024 {
        format!("{:.1} GiB", mib as f64 / 1024.0)
    } else {
        format!("{mib} MiB")
    }
}

fn short_path(p: &str) -> String {
    let home = crate::store::home().to_string_lossy().into_owned();
    if !home.is_empty() && p.starts_with(&home) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    }
}

// ---------- the store ----------

async fn all_defs() -> ApiResult<Vec<VmDef>> {
    on_ui(|| app::with(|a| a.store.items(COLLECTION)).iter().filter_map(VmDef::from_json).collect()).await
}

async fn defs_of(host_id: &str) -> ApiResult<Vec<VmDef>> {
    let mut v: Vec<VmDef> = all_defs().await?.into_iter().filter(|d| d.host == host_id).collect();
    v.sort_by_key(|d| d.name.to_lowercase());
    Ok(v)
}


async fn save_def(d: VmDef) -> ApiResult<()> {
    on_ui(move || app::with(|a| a.store.put(COLLECTION, &d.id, &d.to_json()))).await
}

fn servers_now() -> Vec<crate::views::docker::containers::ssh::Server> {
    app::with(|a| host::servers(&a.store))
}

/// A free host port for a forward, from `start` up: not used by another VM, and (on this machine) not taken.
fn free_port(all: &[VmDef], start: u16, local: bool, taken_extra: &[u16]) -> u16 {
    let used: HashSet<u16> = all.iter().flat_map(|d| d.port_forwards.iter().map(|f| f.host_port)).chain(taken_extra.iter().copied()).collect();
    (start..u16::MAX).find(|p| !used.contains(p) && (!local || std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())).unwrap_or(start)
}

// ---------- hosts ----------

async fn hosts() -> ApiResult<Json<Value>> {
    let servers = on_ui(servers_now).await?;
    let mut out = vec![json!({ "id": LOCAL, "name": "This machine", "local": true, "connected": true, "connecting": false, "error": null })];
    for s in servers {
        let (connected, connecting, error) = st(|x| (x.hosts.get(&s.id).is_some_and(|h| h.alive()), x.info.get(&s.id).is_some_and(|i| i.connecting), x.info.get(&s.id).and_then(|i| i.error.clone())));
        out.push(json!({ "id": s.id, "name": s.name, "target": s.target(), "color": s.color, "local": false, "connected": connected, "connecting": connecting, "error": error }));
    }
    Ok(Json(json!({ "hosts": out })))
}

/// Logs in to a saved server: 409 with the host key to confirm first, 502 when the login fails.
async fn connect(Path(id): Path<String>, body: Option<Json<Value>>) -> Response {
    let trust = body.and_then(|b| b.0.get("trustHostKey").and_then(Value::as_str).map(String::from));
    let id2 = id.clone();
    let server = match on_ui(move || servers_now().into_iter().find(|s| s.id == id2)).await {
        Ok(Some(s)) => s,
        Ok(None) => return ApiError::not_found("No such server.").into_response(),
        Err(e) => return e.into_response(),
    };
    if st(|s| s.info.get(&id).is_some_and(|i| i.connecting)) {
        return conflict("Already connecting.").into_response();
    }
    let password = if server.password_enc.is_empty() {
        String::new()
    } else {
        match crate::secrets::unprotect(&server.password_enc) {
            Ok(p) => p,
            Err(e) => return ApiError::bad(format!("The saved password of {} cannot be decrypted: {e}", server.name)).into_response(),
        }
    };
    st(|s| {
        let i = s.info.entry(id.clone()).or_default();
        i.connecting = true;
        i.error = None;
    });
    let srv = server.clone();
    let r = blocking(move || host::login(&srv, &password, trust.as_deref())).await;
    st(|s| s.info.entry(id.clone()).or_default().connecting = false);
    match r {
        Ok(Ok((h, trusted))) => {
            if let Some(fp) = trusted {
                let sid = id.clone();
                let _ = on_ui(move || {
                    app::with(|a| {
                        if let Some(mut doc) = a.store.items("servers").into_iter().find(|d| d["id"].as_str() == Some(sid.as_str())) {
                            doc["knownHostKey"] = json!(fp);
                            a.store.put("servers", &sid, &doc);
                        }
                    })
                })
                .await;
            }
            st(|s| {
                s.hosts.insert(id.clone(), h.clone());
                let i = s.info.entry(id.clone()).or_default();
                i.caps = None;
                s.polled.remove(&id);
            });
            caps_of(&id, &h).await;
            Json(json!({ "ok": true, "message": format!("Connected to {}", server.name) })).into_response()
        }
        Ok(Err(LoginError::HostKey { fingerprint, key_type, host, port, changed })) => {
            let msg = if changed { format!("The host key of {host}:{port} has CHANGED.") } else { format!("{host}:{port} is not known yet: check its host key.") };
            (StatusCode::CONFLICT, Json(json!({ "error": msg, "hostKey": { "fingerprint": fingerprint, "type": key_type, "host": host, "port": port, "changed": changed } }))).into_response()
        }
        Ok(Err(LoginError::Failed(e))) => {
            st(|s| s.info.entry(id.clone()).or_default().error = Some(e.clone()));
            (StatusCode::BAD_GATEWAY, Json(json!({ "error": e }))).into_response()
        }
        Err(e) => e.into_response(),
    }
}

async fn disconnect(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if id == LOCAL {
        return Err(ApiError::bad("This machine is always there."));
    }
    let (h, consoles) = st(|s| {
        s.polled.remove(&id);
        s.stats.remove(&id);
        let prefix = format!("{id}|");
        let keys: Vec<String> = s.consoles.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
        let c: Vec<Arc<Session>> = keys.iter().filter_map(|k| s.consoles.remove(k)).map(|x| x.1).collect();
        (s.hosts.remove(&id), c)
    });
    for c in consoles {
        c.stop();
    }
    if let Some(Host::Remote(r)) = h {
        r.conn.close();
    }
    Ok(Json(json!({ "ok": true })))
}

/// The bar of the page: the state of the host, what it has, and what is missing (the desktop menu's texts).
fn host_json(id: &str, name: &str) -> Value {
    let (connected, connecting, error, caps, version, libvirt_error) = st(|s| {
        let i = s.info.get(id);
        (
            id == LOCAL || s.hosts.get(id).is_some_and(|h| h.alive()),
            i.is_some_and(|i| i.connecting),
            i.and_then(|i| i.error.clone()),
            i.and_then(|i| i.caps.clone()),
            i.map(|i| i.version.clone()).unwrap_or_default(),
            s.polled.get(id).and_then(|p| p.libvirt_error.clone()),
        )
    });
    let mut info = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let local = id == LOCAL;
    if let Some(c) = &caps {
        if c.has("qemu-system-x86_64") {
            info.push(format!("QEMU {version}"));
        }
        if c.kvm {
            info.push("KVM".into());
        }
        if !c.ovmf.is_empty() {
            info.push("UEFI".into());
        }
        if c.has("swtpm") {
            info.push("TPM".into());
        }
        if c.has("virsh") {
            info.push("libvirt".into());
        }
        if c.arch.len() > 1 {
            info.push(format!("{} · {} CPUs · {}", c.arch, c.cpus, gib(c.mem_mib)));
        }
        let pac = |what: &str, cmd: &str| format!("{what} ({cmd})");
        let hint = |key: &str| if local { crate::views::help::install_hint(key) } else { crate::views::help::package_hint(key) };
        if !c.has("qemu-system-x86_64") {
            missing.push(pac("QEMU is not installed: Neximus cannot run VMs here", &hint("qemu")));
        }
        if c.has("qemu-system-x86_64") && !c.kvm {
            missing.push(pac("/dev/kvm is not usable: VMs run without acceleration, slowly", "sudo usermod -aG kvm $USER, then log in again"));
        }
        if !c.has("qemu-img") {
            missing.push(pac("qemu-img is missing: Neximus writes qcow2 disks itself and uses QEMU to resize and convert; reverting a stopped VM's snapshot needs it", &hint("qemu-img")));
        }
        if !c.has("virsh") {
            missing.push(pac("libvirt is not installed: the VMs of virt-manager are not listed", &format!("{}, then enable libvirtd and join the libvirt group", hint("libvirt"))));
        } else if let Some(e) = &libvirt_error {
            missing.push(format!("libvirt: {e}"));
        }
        if c.ovmf.is_empty() {
            missing.push(pac("no UEFI firmware: VMs boot with BIOS only", &hint("ovmf")));
        }
        if !c.has("swtpm") {
            missing.push(pac("no TPM emulator (Windows 11 needs one)", &hint("swtpm")));
        }
        if c.iso_tool().is_none() {
            missing.push(pac("no ISO tool: cloud-init seeds are given as a FAT drive instead of an ISO", &hint("xorriso")));
        }
        if !c.has("virtiofsd") {
            missing.push(pac("virtiofsd is missing: shared folders use 9p", &hint("virtiofsd")));
        }
    }
    if let Some(e) = &error {
        missing.insert(0, e.clone());
    }
    let status = if connecting {
        "connecting…"
    } else if !connected {
        if error.is_some() {
            "not connected (error)"
        } else {
            "not connected"
        }
    } else if caps.is_none() {
        "looking for QEMU…"
    } else {
        "ready"
    };
    json!({
        "id": id, "name": name, "local": local, "connected": connected, "connecting": connecting, "error": error,
        "status": status, "info": info.join(" · "), "missing": missing,
        "qemu": caps.as_ref().is_some_and(|c| c.has("qemu-system-x86_64")), "libvirt": caps.as_ref().is_some_and(|c| c.has("virsh")),
        "shareKind": caps.as_ref().map(qemu::share_kind).unwrap_or("9p"),
        "cpus": caps.as_ref().map(|c| c.cpus).unwrap_or(0), "memMib": caps.as_ref().map(|c| c.mem_mib).unwrap_or(0),
    })
}

// ---------- the list (a poll) ----------

/// Reads which VMs run, their state and counters (in a thread), at most every 1.5 s per host (several pages share
/// it), and keeps the graphs.
async fn poll(host_id: &str, h: &Host, caps: &Caps, defs: &[VmDef]) {
    let due = st(|s| {
        let recent = s.polled.get(host_id).and_then(|p| p.at).is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        if recent || s.polling.contains(host_id) {
            return false;
        }
        s.polling.insert(host_id.to_string());
        true
    });
    if !due {
        return;
    }
    let ids: Vec<String> = defs.iter().map(|d| d.id.clone()).collect();
    let received: HashMap<String, u64> = st(|s| {
        let prefix = format!("{host_id}|nx:");
        s.screen_bytes.iter().filter_map(|(k, v)| k.strip_prefix(&prefix).map(|id| (id.to_string(), v.load(Ordering::Relaxed)))).collect()
    });
    let with_libvirt = caps.has("virsh");
    let h2 = h.clone();
    let r = blocking(move || {
        let pids = qemu::probe_all(&h2, &ids);
        let mut status = HashMap::new();
        let list: Vec<(String, u32)> = pids.iter().map(|(k, v)| (k.clone(), *v)).collect();
        let mut samples = stats::sample_all(&h2, &list);
        for (id, _) in &list {
            if let Ok(x) = qemu::status(&h2, id) {
                status.insert(id.clone(), x);
            }
            if let (Some(s), Some((rd, wr))) = (samples.get_mut(id), qemu::blockstats(&h2, id)) {
                s.disk_rd = rd;
                s.disk_wr = wr;
                stats::estimate_net(s, received.get(id).copied().unwrap_or(0));
            }
        }
        let domains = with_libvirt.then(|| libvirt::list(&h2));
        let domstats = if with_libvirt { libvirt::stats(&h2) } else { HashMap::new() };
        let tck = stats::clk_tck_of(&h2);
        (pids, status, samples, domains, domstats, tck)
    })
    .await;
    let vcpus: HashMap<String, u32> = defs.iter().map(|d| (d.id.clone(), d.cpus)).collect();
    let h3 = h.clone();
    st(|s| {
        s.polling.remove(host_id);
        let Ok((pids, status, samples, domains, domstats, tck)) = r else { return };
        let p = s.polled.entry(host_id.to_string()).or_default();
        // VMs that stopped: their monitor connection goes
        for id in p.pids.keys().filter(|k| !pids.contains_key(*k)) {
            qemu::drop_qmp(&h3, id);
        }
        p.at = Some(Instant::now());
        p.pids = pids;
        p.status = status;
        match domains {
            Some(Ok(d)) => {
                p.domains = d;
                p.libvirt_error = None;
            }
            Some(Err(e)) => {
                p.domains.clear();
                p.libvirt_error = Some(e);
            }
            None => p.domains.clear(),
        }
        let running: HashSet<String> = p.pids.keys().map(|k| format!("nx:{k}")).chain(p.domains.iter().filter(|d| d.running).map(|d| format!("lv:{}", d.name))).collect();
        let stt = s.stats.entry(host_id.to_string()).or_default();
        for (id, cur) in samples {
            let key = format!("nx:{id}");
            if let Some(prev) = stt.prev.get(&key) {
                let r = stats::rates(prev, &cur, tck, vcpus.get(&id).copied().unwrap_or(1));
                stt.rates.insert(key.clone(), r);
                stt.hist.entry(key.clone()).or_insert_with(|| History::new(HISTORY)).push(r);
            }
            stt.prev.insert(key, cur);
        }
        let now = stats::now();
        for (name, cur) in domstats {
            let key = format!("lv:{name}");
            if let Some((t, prev)) = stt.dom_prev.get(&key) {
                let r = stats::from_domstats(prev, &cur, (now - t).max(0.1));
                stt.rates.insert(key.clone(), r);
                stt.hist.entry(key.clone()).or_insert_with(|| History::new(HISTORY)).push(r);
            }
            stt.dom_prev.insert(key, (now, cur));
        }
        stt.prev.retain(|k, _| running.contains(k));
        stt.dom_prev.retain(|k, _| running.contains(k));
        stt.rates.retain(|k, _| running.contains(k));
    });
}

/// A row of the list: a VM of Neximus or a libvirt domain.
#[derive(Clone)]
struct Item {
    key: String,
    nx: bool,
    name: String,
    running: bool,
    paused: bool,
    state: String,
    pid: Option<u32>,
    def: Option<VmDef>,
    dom: Option<Domain>,
}

fn items(host_id: &str, defs: &[VmDef]) -> Vec<Item> {
    st(|s| {
        let p = s.polled.get(host_id);
        let mut out = Vec::new();
        for d in defs {
            let pid = p.and_then(|p| p.pids.get(&d.id).copied());
            let status = p.and_then(|p| p.status.get(&d.id).cloned());
            let running = pid.is_some();
            let paused = running && status.as_deref().is_some_and(|x| x == "paused" || x == "suspended" || x == "prelaunch");
            let state = if !running { "stopped".to_string() } else { status.unwrap_or_else(|| "running".into()) };
            out.push(Item { key: format!("nx:{}", d.id), nx: true, name: d.name.clone(), running, paused, state, pid, def: Some(d.clone()), dom: None });
        }
        for dom in p.map(|p| p.domains.clone()).unwrap_or_default() {
            out.push(Item { key: format!("lv:{}", dom.name), nx: false, name: dom.name.clone(), running: dom.running, paused: dom.paused, state: dom.state.clone(), pid: None, def: None, dom: Some(dom) });
        }
        out
    })
}

/// The VM of a key, with its state of the last poll (polled now when there is none yet).
async fn item_of(host_id: &str, key: &str) -> ApiResult<(Host, Caps, Item)> {
    let h = need_host(host_id)?;
    let caps = caps_of(host_id, &h).await;
    let defs = defs_of(host_id).await?;
    if st(|s| s.polled.get(host_id).and_then(|p| p.at).is_none()) {
        poll(host_id, &h, &caps, &defs).await;
    }
    let it = items(host_id, &defs).into_iter().find(|i| i.key == key).ok_or_else(|| ApiError::not_found("No such VM on this host."))?;
    Ok((h, caps, it))
}

fn rates_json(r: &Rates) -> Value {
    json!({ "cpu": r.cpu_pct, "cpuVm": r.cpu_pct_vm, "memMib": r.mem_mib, "diskRd": r.disk_rd_bps, "diskWr": r.disk_wr_bps, "netRx": r.net_rx_bps, "netTx": r.net_tx_bps })
}

fn item_json(host_id: &str, i: &Item, s: &St) -> Value {
    let bk = bkey(host_id, &i.key);
    let busy = s.busy.get(&bk).cloned();
    let done = s.done.get(&bk).map(|d| json!({ "ok": d.ok, "message": d.message, "at": d.at }));
    let rates = s.stats.get(host_id).and_then(|x| x.rates.get(&i.key)).map(rates_json);
    let (backend, detail) = match (&i.def, &i.dom) {
        (Some(d), _) => ("QEMU", format!("{} vCPU · {} · {}", d.cpus, gib(d.memory as u64), view::os_label(d))),
        (_, Some(d)) => ("libvirt", format!("{} vCPU · {}{}", d.vcpus, gib(d.memory_mib), if d.autostart { " · autostart" } else { "" })),
        _ => ("", String::new()),
    };
    let console = s.consoles.get(&bk).map(|(kind, sess)| json!({ "id": bk, "kind": kind, "live": sess.is_live() }));
    json!({
        "key": i.key, "kind": if i.nx { "nx" } else { "lv" }, "name": i.name, "running": i.running, "paused": i.paused, "state": i.state,
        "pid": i.pid, "busy": busy, "done": done, "backend": backend, "detail": detail, "rates": rates, "console": console,
        "def": i.def.as_ref().map(|d| d.to_json()),
        "dom": i.dom.as_ref().map(|d| json!({ "uuid": d.uuid, "vcpus": d.vcpus, "memoryMib": d.memory_mib, "autostart": d.autostart, "persistent": d.persistent, "os": d.os })),
    })
}

async fn list(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let host_id = q.get("host").cloned().unwrap_or_default();
    let sel = q.get("sel").cloned().unwrap_or_default();
    let hid = host_id.clone();
    let name = if host_id == LOCAL {
        "This machine".to_string()
    } else {
        on_ui(move || servers_now().into_iter().find(|s| s.id == hid).map(|s| s.name)).await?.ok_or_else(|| ApiError::not_found("No such server."))?
    };
    let defs = defs_of(&host_id).await?;
    if let Some(h) = host_of(&host_id) {
        let caps = caps_of(&host_id, &h).await;
        poll(&host_id, &h, &caps, &defs).await;
    }
    let list = items(&host_id, &defs);
    // the last lines of the QEMU log of a stopped VM of this machine (why it stopped)
    let log = list.iter().find(|i| i.key == sel && !i.running).and_then(|i| i.def.as_ref()).filter(|d| d.host == LOCAL).and_then(|d| {
        let t = crate::os::fs::read_to_string(Paths::of(&Host::Local, &d.id).log()).ok()?;
        let tail: Vec<&str> = t.lines().rev().filter(|l| !l.trim().is_empty()).take(4).collect();
        (!tail.is_empty()).then(|| tail.into_iter().rev().collect::<Vec<_>>().join("\n"))
    });
    let out = st(|s| {
        let vms: Vec<Value> = list.iter().map(|i| item_json(&host_id, i, s)).collect();
        let hist = s.stats.get(&host_id).and_then(|x| x.hist.get(&sel)).map(|h| {
            json!({ "cpu": h.series("cpu"), "mem": h.series("mem"), "diskRd": h.series("disk_rd"), "diskWr": h.series("disk_wr"), "netRx": h.series("net_rx"), "netTx": h.series("net_tx") })
        });
        let jobs: Vec<Value> = s
            .jobs
            .iter()
            .filter(|(_, j)| j.lock().host == host_id)
            .map(|(id, j)| {
                let g = j.lock();
                json!({ "id": id, "title": g.title, "text": g.text, "frac": g.frac, "done": g.done, "error": g.error, "key": g.key })
            })
            .collect();
        json!({ "vms": vms, "hist": hist, "jobs": jobs, "log": log })
    });
    let mut out = out;
    out["host"] = host_json(&host_id, &name);
    Ok(Json(out))
}

// ---------- operations ----------

/// What a piece of work did: the message for the page, a definition to save, a VM to forget.
#[derive(Default)]
struct Outcome {
    message: String,
    save: Option<VmDef>,
    delete: Option<(String, bool)>,
}

impl Outcome {
    fn msg(m: impl Into<String>) -> Outcome {
        Outcome { message: m.into(), ..Default::default() }
    }
}

/// Runs blocking work for a VM in the background, the VM marked busy meanwhile (the list shows it); its end is in
/// the list's `done` of the VM. Answers at once.
fn busy(host_id: &str, key: &str, label: &str, work: impl FnOnce() -> Result<Outcome, String> + Send + 'static) -> ApiResult<Json<Value>> {
    let bk = bkey(host_id, key);
    if st(|s| s.busy.contains_key(&bk)) {
        return Err(conflict("Already busy with this VM."));
    }
    st(|s| s.busy.insert(bk.clone(), label.to_string()));
    let host_id = host_id.to_string();
    tokio::spawn(async move {
        let r = tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| Err("The work stopped with an error.".into()));
        let (ok, message) = match r {
            Ok(o) => {
                if let Some(d) = o.save {
                    let _ = save_def(d).await;
                }
                if let Some((id, keep)) = o.delete {
                    let id2 = id.clone();
                    let _ = on_ui(move || app::with(|a| a.store.delete(COLLECTION, &id2))).await;
                    // (the folder holds the disk images of a local VM: it stays when they are kept)
                    if !keep {
                        let _ = crate::os::fs::remove_dir_all(Paths::of(&Host::Local, &id).dir);
                    }
                }
                (true, o.message)
            }
            Err(e) => (false, e),
        };
        st(|s| {
            s.busy.remove(&bk);
            s.done.insert(bk, Done { ok, message, at: now_ms() });
            if let Some(p) = s.polled.get_mut(&host_id) {
                p.at = None;
            }
        });
    });
    Ok(Json(json!({ "ok": true, "busy": label })))
}

fn quick(message: &str) -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "ok": true, "message": message })))
}

fn need_nx(i: &Item) -> ApiResult<VmDef> {
    i.def.clone().ok_or_else(|| ApiError::bad("This is a libvirt VM: change its hardware with virt-manager or virsh."))
}

fn num<T: std::str::FromStr>(v: &Value, k: &str) -> Option<T> {
    match v.get(k) {
        Some(Value::Number(n)) => n.to_string().parse().ok(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

fn gib_bytes(v: &Value, k: &str) -> ApiResult<u64> {
    let g: f64 = num(v, k).ok_or_else(|| ApiError::bad("A size in GiB, e.g. 40"))?;
    if !(g > 0.0 && g < 1_000_000.0) {
        return Err(ApiError::bad("A size in GiB, e.g. 40"));
    }
    Ok((g * 1073741824.0) as u64)
}

/// Every change of a VM: `{host, key, op, ...}` (the page asks for confirmation and values first).
async fn op(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let host_id = str_of(&b, "host").to_string();
    let key = str_of(&b, "key").to_string();
    let op = str_of(&b, "op").to_string();
    let (h, caps, i) = item_of(&host_id, &key).await?;
    let hk = host_id.clone();
    if i.nx {
        nx_op(&op, &b, &hk, h, caps, i).await
    } else {
        lv_op(&op, &b, &hk, h, i)
    }
}

fn lv_op(op: &str, b: &Value, host_id: &str, h: Host, i: Item) -> ApiResult<Json<Value>> {
    let name = i.name.clone();
    let act = match op {
        "start" | "shutdown" | "reboot" | "autostart-on" | "autostart-off" | "reset" => op.to_string(),
        "pause" => "suspend".into(),
        "resume" => "resume".into(),
        "force" => "destroy".into(),
        "delete" => {
            if i.running {
                return Err(ApiError::bad("Stop the VM first."));
            }
            let keep = b.get("keep").and_then(Value::as_bool).unwrap_or(false);
            return busy(host_id, &i.key, "deleting…", move || libvirt::action(&h, &name, if keep { "undefine" } else { "undefine-storage" }).map(|_| Outcome::msg("Undefined")));
        }
        "snapshot" => return snapshot_op(b, host_id, h, Caps::default(), i),
        _ => return Err(ApiError::bad(format!("Unknown action {op} for a libvirt VM."))),
    };
    let label = format!("{act}…");
    busy(host_id, &i.key, &label, move || libvirt::action(&h, &name, &act).map(|_| Outcome::default()))
}

async fn nx_op(op: &str, b: &Value, host_id: &str, h: Host, caps: Caps, i: Item) -> ApiResult<Json<Value>> {
    let def = need_nx(&i)?;
    let id = def.id.clone();
    let key = i.key.clone();
    match op {
        "start" | "startpaused" => {
            let paused = op == "startpaused";
            let name = def.name.clone();
            busy(host_id, &key, "starting…", move || match qemu::start_opts(&h, &def, &caps, None, paused) {
                Ok(notes) => Ok(Outcome::msg(notes.join(" "))),
                Err(e) => Err(format!("{name} did not start: {e}")),
            })
        }
        "shutdown" => busy(host_id, &key, "shutting down…", move || qemu::powerdown(&h, &id).map(|_| Outcome::msg("Asked the guest to shut down (ACPI). If it does not, use Force stop."))),
        "pause" => busy(host_id, &key, "pausing…", move || qemu::simple(&h, &id, "stop").map(|_| Outcome::default())),
        "resume" => busy(host_id, &key, "resuming…", move || qemu::simple(&h, &id, "cont").map(|_| Outcome::default())),
        "reset" => busy(host_id, &key, "resetting…", move || qemu::simple(&h, &id, "system_reset").map(|_| Outcome::default())),
        "force" => busy(host_id, &key, "stopping…", move || qemu::force_stop(&h, &id).map(|_| Outcome::default())),
        "rename" => {
            let n = str_of(b, "name").trim().to_string();
            if n.is_empty() {
                return Err(ApiError::bad("Give the VM a name."));
            }
            let mut d = def;
            d.name = n;
            save_def(d).await?;
            quick("Renamed")
        }
        "clone" => clone_vm(b, host_id, h, def).await,
        "delete" => {
            if i.running {
                return Err(ApiError::bad("Stop the VM first."));
            }
            let keep = b.get("keep").and_then(Value::as_bool).unwrap_or(false);
            close_console(&bkey(host_id, &key));
            busy(host_id, &key, "deleting…", move || {
                let p = Paths::of(&h, &def.id);
                if keep {
                    for f in [p.vars(), p.vars_raw(), p.log(), p.serial_log(), p.seed(), format!("{}/swtpm.log", p.dir), format!("{}/known_hosts", p.dir)] {
                        h.remove(&f);
                    }
                    let _ = h.remove_all(&p.tpm_state());
                    let _ = h.remove_all(&format!("{}/seed", p.dir));
                } else {
                    for disk in &def.disks {
                        h.remove(&disk.path);
                    }
                    h.remove_all(&p.dir)?;
                }
                let _ = h.remove_all(&p.run);
                Ok(Outcome { message: if keep { "Deleted; the disk images are kept".into() } else { "Deleted".into() }, delete: Some((def.id.clone(), keep)), save: None })
            })
        }
        "settings" => save_settings(b, &caps, def).await,
        "disk-new" => {
            if i.running {
                return Err(ApiError::bad("Stop the VM to add a disk."));
            }
            let size = gib_bytes(b, "sizeGib")?;
            busy(host_id, &key, "making a disk…", move || {
                let p = Paths::of(&h, &def.id);
                h.mkdir(&p.dir)?;
                let mut n = def.disks.len();
                while def.disks.iter().any(|x| x.path == p.disk(n, "qcow2")) || h.exists(&p.disk(n, "qcow2")) {
                    n += 1;
                }
                let path = p.disk(n, "qcow2");
                img::create(&h, &caps, &path, "qcow2", size)?;
                let mut d = def;
                d.disks.push(Disk { path, format: "qcow2".into(), bus: "virtio".into() });
                Ok(Outcome { message: "Disk added".into(), save: Some(d), delete: None })
            })
        }
        "disk-attach" => {
            if i.running {
                return Err(ApiError::bad("Stop the VM to attach a disk."));
            }
            let path = str_of(b, "path").trim().to_string();
            if path.is_empty() {
                return Err(ApiError::bad("Give the path of a disk image."));
            }
            if [".vmdk", ".vdi", ".vhdx", ".vhd"].iter().any(|x| path.to_lowercase().ends_with(x)) {
                return Err(ApiError::bad("Convert VMDK / VDI / VHDX images to qcow2 first (qemu-img convert -O qcow2 in.vmdk out.qcow2)."));
            }
            let format = if path.ends_with(".qcow2") { "qcow2" } else { "raw" };
            let mut d = def;
            d.disks.push(Disk { path, format: format.into(), bus: "virtio".into() });
            save_def(d).await?;
            quick("Disk attached")
        }
        "disk-resize" | "disk-convert" | "disk-detach" => {
            let n: usize = num(b, "index").ok_or_else(|| ApiError::bad("Which disk?"))?;
            let disk = def.disks.get(n).cloned().ok_or_else(|| ApiError::bad("No such disk."))?;
            match op {
                "disk-resize" => {
                    let size = gib_bytes(b, "sizeGib")?;
                    let running = i.running;
                    busy(host_id, &key, "resizing…", move || {
                        let cur = img::info(&h, &caps, &disk.path).map(|x| x.virtual_size).unwrap_or(0);
                        if cur > 0 && size <= cur {
                            return Err("Disks can only grow here.".into());
                        }
                        if running {
                            qemu::block_resize(&h, &id, n, size)?;
                        } else {
                            img::resize(&h, &caps, &disk.path, size)?;
                        }
                        Ok(Outcome::msg(format!("disk{n}: {}", vc::bytes(size as f64))))
                    })
                }
                "disk-convert" => {
                    if i.running {
                        return Err(ApiError::bad("Stop the VM to convert a disk."));
                    }
                    let to = if disk.format == "qcow2" { "raw" } else { "qcow2" };
                    let base = disk.path.rsplit_once('.').map(|(b, _)| b.to_string()).unwrap_or(disk.path.clone());
                    let dst = format!("{base}.{}", if to == "raw" { "img" } else { "qcow2" });
                    let mut d = def;
                    busy(host_id, &key, "converting…", move || {
                        if h.exists(&dst) {
                            return Err(format!("{dst} exists already."));
                        }
                        img::convert(&h, &caps, &disk.path, &dst, to)?;
                        d.disks[n] = Disk { path: dst, format: to.into(), ..disk };
                        Ok(Outcome { message: "Converted; the old file is kept".into(), save: Some(d), delete: None })
                    })
                }
                _ => {
                    if i.running {
                        return Err(ApiError::bad("Stop the VM to detach a disk."));
                    }
                    let mut d = def;
                    d.disks.remove(n);
                    save_def(d).await?;
                    quick("Disk detached (the file stays)")
                }
            }
        }
        "iso" => {
            let iso = str_of(b, "path").trim().to_string();
            let mut d = def;
            d.cdrom = iso.clone();
            save_def(d).await?;
            if i.running {
                busy(host_id, &key, "changing the CD…", move || qemu::change_cdrom(&h, &id, &iso).map(|_| Outcome::msg(if iso.is_empty() { "Ejected" } else { "ISO inserted" })))
            } else {
                quick(if iso.is_empty() { "Ejected" } else { "ISO inserted" })
            }
        }
        "snapshot" => snapshot_op(b, host_id, h, caps, i),
        "usb" => {
            let attach = str_of(b, "action") == "attach";
            let dev_id = str_of(b, "dev").to_string();
            busy(host_id, &key, if attach { "attaching USB…" } else { "detaching USB…" }, move || {
                let dev = usb::list(&h).into_iter().find(|x| x.id() == dev_id).ok_or("The device is gone.")?;
                if attach {
                    if !usb::accessible(&h, &dev) {
                        return Err(format!("QEMU cannot open {} ({}). {}", dev.node(), dev.name, usb::access_hint(&dev)));
                    }
                    qemu::usb_attach(&h, &id, dev.vendor, dev.product).map(|_| Outcome::msg(format!("{} given to the VM", dev.name)))
                } else {
                    qemu::usb_detach(&h, &id, dev.vendor, dev.product).map(|_| Outcome::msg(format!("{} is back on the host", dev.name)))
                }
            })
        }
        "fwd-add" => {
            let mut d = def;
            if d.network != "nat" && !d.network.is_empty() {
                return Err(ApiError::bad("Port forwards are for NAT (user-mode) networking."));
            }
            let f = view::parse_forward(str_of(b, "text")).ok_or_else(|| ApiError::bad("Write it as host:guest, e.g. 8080:80"))?;
            d.port_forwards.push(f.clone());
            d.validate()?;
            save_def(d).await?;
            if i.running {
                busy(host_id, &key, "adding the forward…", move || qemu::hostfwd_add(&h, &id, &f).map(|_| Outcome::msg("Forward added (live)")))
            } else {
                quick("Forward added")
            }
        }
        "fwd-remove" => {
            let n: usize = num(b, "index").ok_or_else(|| ApiError::bad("Which forward?"))?;
            let mut d = def;
            if n >= d.port_forwards.len() {
                return Err(ApiError::bad("No such forward."));
            }
            let f = d.port_forwards.remove(n);
            save_def(d).await?;
            if i.running {
                busy(host_id, &key, "removing the forward…", move || qemu::hostfwd_remove(&h, &id, &f).map(|_| Outcome::default()))
            } else {
                Ok(Json(json!({ "ok": true, "message": "Port forward removed", "removed": f })))
            }
        }
        "fwd-restore" => {
            // Undo of a removed forward of a stopped VM
            let f: Forward = serde_json::from_value(b["forward"].clone()).map_err(|_| ApiError::bad("No forward to restore."))?;
            let mut d = def;
            d.port_forwards.push(f);
            d.validate()?;
            save_def(d).await?;
            quick("Port forward restored")
        }
        "share-add" | "agent-share" => {
            let path = if op == "agent-share" {
                let aid = str_of(b, "agentId").to_string();
                on_ui(move || app::with(|a| a.agent(&aid)).map(|a| a.folder())).await?.ok_or_else(|| ApiError::not_found("No such agent."))?
            } else {
                str_of(b, "path").trim().to_string()
            };
            if path.is_empty() {
                return Err(ApiError::bad("Give a folder of the host."));
            }
            let mut d = def;
            let taken: Vec<String> = d.shared_folders.iter().map(|s| s.tag.clone()).collect();
            let tag = vc::def::tag_for(&path, &taken);
            let mount = format!("/mnt/{tag}");
            d.shared_folders.push(Share { path, tag, mount, readonly: false });
            d.validate()?;
            save_def(d).await?;
            quick("Shared: the guest sees it after the next start of the VM")
        }
        "share-ro" | "share-remove" | "share-restore" => {
            let mut d = def;
            if op == "share-restore" {
                let s: Share = serde_json::from_value(b["share"].clone()).map_err(|_| ApiError::bad("No folder to restore."))?;
                d.shared_folders.push(s);
                d.validate()?;
                save_def(d).await?;
                return quick("Shared folder restored");
            }
            let n: usize = num(b, "index").ok_or_else(|| ApiError::bad("Which folder?"))?;
            if n >= d.shared_folders.len() {
                return Err(ApiError::bad("No such shared folder."));
            }
            if op == "share-ro" {
                d.shared_folders[n].readonly = !d.shared_folders[n].readonly;
                save_def(d).await?;
                quick("Saved")
            } else {
                let s = d.shared_folders.remove(n);
                save_def(d).await?;
                Ok(Json(json!({ "ok": true, "message": "Shared folder removed", "removed": s })))
            }
        }
        _ => Err(ApiError::bad(format!("Unknown action {op}."))),
    }
}

fn snapshot_op(b: &Value, host_id: &str, h: Host, caps: Caps, i: Item) -> ApiResult<Json<Value>> {
    let action = str_of(b, "action").to_string();
    let name = str_of(b, "name").trim().replace(' ', "-");
    if name.is_empty() {
        return Err(ApiError::bad("Give the snapshot a name."));
    }
    let key = i.key.clone();
    if action == "startfrom" {
        let d = need_nx(&i)?;
        return busy(host_id, &key, "starting…", move || qemu::start_opts(&h, &d, &caps, Some(&name), false).map(|_| Outcome::msg(format!("Started from {name}"))));
    }
    let label = match action.as_str() {
        "create" => "saving a snapshot…",
        "revert" => "reverting…",
        "delete" => "deleting a snapshot…",
        _ => return Err(ApiError::bad("Unknown snapshot action.")),
    };
    let running = i.running;
    busy(host_id, &key, label, move || {
        match (&i.def, &i.dom) {
            (Some(d), _) if running => {
                let cmd = match action.as_str() {
                    "create" => "savevm",
                    "revert" => "loadvm",
                    _ => "delvm",
                };
                qemu::snapshot_live(&h, &d.id, cmd, &name)?;
            }
            (Some(d), _) => {
                let qop = match action.as_str() {
                    "create" => "create",
                    "revert" => "apply",
                    _ => "delete",
                };
                for disk in d.disks.iter().filter(|x| x.format == "qcow2") {
                    img::snapshot(&h, &caps, &disk.path, qop, &name)?;
                }
            }
            (_, Some(d)) => libvirt::snapshot(&h, &d.name, &action, &name)?,
            _ => {}
        }
        Ok(Outcome::msg(match action.as_str() {
            "create" => format!("Snapshot {name} saved"),
            "revert" => format!("Back at {name}"),
            _ => format!("Snapshot {name} deleted"),
        }))
    })
}

async fn clone_vm(b: &Value, host_id: &str, h: Host, def: VmDef) -> ApiResult<Json<Value>> {
    let all = all_defs().await?;
    let taken: Vec<String> = all.iter().filter(|d| d.host == def.host).map(|d| d.name.clone()).collect();
    let name = str_of(b, "name").trim().to_string();
    let mut new = def.clone();
    new.id = crate::agents::uuid();
    new.name = if name.is_empty() { qemu::copy_name(&def.name, &taken) } else { name };
    new.mac = String::new();
    new.seed = String::new();
    new.autostart = false;
    new.created_at = crate::agents::chrono_now();
    let mut extra = Vec::new();
    for f in new.port_forwards.iter_mut() {
        f.host_port = free_port(&all, f.host_port, h.is_local(), &extra);
        extra.push(f.host_port);
    }
    let src = def.clone();
    busy(host_id, &format!("nx:{}", def.id), "cloning…", move || {
        let p_new = Paths::of(&h, &new.id);
        let p_old = Paths::of(&h, &src.id);
        h.mkdir(&p_new.dir)?;
        let mut disks = Vec::new();
        for d in &src.disks {
            let file = d.path.rsplit('/').next().unwrap_or("disk.qcow2");
            let dst = format!("{}/{file}", p_new.dir);
            let o = h.run(&["cp".into(), "--reflink=auto".into(), "--sparse=always".into(), d.path.clone(), dst.clone()])?;
            if !o.ok() {
                return Err(format!("Could not copy {}: {}", d.path, o.error()));
            }
            disks.push(Disk { path: dst, ..d.clone() });
        }
        for (a, b) in [(p_old.vars(), p_new.vars()), (p_old.vars_raw(), p_new.vars_raw())] {
            if h.exists(&a) {
                let _ = h.run(&["cp".into(), a, b]);
            }
        }
        new.disks = disks;
        Ok(Outcome { message: format!("{} is ready", new.name), save: Some(new), delete: None })
    })
}

const OSES: [&str; 3] = ["linux", "windows", "other"];
const FIRMWARES: [&str; 2] = ["bios", "uefi"];
const MACHINES: [&str; 2] = ["q35", "pc"];
const NETS: [&str; 3] = ["nat", "bridge", "none"];
const NICS: [&str; 3] = ["", "virtio", "e1000e"];
const DISPLAYS: [&str; 4] = ["std", "virtio", "qxl", "none"];

fn pick(v: &Value, k: &str, list: &[&str], cur: &str) -> String {
    let x = str_of(v, k);
    if list.contains(&x) {
        x.to_string()
    } else {
        cur.to_string()
    }
}

/// The Settings tab: the fields of the desktop menu's form (they apply at the next start).
async fn save_settings(b: &Value, caps: &Caps, mut d: VmDef) -> ApiResult<Json<Value>> {
    let s = &b["settings"];
    let txt = |k: &str, cur: &str| s.get(k).and_then(Value::as_str).map(|x| x.trim().to_string()).unwrap_or_else(|| cur.to_string());
    let flag = |k: &str, cur: bool| s.get(k).and_then(Value::as_bool).unwrap_or(cur);
    d.name = txt("name", &d.name);
    d.cpus = num(s, "cpus").unwrap_or(0);
    d.memory = num(s, "memory").unwrap_or(0);
    d.os = pick(s, "os", &OSES, &d.os);
    d.firmware = pick(s, "firmware", &FIRMWARES, &d.firmware);
    d.secure_boot = flag("secureBoot", d.secure_boot);
    d.tpm = flag("tpm", d.tpm);
    d.machine = pick(s, "machine", &MACHINES, &d.machine);
    d.network = pick(s, "network", &NETS, &d.network);
    d.bridge = txt("bridge", &d.bridge);
    d.nic = pick(s, "nic", &NICS, &d.nic);
    d.display = pick(s, "display", &DISPLAYS, &d.display);
    d.ssh_user = txt("sshUser", &d.ssh_user);
    d.autostart = flag("autostart", d.autostart);
    d.extra_args = txt("extraArgs", &d.extra_args);
    d.notes = txt("notes", &d.notes);
    d.validate()?;
    if d.firmware == "uefi" && caps.firmware(d.secure_boot).is_none() {
        return Err(ApiError::bad(format!("{} on this host ({}).", if d.secure_boot { "No Secure Boot UEFI firmware" } else { "No UEFI firmware" }, crate::views::help::install_hint("ovmf"))));
    }
    if d.tpm && !caps.has("swtpm") {
        return Err(ApiError::bad(format!("TPM needs swtpm on this host ({}).", crate::views::help::install_hint("swtpm"))));
    }
    save_def(d).await?;
    quick("Saved")
}

// ---------- the tabs' lists ----------

#[derive(serde::Deserialize)]
struct Sel {
    #[serde(default)]
    host: String,
    #[serde(default)]
    key: String,
}

async fn storage(Query(q): Query<Sel>) -> ApiResult<Json<Value>> {
    let (h, caps, i) = item_of(&q.host, &q.key).await?;
    let Some(d) = i.def.clone() else {
        return Ok(Json(json!({ "disks": [], "libvirt": true })));
    };
    let infos = blocking(move || d.disks.iter().map(|x| img::info(&h, &caps, &x.path).ok()).collect::<Vec<_>>()).await?;
    let d = i.def.unwrap();
    let disks: Vec<Value> = d
        .disks
        .iter()
        .zip(infos)
        .map(|(x, inf)| {
            json!({
                "path": x.path, "short": short_path(&x.path), "format": x.format, "bus": x.bus,
                "size": inf.as_ref().map(|x| format!("{} virtual · {} used{}", vc::bytes(x.virtual_size as f64), vc::bytes(x.actual_size as f64), if x.backing.is_empty() { String::new() } else { format!(" · on {}", x.backing.rsplit('/').next().unwrap_or("")) })),
                "virtualGib": inf.as_ref().map(|x| x.virtual_size as f64 / 1073741824.0),
            })
        })
        .collect();
    Ok(Json(json!({ "disks": disks, "iso": d.cdrom, "libvirt": false })))
}

async fn snapshots(Query(q): Query<Sel>) -> ApiResult<Json<Value>> {
    let (h, caps, i) = item_of(&q.host, &q.key).await?;
    let r = blocking(move || -> Result<(Vec<Value>, String), String> {
        let row = |name: String, size: String, date: String, full: bool, current: bool| json!({ "name": name, "size": size, "date": date, "full": full, "current": current });
        match (&i.def, &i.dom) {
            (Some(d), _) if i.running => qemu::snapshots_live(&h, &d.id).map(|v| (v.into_iter().map(|(name, size, date, _)| row(name, size.clone(), date, size != "0 B", false)).collect(), String::new())),
            (Some(d), _) => match d.disks.iter().find(|x| x.format == "qcow2") {
                Some(disk) => img::info(&h, &caps, &disk.path).map(|inf| {
                    (
                        inf.snapshots
                            .into_iter()
                            .map(|s| row(s.name, if s.vm_state_size > 0 { vc::bytes(s.vm_state_size as f64) } else { String::new() }, view::date_text(s.date), s.vm_state_size > 0, false))
                            .collect(),
                        String::new(),
                    )
                }),
                None => Ok((Vec::new(), "Snapshots need a qcow2 disk.".into())),
            },
            (_, Some(d)) => libvirt::snapshots(&h, &d.name).map(|v| (v.into_iter().map(|s| row(s.name, String::new(), s.created, s.state != "disk-snapshot" && s.state != "shutoff", s.current)).collect(), String::new())),
            _ => Ok((Vec::new(), String::new())),
        }
    })
    .await?;
    let default = format!("snap-{}", view::date_text(stats::now() as i64).replace([' ', ':'], "-"));
    Ok(Json(match r {
        Ok((rows, note)) => json!({ "rows": rows, "note": if rows.is_empty() && note.is_empty() { "No snapshot yet.".to_string() } else { note }, "default": default }),
        Err(e) => json!({ "rows": [], "note": e, "default": default }),
    }))
}

async fn usb_list(Query(q): Query<Sel>) -> ApiResult<Json<Value>> {
    let (h, _, i) = item_of(&q.host, &q.key).await?;
    if !i.nx {
        return Ok(Json(json!({ "devices": [], "note": "USB passthrough of libvirt VMs: virt-manager › Add Hardware › USB Host Device." })));
    }
    if !i.running {
        return Ok(Json(json!({ "devices": [], "note": "Start the VM to give it a USB device of the host." })));
    }
    let id = i.def.as_ref().map(|d| d.id.clone()).unwrap_or_default();
    let (devs, attached) = blocking(move || (usb::list(&h), qemu::usb_attached(&h, &id))).await?;
    let list: Vec<Value> = devs.iter().map(|d| json!({ "id": d.id(), "name": d.name, "bus": d.bus, "dev": d.dev, "attached": attached.contains(&qemu::usb_dev_id(d.vendor, d.product)) })).collect();
    let note = if devs.is_empty() { "No USB device found (hubs are not listed)." } else { "A device given to the VM leaves the host until it is detached or the VM stops. QEMU needs read and write access to it." };
    Ok(Json(json!({ "devices": list, "note": note })))
}

async fn network(Query(q): Query<Sel>) -> ApiResult<Json<Value>> {
    let (_, caps, i) = item_of(&q.host, &q.key).await?;
    let Some(d) = i.def.clone() else {
        return Ok(Json(json!({ "libvirt": true, "mode": "The network of a libvirt VM is set in libvirt (virt-manager, virsh net-*)." })));
    };
    let kind = qemu::share_kind(&caps);
    let mode = match d.network.as_str() {
        "bridge" => format!("Bridged to {} of the host: the guest gets an address of your network (QEMU's bridge helper must allow it: allow {} in /etc/qemu/bridge.conf).", d.bridge, d.bridge),
        "none" => "No network.".into(),
        _ => "NAT (user mode): the guest reaches the network through QEMU; the host reaches the guest through the port forwards below (on 127.0.0.1 of the host).".into(),
    };
    let shares: Vec<Value> = d
        .shared_folders
        .iter()
        .map(|s| json!({ "path": s.path, "short": short_path(&s.path), "tag": s.tag, "mount": s.mount, "readonly": s.readonly, "command": qemu::mount_command(kind, &s.tag, &s.mount) }))
        .collect();
    let folders = d.shared_folders.clone();
    let agents = on_ui(move || {
        app::with(|a| a.agents.clone())
            .iter()
            .map(|a| {
                let folder = a.folder();
                let shared = folders.iter().find(|s| folder == s.path || folder.starts_with(&format!("{}/", s.path.trim_end_matches('/'))));
                json!({ "id": a.id(), "name": a.name(), "folder": short_path(&folder), "shared": shared.map(|s| s.mount.clone()) })
            })
            .collect::<Vec<_>>()
    })
    .await?;
    Ok(Json(json!({
        "libvirt": false, "mode": mode, "forwards": d.port_forwards, "shares": shares, "agents": agents, "sshPort": d.ssh_port(), "running": i.running,
        "shareNote": format!("Shared over {kind}{}. Changes apply at the next start of the VM. In the guest, run the mount command of the folder (an agent run in the VM mounts it by itself).", if kind == "9p" { " (virtiofsd is not installed)" } else { "" }),
    })))
}

// ---------- console (serial, SSH, an agent run in the VM) ----------

fn close_console(bk: &str) {
    if let Some((_, s)) = st(|x| x.consoles.remove(bk)) {
        s.stop();
    }
}

async fn console_open(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let host_id = str_of(&b, "host").to_string();
    let key = str_of(&b, "key").to_string();
    let kind = str_of(&b, "kind").to_string();
    let (h, caps, i) = item_of(&host_id, &key).await?;
    let Some(mut d) = i.def.clone() else {
        return Err(ApiError::bad(if kind == "serial" { "libvirt VMs: use virsh console NAME in a terminal." } else { "SSH works with the VMs run by Neximus (a port forward to the guest's port 22)." }));
    };
    if !i.running {
        return Err(ApiError::bad("Start the VM first."));
    }
    let (label, launch): (String, Launch) = match kind.as_str() {
        "serial" => {
            let p = Paths::of(&h, &d.id);
            ("serial console".into(), serial::console_launch(&h, &d.id, &d.name, &p.serial(), &p.serial_log())?)
        }
        "ssh" => {
            let port = d.ssh_port().ok_or_else(|| ApiError::bad("Add a port forward to the guest's port 22 first (Network tab)."))?;
            if d.ssh_user.is_empty() {
                let u = str_of(&b, "user").trim().to_string();
                if u.is_empty() {
                    return Ok(Json(json!({ "needsUser": true, "user": crate::sudo::user() })));
                }
                d.ssh_user = u;
                save_def(d.clone()).await?;
            }
            let local_dir = Paths::of(&Host::Local, &d.id).dir;
            let _ = crate::os::fs::create_dir_all(&local_dir);
            let banner = format!("ssh -p {port} {}@127.0.0.1 ({})\r\n", d.ssh_user, d.name);
            ("SSH".into(), serial::ssh_launch(&h, port, &d.ssh_user, &format!("{local_dir}/known_hosts"), None, &banner)?)
        }
        "agent" => {
            let aid = str_of(&b, "agentId").to_string();
            let agent = on_ui(move || app::with(|a| a.agent(&aid))).await?.ok_or_else(|| ApiError::not_found("No such agent."))?;
            let command = crate::agents::build_command(&agent, &agent.kind(), false);
            ("agent over SSH".into(), view::sandbox_launch_on(&h, &caps, &d, &agent.folder(), &command)?)
        }
        _ => return Err(ApiError::bad("serial, ssh or agent")),
    };
    let s = blocking(move || Session::spawn(launch, 120, 32)).await??;
    let bk = bkey(&host_id, &key);
    if let Some((_, old)) = st(|x| x.consoles.insert(bk.clone(), (label.clone(), s))) {
        old.stop();
    }
    Ok(Json(json!({ "ok": true, "id": bk, "kind": label })))
}

async fn console_close(Query(q): Query<Sel>) -> ApiResult<Json<Value>> {
    close_console(&bkey(&q.host, &q.key));
    Ok(Json(json!({ "ok": true })))
}

async fn console_ws(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    let session = st(|s| s.consoles.get(&id).map(|x| x.1.clone()));
    ws.on_upgrade(move |socket| crate::server::ws::terminal(socket, session))
}

// ---------- the screen: the VM's VNC over a WebSocket, for noVNC ----------

async fn screen_ws(ws: WebSocketUpgrade, Query(q): Query<Sel>) -> Response {
    // the stream first: a VM that is not there or has no screen is an error answer, not a socket that closes
    let r: ApiResult<Stream> = async {
        let (h, _, i) = item_of(&q.host, &q.key).await?;
        if !i.running {
            return Err(ApiError::bad("Start the VM first."));
        }
        if i.def.as_ref().is_some_and(|d| d.display == "none") {
            return Err(ApiError::bad("This VM has no display (Settings › Display): use its serial console."));
        }
        let (def, dom) = (i.def.clone(), i.dom.clone());
        blocking(move || match (&def, &dom) {
            (Some(d), _) => h.connect_unix(&Paths::of(&h, &d.id).vnc()),
            (_, Some(d)) => libvirt::display(&h, &d.name).and_then(|(addr, port)| h.connect_tcp(&addr, port)),
            _ => Err("no VM".into()),
        })
        .await?
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("The screen is not reachable: {e}")))
    }
    .await;
    let stream = match r {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let counter = st(|s| s.screen_bytes.entry(bkey(&q.host, &q.key)).or_insert_with(|| Arc::new(AtomicU64::new(0))).clone());
    // noVNC may ask for the "binary" subprotocol
    ws.protocols(["binary"]).on_upgrade(move |socket| proxy_screen(socket, stream, counter))
}

/// Copies the RFB bytes both ways until either side closes (the stream is blocking: a thread reads it, another
/// writes what the browser sends).
async fn proxy_screen(mut socket: WebSocket, stream: Stream, counter: Arc<AtomicU64>) {
    let (Ok(mut reader), Ok(mut writer)) = (stream.try_clone(), stream.try_clone()) else { return };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    std::thread::Builder::new()
        .name("vnc-web-in".into())
        .spawn(move || {
            let mut buf = vec![0u8; 65536];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        counter.fetch_add(n as u64, Ordering::Relaxed);
                        if tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .ok();
    let (wtx, wrx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new()
        .name("vnc-web-out".into())
        .spawn(move || {
            for data in wrx {
                if writer.write_all(&data).is_err() || writer.flush().is_err() {
                    break;
                }
            }
        })
        .ok();
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(bytes) => {
                    if socket.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    if wtx.send(b.to_vec()).is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    drop(wtx);
    stream.shutdown();
}

// ---------- new VM ----------

async fn wizard_info(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let host_id = q.get("host").cloned().unwrap_or_default();
    let h = need_host(&host_id)?;
    let caps = caps_of(&host_id, &h).await;
    if caps.detected && !caps.has("qemu-system-x86_64") {
        return Err(ApiError::bad(format!("Neximus runs VMs with QEMU. Install it ({}), then press Refresh.", crate::views::help::install_hint("qemu"))));
    }
    let all = all_defs().await?;
    let n = all.iter().filter(|d| d.host == host_id).count() + 1;
    let dir = h.vm_dir("ID");
    let fwinfo = match (caps.firmware(false), caps.firmware(true)) {
        (Some((c, _)), Some(_)) => format!("UEFI: {} (Secure Boot available).", short_path(&c)),
        (Some((c, _)), None) => format!("UEFI: {} (no Secure Boot build found).", short_path(&c)),
        _ => format!("No UEFI firmware found: BIOS only ({}).", crate::views::help::install_hint("ovmf")),
    };
    let tpm = if caps.has("swtpm") { "" } else { " No TPM emulator: sudo pacman -S swtpm." };
    Ok(Json(json!({
        "where": format!("Its files go to {}.", short_path(dir.trim_end_matches("/ID"))),
        "hostInfo": if caps.cpus > 0 { format!("This host: {} CPUs, {} of memory{}.", caps.cpus, gib(caps.mem_mib), if caps.kvm { ", KVM" } else { ", no KVM (slow)" }) } else { String::new() },
        "fwInfo": format!("{fwinfo}{tpm}"),
        "sshPort": free_port(&all, 2222, h.is_local(), &[]),
        "name": format!("vm{n}"),
        "home": if h.is_local() { crate::store::home().to_string_lossy().into_owned() } else { String::new() },
    })))
}

/// The wizard's form, checked as the desktop menu does; the disk is made and the VM started in the background.
async fn create(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let host_id = str_of(&b, "host").to_string();
    let h = need_host(&host_id)?;
    let caps = caps_of(&host_id, &h).await;
    let txt = |k: &str| str_of(&b, k).trim().to_string();
    let flag = |k: &str| b.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut d = VmDef { id: crate::agents::uuid(), host: host_id.clone(), created_at: crate::agents::chrono_now(), ..Default::default() };
    d.name = txt("name");
    d.cdrom = txt("iso");
    d.os = pick(&b, "os", &OSES, "linux");
    d.cpus = num(&b, "cpus").unwrap_or(0);
    d.memory = num(&b, "memory").unwrap_or(0);
    d.firmware = pick(&b, "firmware", &FIRMWARES, "bios");
    d.secure_boot = d.firmware == "uefi" && flag("secureBoot");
    d.tpm = flag("tpm");
    d.network = pick(&b, "network", &NETS, "nat");
    d.bridge = if txt("bridge").is_empty() { d.bridge.clone() } else { txt("bridge") };
    d.display = pick(&b, "display", &DISPLAYS, "std");
    d.autostart = flag("autostart");
    if d.os == "windows" {
        d.nic = "e1000e".into();
    }
    if flag("ssh") && d.network == "nat" {
        let port: u16 = num(&b, "sshPort").unwrap_or(0);
        if port == 0 {
            return Err(ApiError::bad("The SSH host port is a number, e.g. 2222."));
        }
        d.port_forwards.push(Forward { proto: "tcp".into(), host_port: port, guest_port: 22, host_addr: String::new() });
    }
    if caps.cpus > 0 && d.cpus > caps.cpus * 2 {
        return Err(ApiError::bad(format!("This host has {} CPUs.", caps.cpus)));
    }
    if caps.mem_mib > 0 && d.memory as u64 > caps.mem_mib {
        return Err(ApiError::bad(format!("This host has {} of memory.", gib(caps.mem_mib))));
    }
    if d.firmware == "uefi" && caps.firmware(d.secure_boot).is_none() {
        return Err(ApiError::bad(if d.secure_boot { "No Secure Boot UEFI firmware on this host: sudo pacman -S edk2-ovmf" } else { "No UEFI firmware on this host: sudo pacman -S edk2-ovmf" }));
    }
    if d.tpm && !caps.has("swtpm") {
        return Err(ApiError::bad("TPM needs swtpm: sudo pacman -S swtpm"));
    }
    let existing = txt("existing");
    let bus = pick(&b, "bus", &["virtio", "sata", "nvme"], "virtio");
    let mut size = 0u64;
    if !existing.is_empty() {
        let format = if existing.ends_with(".qcow2") { "qcow2" } else { "raw" };
        d.disks.push(Disk { path: existing, format: format.into(), bus });
    } else {
        let g: f64 = num(&b, "diskGib").unwrap_or(0.0);
        if g > 0.0 {
            let format = if str_of(&b, "format") == "raw" { "raw" } else { "qcow2" };
            size = (g * 1073741824.0) as u64;
            d.disks.push(Disk { path: String::new(), format: format.into(), bus });
        } else if d.cdrom.is_empty() {
            return Err(ApiError::bad("Give the VM a disk, an existing disk image or an ISO."));
        }
    }
    d.validate()?;
    let start = flag("start");
    let key = format!("nx:{}", d.id);
    save_def(d.clone()).await?;
    busy(&host_id, &key, "making the disk…", move || {
        let mut def = d;
        let p = Paths::of(&h, &def.id);
        h.mkdir(&p.dir)?;
        if let Some(disk) = def.disks.first_mut() {
            if disk.path.is_empty() {
                disk.path = p.disk(0, &disk.format);
                img::create(&h, &caps, &disk.path, &disk.format, size).map_err(|e| format!("The disk was not made: {e}"))?;
            }
        }
        let mut message = format!("{} is ready", def.name);
        if start {
            // (saved with its disk first: a start that fails leaves a VM that can be fixed)
            let saved = def.clone();
            crate::rt::post(move || app::with(|a| a.store.put(COLLECTION, &saved.id, &saved.to_json())));
            match qemu::start_opts(&h, &def, &caps, None, false) {
                Ok(notes) => message = if notes.is_empty() { format!("{} started", def.name) } else { notes.join(" ") },
                Err(e) => return Err(format!("{} did not start: {e}", def.name)),
            }
        }
        Ok(Outcome { message, save: Some(def), delete: None })
    })
    .map(|mut j| {
        j.0["key"] = json!(key);
        j
    })
}

// ---------- templates ----------

async fn templates_info(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let host_id = q.get("host").cloned().unwrap_or_default();
    let h = need_host(&host_id)?;
    let caps = caps_of(&host_id, &h).await;
    let all = all_defs().await?;
    let list = templates::all();
    let h2 = h.clone();
    let cached: Vec<bool> = if h.is_local() { blocking(move || templates::all().iter().map(|t| templates::cached(&h2, t).is_some()).collect()).await? } else { vec![false; list.len()] };
    let tpls: Vec<Value> = list
        .iter()
        .zip(&cached)
        .map(|(t, c)| {
            let n = all.iter().filter(|d| d.host == host_id && d.template == t.key).count() + 1;
            json!({ "key": t.key, "name": t.name, "user": t.user, "minDiskGib": t.min_disk_gib, "note": t.note, "cached": c, "defaultName": format!("{}-{n}", t.key), "osLabel": t.os_label })
        })
        .collect();
    let keys = cloudinit::local_ssh_keys();
    Ok(Json(json!({
        "templates": tpls,
        "where": format!("Images are downloaded once into {}.", short_path(&h.images_dir())),
        "keys": keys.len(),
        "keyInfo": if keys.is_empty() { "No SSH public key in ~/.ssh of the Neximus server: set a password, or make a key (ssh-keygen -t ed25519).".to_string() } else { format!("{} key(s) of ~/.ssh: {}", keys.len(), keys.iter().map(|k| k.split_whitespace().nth(2).unwrap_or("key").to_string()).collect::<Vec<_>>().join(", ")) },
        "seedInfo": match caps.iso_tool() {
            Some(t) => format!("The cloud-init seed is an ISO made with {t}."),
            None => "No ISO tool on this host: the cloud-init seed is given to the VM as a FAT drive labelled cidata.".into(),
        },
        "sshPort": free_port(&all, 2222, h.is_local(), &[]),
    })))
}

/// Starts making a VM from a cloud image: downloaded once, a qcow2 overlay on it, a cloud-init seed (a job the
/// list shows, as the desktop menu's job card).
async fn template_start(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let host_id = str_of(&b, "host").to_string();
    let h = need_host(&host_id)?;
    let caps = caps_of(&host_id, &h).await;
    let t = templates::find(str_of(&b, "template")).ok_or_else(|| ApiError::bad("Pick an image."))?;
    let txt = |k: &str| str_of(&b, k).trim().to_string();
    let name = txt("name");
    let hostname: String = txt("hostname").chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' }).collect();
    let user = txt("user");
    let password = str_of(&b, "password").to_string();
    let keys = if b.get("useKeys").and_then(Value::as_bool).unwrap_or(false) { cloudinit::local_ssh_keys() } else { Vec::new() };
    if name.is_empty() {
        return Err(ApiError::bad("Give the VM a name."));
    }
    if user.is_empty() || !user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(ApiError::bad("The user: letters, digits, _ or -."));
    }
    if password.is_empty() && keys.is_empty() {
        return Err(ApiError::bad("Set a password or log in with an SSH key: else nobody can log in."));
    }
    let cpus: u32 = num(&b, "cpus").unwrap_or(0);
    let memory: u32 = num(&b, "memory").unwrap_or(0);
    let disk_g: u64 = num(&b, "diskGib").unwrap_or(0);
    let port: u16 = num(&b, "sshPort").unwrap_or(0);
    if cpus == 0 || memory < 256 || disk_g < t.min_disk_gib as u64 || port == 0 {
        return Err(ApiError::bad(format!("vCPUs: 1 or more, memory: 256 MiB or more, disk: {} GiB or more, and an SSH port.", t.min_disk_gib)));
    }
    let packages: Vec<String> = txt("packages").split_whitespace().map(String::from).collect();
    let seed = cloudinit::Seed { hostname: if hostname.is_empty() { "vm".into() } else { hostname }, user: user.clone(), password, ssh_keys: keys, packages, ..Default::default() };
    let start = b.get("start").and_then(Value::as_bool).unwrap_or(false);
    let disk = disk_g * 1073741824;
    let job: Job = Arc::new(Mutex::new(JobInfo { host: host_id.clone(), title: format!("{name} ({})", t.name), text: "Starting…".into(), frac: -1.0, ..Default::default() }));
    let job_id = crate::agents::uuid();
    st(|s| s.jobs.push((job_id.clone(), job.clone())));
    std::thread::Builder::new()
        .name("vms-template".into())
        .spawn(move || {
            let r = (|| -> Result<VmDef, String> {
                // 1. the image (downloaded once)
                let image = match templates::cached(&h, &t) {
                    Some(p) => p,
                    None => {
                        job.lock().text = "Downloading the image…".into();
                        let dl = templates::start(h.clone(), caps.clone(), &t, || {});
                        job.lock().download = Some(dl.clone());
                        loop {
                            std::thread::sleep(Duration::from_millis(400));
                            let s = dl.snapshot();
                            {
                                let mut g = job.lock();
                                g.frac = if s.total > 0 { s.done as f32 / s.total as f32 } else { -1.0 };
                                g.text = format!("Downloading: {} of {}{}", vc::bytes(s.done as f64), if s.total > 0 { vc::bytes(s.total as f64) } else { "?".into() }, if s.bps > 0.0 { format!(" · {}/s", vc::bytes(s.bps)) } else { String::new() });
                            }
                            if s.cancelled || job.lock().cancelled {
                                return Err("Cancelled (what was downloaded is kept: it resumes next time).".into());
                            }
                            if let Some(e) = s.error {
                                return Err(format!("The download failed: {e}"));
                            }
                            if s.finished {
                                break s.dest;
                            }
                        }
                    }
                };
                if job.lock().cancelled {
                    return Err("Cancelled".into());
                }
                // 2. the disk and the seed
                let id = crate::agents::uuid();
                let mut def = templates::new_vm(&t, &name, &id, port);
                def.host = host_id.clone();
                def.cpus = cpus;
                def.memory = memory;
                def.ssh_user = seed.user.clone();
                def.created_at = crate::agents::chrono_now();
                let p = Paths::of(&h, &id);
                h.mkdir(&p.dir)?;
                {
                    let mut g = job.lock();
                    g.text = "Making the disk…".into();
                    g.frac = -1.0;
                }
                let disk_path = p.disk(0, "qcow2");
                img::overlay(&h, &caps, &image, &disk_path, disk)?;
                def.disks = vec![Disk { path: disk_path, format: "qcow2".into(), bus: "virtio".into() }];
                job.lock().text = "Writing the cloud-init seed…".into();
                let mut seed = seed.clone();
                seed.mac = if def.mac.is_empty() { vc::def::mac_for(&id) } else { def.mac.clone() };
                def.seed = cloudinit::build(&h, &caps, &seed, &id, &p.dir)?;
                def.validate()?;
                Ok(def)
            })();
            match r {
                Ok(def) => {
                    let saved = def.clone();
                    crate::rt::post(move || app::with(|a| a.store.put(COLLECTION, &saved.id, &saved.to_json())));
                    let mut text = format!("Ready. SSH: ssh -p {port} {user}@127.0.0.1 (the first boot takes a minute or two)");
                    if start {
                        if let Err(e) = qemu::start_opts(&h, &def, &caps, None, false) {
                            text = format!("Ready, but it did not start: {e}");
                        }
                    }
                    let mut g = job.lock();
                    g.done = true;
                    g.frac = 1.0;
                    g.text = text;
                    g.key = format!("nx:{}", def.id);
                }
                Err(e) => job.lock().error = Some(e),
            }
            st(|s| {
                if let Some(p) = s.polled.get_mut(&host_id) {
                    p.at = None;
                }
            });
        })
        .map_err(|e| ApiError::bad(e.to_string()))?;
    Ok(Json(json!({ "ok": true, "job": job_id })))
}

async fn job_cancel(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let job = st(|s| s.jobs.iter().find(|j| j.0 == id).map(|j| j.1.clone())).ok_or_else(|| ApiError::not_found("No such job."))?;
    let dl = {
        let mut g = job.lock();
        g.cancelled = true;
        g.download.clone()
    };
    if let Some(d) = dl {
        d.cancel();
    }
    Ok(Json(json!({ "ok": true })))
}

async fn job_close(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    st(|s| s.jobs.retain(|j| j.0 != id || !(j.1.lock().done || j.1.lock().error.is_some())));
    Ok(Json(json!({ "ok": true })))
}

// ---------- picking a file or a folder of the host ----------

/// The folders and files of a folder of the host (this machine, or the server through SSH): the web's file picker
/// for ISOs, disk images and shared folders (the desktop menu uses the desktop's file dialog, or a typed path).
async fn files(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let host_id = q.get("host").cloned().unwrap_or_default();
    let h = need_host(&host_id)?;
    let dir = q.get("dir").cloned().filter(|d| d.starts_with('/'));
    let r = blocking(move || -> Result<(String, Vec<Value>), String> {
        match &h {
            Host::Local => {
                let dir = dir.unwrap_or_else(|| crate::store::home().to_string_lossy().into_owned());
                let mut v: Vec<Value> = crate::os::fs::read_dir(&dir)
                    .map_err(|e| format!("{dir}: {e}"))?
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let meta = crate::os::fs::metadata(e.path()).ok()?;
                        Some(json!({ "name": name, "dir": meta.nx_is_dir(), "size": if meta.nx_is_dir() { 0 } else { meta.len() } }))
                    })
                    .collect();
                v.sort_by_key(|x| (!x["dir"].as_bool().unwrap_or(false), x["name"].as_str().unwrap_or("").to_lowercase()));
                Ok((dir, v))
            }
            Host::Remote(r) => {
                let dir = dir.unwrap_or_else(|| r.home.clone());
                let o = h.sh(&format!("cd {} && ls -1Ap", vc::sh_quote(&dir)))?;
                if !o.ok() {
                    return Err(format!("{dir}: {}", o.error()));
                }
                let mut v: Vec<Value> = o.stdout.lines().filter(|l| !l.is_empty()).map(|l| json!({ "name": l.trim_end_matches('/'), "dir": l.ends_with('/'), "size": 0 })).collect();
                v.sort_by_key(|x| (!x["dir"].as_bool().unwrap_or(false), x["name"].as_str().unwrap_or("").to_lowercase()));
                Ok((dir, v))
            }
        }
    })
    .await?;
    let (dir, entries) = r?;
    let parent = std::path::Path::new(&dir).parent().map(|p| p.to_string_lossy().into_owned());
    Ok(Json(json!({ "dir": dir, "parent": parent, "entries": entries })))
}
