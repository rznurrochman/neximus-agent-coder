//! The Virtual machines menu: VMs run by Neximus with QEMU (src/vms/qemu.rs) and the domains of libvirt, on this
//! machine or on a saved SSH server, in one list; their screen (a VNC client drawn in Neximus), serial console and
//! SSH, disks, ISO, snapshots, USB passthrough, port forwards and shared folders, live graphs, and quick templates
//! (cloud images with a cloud-init seed). New in the native app (the Electron app had no such menu). The logic
//! without widgets is in src/vms/.
//!
//! Sandboxed agents (`sandbox_launch`): an agent's CLI can run inside a VM instead of on the user's machine. The
//! agent's project folder is a shared folder of the VM (virtiofs, else 9p; Network tab › Shared folders, or the
//! agents list there), mounted in the guest at its mount point (the launch mounts it with sudo when it is not).
//! `sandbox_launch(vm_id, folder, command)` returns a terminal launch of `ssh -t -p <forwarded SSH port>
//! user@127.0.0.1` (through the server with -J when the VM runs on an SSH server) that mounts the share if needed,
//! goes to the folder (or the sub-folder of the share that `folder` is) and runs `command` in a login shell of the
//! guest. The VM must be running with a port forward to its port 22, its SSH user set (templates set it), and the
//! CLI installed in the guest. The agent manager can give that launch to `crate::term::Session::spawn`.
use crate::os::posix::libc;
#[path = "../vms/mod.rs"]
pub mod vmcore;
/// The Android (AVD) tab, under the same host bar (always this machine).
#[path = "vms_avd.rs"]
mod avdui;

use crate::app;
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::remote::lively::{self, CardHooks};
use crate::views::bulk::{self, on, Action, List, Worker};
use crate::views::sort::{self, Mode};
use crate::views::docker::containers::ssh::Server;
use parking_lot::Mutex;
use raven::*;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vmcore::def::{Disk, Forward, Share, VmDef, COLLECTION};
use vmcore::display::{self, VncOptions, VncView};
use vmcore::rfb::{ConnState, Vnc};
use vmcore::host::{self, Caps, Host, LoginError};
use vmcore::libvirt::{self, DomStats, Domain};
use vmcore::qemu::{self, Paths};
use vmcore::stats::{self, History, Rates, Sample};
use vmcore::{cloudinit, img, serial, templates, usb};

const LOCAL: &str = "";
/// Points kept for the graphs (2 s apart: 4 minutes).
const HISTORY: usize = 120;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Nx,
    Lv,
}

/// A row of the list: a VM of Neximus or a libvirt domain.
#[derive(Clone)]
struct Item {
    key: String,
    kind: Kind,
    name: String,
    running: bool,
    paused: bool,
    state: String,
    def: Option<VmDef>,
    dom: Option<Domain>,
}

/// A long piece of work shown in the list (a template being made).
#[derive(Default)]
struct JobInfo {
    title: String,
    text: String,
    /// 0..1, or -1 when unknown
    frac: f32,
    done: bool,
    error: Option<String>,
    download: Option<Arc<templates::Download>>,
    cancelled: bool,
}

type Job = Arc<Mutex<JobInfo>>;

#[derive(Default)]
struct St {
    host_id: String,
    servers: Vec<Server>,
    hosts: HashMap<String, Host>,
    caps: HashMap<String, Caps>,
    versions: HashMap<String, String>,
    connecting: HashSet<String>,
    errors: HashMap<String, String>,
    filling: bool,
    // the VMs of the host shown
    pids: HashMap<String, u32>,
    qstatus: HashMap<String, String>,
    domains: Vec<Domain>,
    libvirt_error: Option<String>,
    loaded: bool,
    refreshing: bool,
    last_refresh: Option<Instant>,
    list_sig: String,
    detail_sig: String,
    selected: Option<String>,
    filter: String,
    busy: HashMap<String, String>,
    // screens and consoles
    screens: HashMap<String, Arc<Vnc>>,
    screen_tries: HashMap<String, Instant>,
    display: Option<Rc<VncView>>,
    popouts: HashMap<String, (Rid, Rc<VncView>)>,
    consoles: HashMap<String, (String, Arc<Session>)>,
    term: Option<Rc<TermView>>,
    focus_mode: bool,
    /// below 700 px the list and the VM take turns: `detail_open` while the VM is shown (its back button returns)
    narrow: bool,
    detail_open: bool,
    // stats
    hist: HashMap<String, History>,
    prev: HashMap<String, Sample>,
    dom_prev: HashMap<String, (f64, DomStats)>,
    rates: HashMap<String, Rates>,
    // the storage tab
    disk_info: HashMap<String, img::ImgInfo>,
    snaps: Vec<SnapRow>,
    snaps_for: String,
    snap_note: String,
    usb: Vec<usb::UsbDev>,
    usb_attached: Vec<String>,
    jobs: Vec<(String, Job)>,
    autostarted: bool,
    /// the Android (AVD) tab is shown instead of the VMs
    avd_mode: bool,
}

/// A snapshot as listed: name, size, date, whether it has the RAM (a full snapshot), current (libvirt).
#[derive(Clone, Debug)]
struct SnapRow {
    name: String,
    size: String,
    date: String,
    full: bool,
    current: bool,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
    static DIALOG: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn root() -> Rid {
    ROOT.with(|r| {
        let id = r.get();
        if id != R_INVALID_ID && unsafe { Rwidget_is_valid(id) } == 0 {
            r.set(R_INVALID_ID);
        }
        r.get()
    })
}

fn w(name: &str) -> Rid {
    find(root(), name)
}

fn dw(name: &str) -> Rid {
    find(DIALOG.with(|d| d.get()), name)
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

/// Runs work in a thread. In `--test` (two frames, then Raven stops) it runs right here instead, so that nothing is
/// posted to Raven after it stopped.
fn spawn(f: impl FnOnce() + Send + 'static) {
    if std::env::args().any(|a| a == "--test") {
        f();
        return;
    }
    std::thread::Builder::new().name("vms".into()).spawn(f).ok();
}

fn later(f: impl FnOnce() + 'static) {
    rt::later(0.0, f);
}

fn checked(widget: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(widget) != 0 }
}

fn combo_index(widget: Rid) -> i32 {
    unsafe { Rcombo_box_get_selected(widget) }
}

fn enable(widget: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(widget, on as i32) };
}

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}
fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

fn combo_fill(combo: Rid, items: &[String], selected: i32) {
    st(|s| s.filling = true);
    unsafe {
        Rcombo_box_clear_items(combo);
        for i in items {
            Rcombo_box_add_item(combo, cstr(i).as_ptr());
        }
        if !items.is_empty() {
            Rcombo_box_set_selected(combo, selected.clamp(0, items.len() as i32 - 1));
        }
    }
    st(|s| s.filling = false);
}

/// A colour for the light and the dark theme.
fn ld(light: &str, dark: &str) -> String {
    if ui::app_is_dark() { dark } else { light }.to_string()
}

fn state_color(running: bool, paused: bool, busy: bool) -> String {
    if busy {
        ld("#2563EB", "#4DA3FF")
    } else if paused {
        ld("#B45309", "#FBBF24")
    } else if running {
        ld("#059669", "#34D399")
    } else {
        ld("#64748B", "#64748F")
    }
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

fn rate(bps: f64) -> String {
    format!("{}/s", vmcore::bytes(bps))
}

fn short_path(p: &str) -> String {
    let home = crate::store::home().to_string_lossy().into_owned();
    if !home.is_empty() && p.starts_with(&home) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    }
}

/// The size of a dialog on this window (a phone-size window gets a narrower, shorter one).
fn fit_dialog(root_name: &str, scroll_name: &str, width: f32) {
    let (mut ww, mut wh) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut ww, &mut wh) };
    let (ww, wh) = if ww <= 0 { (1200.0, 800.0) } else { (ww as f32, wh as f32) };
    ui::set_attr(dw(root_name), "Width", &format!("{:.0}", width.min(ww - 32.0).max(280.0)));
    ui::set_attr(dw(scroll_name), "Height", &format!("{:.0}", (wh - 160.0).clamp(220.0, 620.0)));
}

// ---------- hosts ----------

fn cur_host() -> Option<Host> {
    st(|s| s.hosts.get(&s.host_id).cloned()).filter(|h| h.alive())
}

fn cur_caps() -> Caps {
    st(|s| s.caps.get(&s.host_id).cloned()).unwrap_or_default()
}

fn host_name(id: &str) -> String {
    if id == LOCAL {
        return "This machine".into();
    }
    st(|s| s.servers.iter().find(|x| x.id == id).map(|x| x.name.clone())).unwrap_or_else(|| "removed server".into())
}

fn host_is_remote() -> bool {
    st(|s| s.host_id != LOCAL)
}

fn load_servers() -> Vec<Server> {
    app::with(|a| host::servers(&a.store))
}

/// Finds QEMU, libvirt and the tools of a host (in a thread), and its QEMU version.
fn detect_caps(id: String, h: Host) {
    spawn(move || {
        let caps = host::detect(&h);
        let version = caps
            .bin("qemu-system-x86_64")
            .and_then(|q| h.run(&[q.to_string(), "--version".into()]).ok())
            .and_then(|o| o.stdout.lines().next().map(|l| l.replace("QEMU emulator version ", "").split_whitespace().next().unwrap_or("").to_string()))
            .unwrap_or_default();
        rt::post(move || {
            st(|s| {
                s.caps.insert(id.clone(), caps);
                s.versions.insert(id, version);
            });
            render_bar();
            refresh(true);
        });
    });
}

fn select_host(i: i32) {
    if st(|s| s.filling) {
        return;
    }
    let id = if i <= 0 { LOCAL.to_string() } else { st(|s| s.servers.get(i as usize - 1).map(|x| x.id.clone())).unwrap_or_default() };
    let changed = st(|s| {
        if s.host_id == id {
            return false;
        }
        s.host_id = id.clone();
        s.pids.clear();
        s.qstatus.clear();
        s.domains.clear();
        s.libvirt_error = None;
        s.loaded = false;
        s.selected = None;
        s.list_sig.clear();
        s.detail_sig.clear();
        s.usb.clear();
        true
    });
    if !changed {
        return;
    }
    app::with(|a| a.store.set_setting("vmsHost", &json!(id)));
    if id == LOCAL || st(|s| s.hosts.contains_key(&id)) {
        refresh(true);
    }
    render();
}

/// Logs in to the selected server. `trust`: a host key fingerprint the user confirmed.
fn connect_host(trust: Option<String>) {
    let id = st(|s| s.host_id.clone());
    if id == LOCAL {
        return;
    }
    let Some(server) = st(|s| s.servers.iter().find(|x| x.id == id).cloned()) else { return };
    if st(|s| s.connecting.contains(&id)) {
        return;
    }
    let mut password = String::new();
    if !server.password_enc.is_empty() {
        match crate::secrets::unprotect(&server.password_enc) {
            Ok(p) => password = p,
            Err(e) => {
                toast_error(&format!("The saved password of {} cannot be decrypted: {e}", server.name));
                return;
            }
        }
    }
    st(|s| {
        s.connecting.insert(id.clone());
        s.errors.remove(&id);
    });
    lively::busy_named("vms.connect", "Connecting…", render_bar);
    render_bar();
    spawn(move || {
        let r = host::login(&server, &password, trust.as_deref());
        rt::post(move || {
            st(|s| s.connecting.remove(&id));
            lively::busy_done("vms.connect", r.is_ok());
            match r {
                Ok((h, trusted)) => {
                    if let Some(fp) = trusted {
                        app::with(|a| {
                            if let Some(mut doc) = a.store.items("servers").into_iter().find(|d| d["id"].as_str() == Some(id.as_str())) {
                                doc["knownHostKey"] = json!(fp);
                                a.store.put("servers", &id, &doc);
                            }
                        });
                    }
                    st(|s| s.hosts.insert(id.clone(), h.clone()));
                    toast(&format!("Connected to {}", host_name(&id)));
                    detect_caps(id, h);
                }
                Err(LoginError::HostKey { fingerprint, key_type, host, port, changed }) => {
                    let text = if changed {
                        format!("The host key of {host}:{port} has CHANGED. This can mean someone is intercepting the connection.\n\n{key_type} {fingerprint}\n\nTrust the new key only if you know why it changed.")
                    } else {
                        format!("Neximus has not seen {host}:{port} before.\n\n{key_type} {fingerprint}\n\nTrust this server and connect?")
                    };
                    if ui::confirm(app::window(), if changed { "Host key changed" } else { "Trust this server?" }, &text) {
                        connect_host(Some(fingerprint));
                    }
                }
                Err(LoginError::Failed(e)) => {
                    st(|s| s.errors.insert(id.clone(), e.clone()));
                    toast_error(&e);
                }
            }
            render();
        });
    });
}

fn disconnect_host() {
    let id = st(|s| s.host_id.clone());
    if id == LOCAL {
        return;
    }
    let keys: Vec<String> = st(|s| s.screens.keys().cloned().collect());
    for k in keys {
        close_screen(&k);
    }
    if let Some(Host::Remote(r)) = st(|s| s.hosts.remove(&id)) {
        r.conn.close();
    }
    st(|s| {
        s.pids.clear();
        s.domains.clear();
        s.loaded = false;
        s.selected = None;
        s.list_sig.clear();
    });
    render();
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    let built = root() != R_INVALID_ID && unsafe { Rwidget_get_parent(root()) } == host;
    if built {
        let servers = load_servers();
        st(|s| s.servers = servers);
        render_bar();
        if st(|s| s.avd_mode) {
            avdui::show(w("vms.avdhost"));
        } else {
            refresh(true);
        }
        return;
    }
    let file = crate::ui_dir().join("vms.xml");
    let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
    if r == R_INVALID_ID {
        return;
    }
    unsafe {
        Rwidget_add_child(host, r);
        Rwidget_set_destroy_callback(r, Some(root_destroyed), std::ptr::null_mut());
    }
    ROOT.with(|x| x.set(r));
    build();
}

unsafe extern "C" fn root_destroyed(widget: Rid, _d: *mut c_void) {
    ROOT.with(|r| {
        if r.get() == widget {
            r.set(R_INVALID_ID);
        }
    });
}

/// The "+ New VM" button of the top bar.
pub fn action() {
    if root() == R_INVALID_ID {
        return;
    }
    if st(|s| s.avd_mode) {
        return avdui::action();
    }
    later(wizard);
}

fn visible() -> bool {
    root() != R_INVALID_ID && app::with(|a| a.view == "vms")
}

fn build() {
    crate::remote::lively::test_actions();
    let servers = load_servers();
    let saved = app::with(|a| a.setting_str("vmsHost", LOCAL));
    st(|s| {
        s.servers = servers;
        if s.host_id.is_empty() && !saved.is_empty() && s.servers.iter().any(|x| x.id == saved) {
            s.host_id = saved;
        }
        s.hosts.entry(LOCAL.to_string()).or_insert(Host::Local);
        s.list_sig.clear();
        s.detail_sig.clear();
    });
    let display = VncView::on_widget(w("vms.display"), &VncOptions::default());
    display.set_message("The VM is not running.");
    display.on_state(|_| screen_state_changed());
    let term = TermView::new(w("vms.term"));
    st(|s| {
        s.display = Some(display);
        s.term = Some(term);
    });
    on_combo(w("vms.host"), select_host);
    sort::add_to_with(w("vms.sortbox"), SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last started"), (Mode::Status, "Running first")], || {
        st(|s| s.list_sig.clear());
        render_list();
    });
    ui::on_text_changed(w("vms.search"), |t| {
        st(|s| {
            s.filter = t.to_lowercase();
            s.list_sig.clear();
        });
        render_list();
    });
    ui::on_tab_changed(w("vms.tabs"), |_| {
        st(|s| s.detail_sig.clear());
        render_detail();
        tab_opened();
    });
    plots_setup();
    crate::views::responsive::on_width(|width| {
        if root() == R_INVALID_ID {
            return;
        }
        st(|s| s.narrow = width < crate::views::responsive::PHONE);
        apply_stack();
    });
    crate::views::responsive::fit_label(w("vms.info"), 70.0);
    crate::views::responsive::tab_picker(w("vms.tabpick"), w("vms.tabs"), &["Overview", "Display", "Console", "Storage", "Network", "Settings"], crate::views::responsive::PHONE);
    bind_drop();
    register_bulk();
    bulk::keys(BULK, w("vms.side"));
    if !BOUND.with(|b| b.replace(true)) {
        bind_actions();
        rt::every(1.0, tick);
    }
    if !st(|s| s.caps.contains_key(LOCAL)) {
        detect_caps(LOCAL.to_string(), Host::Local);
    }
    render();
    refresh(true);
    if app::with(|a| a.setting_str("vmsMode", "vm")) == "avd" || std::env::var("NEXIMUS_VMS_MODE").is_ok_and(|m| m == "avd") {
        set_mode(true);
    }
    if std::env::var_os("NEXIMUS_VMS_XMLCHECK").is_some() {
        xml_selfcheck();
    }
}

/// The switch under the host bar: the VMs (on the host chosen) or the Android Virtual Devices (always this machine).
fn set_mode(avd: bool) {
    if root() == R_INVALID_ID {
        return;
    }
    st(|s| s.avd_mode = avd);
    app::with(|a| a.store.set_setting("vmsMode", &json!(if avd { "avd" } else { "vm" })));
    avdui::set_active(avd);
    if avd {
        avdui::show(w("vms.avdhost"));
    } else {
        refresh(true);
    }
    render_bar();
    apply_stack();
}

/// What the mode shows of the host bar: the AVDs work on this machine only, so the host picker gives way to a note.
fn apply_mode() {
    let avd = st(|s| s.avd_mode);
    for n in ["vms.host", "vms.status", "vms.refresh", "vms.info"] {
        ui::visible(w(n), !avd);
    }
    if avd {
        ui::visible(w("vms.connect"), false);
        ui::visible(w("vms.missing"), false);
        ui::set_text(w("vms.avdnote"), &avdui::host_note());
        ui::set_attr(w("vms.avdnote"), "Tooltip", &avdui::host_tip());
        ui::set_attr(w("vms.dot"), "Color", &ld("#059669", "#34D399"));
    }
    ui::visible(w("vms.avdnote"), avd);
    ui::visible(w("vms.split"), !avd);
    ui::visible(w("vms.avdhost"), avd);
    ui::set_attr(w("vms.mode.vm"), "Style", if avd { "Flat" } else { "Primary" });
    ui::set_attr(w("vms.mode.avd"), "Style", if avd { "Primary" } else { "Flat" });
}

/// Builds every piece of XML of the menu once (dialogs, cards, tabs) with a made-up VM, so that `--test` prints
/// the warnings of Raven about them (NEXIMUS_VMS_XMLCHECK=1).
fn xml_selfcheck() {
    avdui::xml_selfcheck(w("vms.avdhost"));
    for f in ["vms-wizard.xml", "vms-template.xml", "vms-delete.xml"] {
        if let Ok(xml) = crate::os::fs::read_to_string(crate::ui_dir().join(f)) {
            let wdg = widget_from_xml(&xml);
            unsafe { Rwidget_destroy(wdg) };
        }
    }
    let mut d = VmDef { id: "check".into(), name: "check".into(), template: "ubuntu".into(), ssh_user: "u".into(), ..Default::default() };
    d.disks.push(Disk { path: "/tmp/x.qcow2".into(), format: "qcow2".into(), bus: "virtio".into() });
    d.port_forwards.push(Forward { proto: "tcp".into(), host_port: 2222, guest_port: 22, host_addr: String::new() });
    d.shared_folders.push(Share { path: "/tmp".into(), tag: "tmp".into(), mount: "/mnt/tmp".into(), readonly: false });
    let it = Item { key: "nx:check".into(), kind: Kind::Nx, name: d.name.clone(), running: true, paused: false, state: "running".into(), def: Some(d), dom: None };
    ui::add_xml(w("vms.list"), &card(&it, true, None));
    st(|s| {
        s.snaps = vec![SnapRow { name: "s1".into(), size: "1 MiB".into(), date: "2026".into(), full: true, current: false }];
        s.snaps_for = "nx:check".into();
        s.usb = vec![usb::UsbDev { bus: 1, dev: 2, vendor: 0x046d, product: 0xc52b, name: "Receiver".into(), hub: false, path: "1-1".into() }];
        s.jobs.push(("j".into(), Arc::new(Mutex::new(JobInfo { title: "job".into(), text: "…".into(), frac: 0.5, ..Default::default() }))));
    });
    render_overview(&it);
    render_storage(&it);
    render_network(&it);
    render_settings(&it);
    render_jobs();
    let lv = Item { key: "lv:x".into(), kind: Kind::Lv, name: "x".into(), running: false, paused: false, state: "shut off".into(), def: None, dom: Some(Domain { name: "x".into(), uuid: String::new(), state: "shut off".into(), running: false, paused: false, vcpus: 2, memory_mib: 2048, autostart: false, persistent: true, os: String::new() }) };
    ui::add_xml(w("vms.list"), &card(&lv, false, Some(&"starting…".to_string())));
    ui::visible(w("vms.empty"), false);
    ui::visible(w("vms.detail"), true);
    ui::set_text(w("vms.d.name"), "check");
    st(|s| s.jobs.clear());
    eprintln!("vms: xml self-check done");
}

fn plots_setup() {
    let series = |plot: Rid, list: &[(&str, (f32, f32, f32))]| unsafe {
        Rplot_clear(plot);
        for (name, (r, g, b)) in list {
            let i = Rplot_add_series(plot, cstr(name).as_ptr());
            Rplot_set_series_color(plot, i, *r, *g, *b, 1.0);
            Rplot_set_series_line(plot, i, R_PLOT_LINE_SOLID, 1.5);
            Rplot_set_series_fill(plot, i, 0.15);
        }
        Rplot_set_legend(plot, R_PLOT_LEGEND_TOP_LEFT);
        Rplot_set_axis_locked(plot, R_PLOT_X, 1);
        Rplot_set_axis_format(plot, R_PLOT_X, cstr("%.0f s").as_ptr());
    };
    let cpu = w("vms.o.cpu");
    series(cpu, &[("CPU % of its vCPUs", (0.30, 0.64, 1.0)), ("Memory MiB", (0.20, 0.83, 0.60))]);
    unsafe {
        Rplot_set_series_axes(cpu, 1, R_PLOT_X, R_PLOT_Y2);
        Rplot_set_axis_format(cpu, R_PLOT_Y, cstr("%.0f%%").as_ptr());
        Rplot_set_axis_range(cpu, R_PLOT_Y, 0.0, 100.0);
        Rplot_set_axis_format(cpu, R_PLOT_Y2, cstr("%.0f MiB").as_ptr());
    }
    let io = w("vms.o.io");
    series(io, &[("Disk read", (0.30, 0.64, 1.0)), ("Disk write", (0.98, 0.75, 0.14)), ("Net in", (0.20, 0.83, 0.60)), ("Net out", (1.0, 0.33, 0.44))]);
    unsafe { Rplot_set_axis_format(io, R_PLOT_Y, cstr("%.2f MB/s").as_ptr()) };
}

/// ISO files and disk images dropped on the list of VMs: the wizard opens with them (this machine only).
fn bind_drop() {
    let list = w("vms.list");
    let scroll = unsafe { Rwidget_get_parent(list) };
    lively::on_drop(if scroll != R_INVALID_ID { scroll } else { list }, |d| {
        if !d.kind.is_empty() || host_is_remote() {
            return false;
        }
        if d.dropped() {
            let isos = lively::files_with(&d.paths, &[".iso"]);
            let disks = lively::files_with(&d.paths, &[".qcow2", ".img", ".raw", ".vmdk", ".vdi"]);
            let pick = isos.first().map(|p| (true, p.clone())).or_else(|| disks.first().map(|p| (false, p.clone())));
            match pick {
                Some((iso, p)) => {
                    WIZ_DROP.with(|x| *x.borrow_mut() = Some((iso, p)));
                    later(move || wizard_with(!iso));
                }
                None => toast_error("Drop an .iso (to install) or a disk image (.qcow2, .img, .raw) to make a VM."),
            }
        }
        true
    });
}

fn bind_actions() {
    rt::on("vms.connect", || {
        let (id, connected) = st(|s| (s.host_id.clone(), s.hosts.contains_key(&s.host_id)));
        if id == LOCAL {
            detect_caps(LOCAL.to_string(), Host::Local);
        } else if connected {
            disconnect_host();
        } else {
            connect_host(None);
        }
    });
    rt::on_arg("vms.mode", |m, _| {
        let avd = m == "avd";
        later(move || set_mode(avd));
    });
    rt::on("vms.refresh", || {
        let id = st(|s| s.host_id.clone());
        if let Some(h) = cur_host() {
            detect_caps(id, h);
        }
        st(|s| {
            s.list_sig.clear();
            s.detail_sig.clear();
        });
        refresh(true);
        tab_opened();
    });
    rt::on_arg("vms.select", |key, _| select(key));
    rt::on("vms.back", || {
        st(|s| s.detail_open = false);
        apply_stack();
    });
    rt::on_arg("vms.do", |arg, _| {
        let (op, key) = arg.split_once('|').unwrap_or((arg, ""));
        let key = if key.is_empty() { st(|s| s.selected.clone()).unwrap_or_default() } else { key.to_string() };
        let op = op.to_string();
        later(move || vm_op(&op, &key));
    });
    rt::on("vms.new", || later(wizard));
    rt::on("vms.import", || later(|| wizard_with(true)));
    rt::on("vms.templates", || later(template_dialog));
    rt::on_arg("vms.job.cancel", |id, _| {
        let job = st(|s| s.jobs.iter().find(|j| j.0 == id).map(|j| j.1.clone()));
        if let Some(j) = job {
            let mut g = j.lock();
            g.cancelled = true;
            if let Some(d) = &g.download {
                d.cancel();
            }
        }
    });
    rt::on_arg("vms.job.close", |id, _| {
        st(|s| s.jobs.retain(|j| j.0 != id));
        render_jobs();
    });
    // the display
    rt::on("vms.v.connect", || {
        let Some(key) = st(|s| s.selected.clone()) else { return };
        if st(|s| s.screens.get(&key).is_some_and(|x| !x.closed())) {
            close_screen(&key);
        } else {
            st(|s| s.screen_tries.remove(&key));
            open_screen(&key, true);
        }
        render_display_bar();
    });
    rt::on("vms.v.fit", || {
        if let Some(d) = st(|s| s.display.clone()) {
            let fit = !d.fit();
            d.set_fit(fit);
            ui::set_text(w("vms.v.fit"), if fit { "\u{f065} Fit" } else { "\u{f066} 1:1" });
        }
    });
    rt::on("vms.v.cad", || {
        if let Some(s) = selected_screen() {
            s.ctrl_alt_del();
        }
    });
    rt::on("vms.v.paste", || {
        if let Some(s) = selected_screen() {
            s.cut_text(&ui::clipboard_get());
            toast("Clipboard given to the guest (it needs spice-vdagent to use it).");
        }
    });
    rt::on("vms.v.type", || {
        if let Some(s) = selected_screen() {
            let t = ui::clipboard_get();
            if t.chars().count() > 4000 {
                toast_error("The clipboard is too long to type (4000 characters at most).");
                return;
            }
            s.type_text(&t);
        }
    });
    rt::on("vms.v.popout", || {
        if let Some(key) = st(|s| s.selected.clone()) {
            pop_out(&key);
        }
    });
    rt::on("vms.v.focusmode", || {
        let on = st(|s| {
            s.focus_mode = !s.focus_mode;
            s.focus_mode
        });
        apply_focus_mode(on);
    });
    rt::on_arg("vms.pop", |arg, _| {
        let (op, key) = arg.split_once('|').unwrap_or((arg, ""));
        let Some((win, d)) = st(|s| s.popouts.get(key).cloned()) else { return };
        match op {
            "cad" => d.send_ctrl_alt_del(),
            "fit" => d.set_fit(!d.fit()),
            "max" => unsafe {
                if Rwindow_is_maximized(win) != 0 {
                    Rwindow_restore(win)
                } else {
                    Rwindow_maximize(win)
                }
            },
            "type" => d.type_text(&ui::clipboard_get()),
            _ => {}
        }
    });
    // the console
    rt::on("vms.c.serial", || {
        if let Some(key) = st(|s| s.selected.clone()) {
            open_serial(&key);
        }
    });
    rt::on("vms.c.ssh", || {
        if let Some(key) = st(|s| s.selected.clone()) {
            later(move || open_ssh(&key));
        }
    });
    rt::on("vms.c.close", || {
        let Some(key) = st(|s| s.selected.clone()) else { return };
        if let Some((_, s)) = st(|s| s.consoles.remove(&key)) {
            s.stop();
        }
        show_console();
    });
    rt::on("vms.c.copy", || {
        if let Some(t) = st(|s| s.term.clone()) {
            if !t.copy() {
                if let Some(s) = t.session() {
                    ui::clipboard_set(&s.text(2000));
                }
            }
            toast("Copied");
        }
    });
    // storage
    rt::on("vms.s.newdisk", || later(new_disk));
    rt::on("vms.s.adddisk", || later(attach_disk));
    rt::on_arg("vms.s.disk", |arg, _| {
        let (op, idx) = arg.split_once('|').unwrap_or((arg, "0"));
        let (op, idx) = (op.to_string(), idx.parse::<usize>().unwrap_or(0));
        later(move || disk_op(&op, idx));
    });
    rt::on("vms.s.iso", || later(|| insert_iso(None)));
    rt::on("vms.s.eject", || later(|| insert_iso(Some(String::new()))));
    rt::on("vms.s.snap", || later(take_snapshot));
    rt::on("vms.s.snaps", load_snapshots);
    rt::on_arg("vms.s.snapop", |arg, _| {
        let (op, name) = arg.split_once('|').unwrap_or((arg, ""));
        let (op, name) = (op.to_string(), name.to_string());
        later(move || snapshot_op(&op, &name));
    });
    rt::on("vms.s.usb", load_usb);
    rt::on_arg("vms.s.usbop", |arg, _| {
        let (op, id) = arg.split_once('|').unwrap_or((arg, ""));
        let (op, id) = (op.to_string(), id.to_string());
        later(move || usb_op(&op, &id));
    });
    // network
    rt::on("vms.n.addfwd", || later(add_forward));
    rt::on_arg("vms.n.rmfwd", |i, _| {
        let i: usize = i.parse().unwrap_or(usize::MAX);
        later(move || remove_forward(i));
    });
    rt::on("vms.n.addshare", || {
        later(|| {
            add_share(None);
        })
    });
    rt::on_arg("vms.n.share", |arg, _| {
        let (op, i) = arg.split_once('|').unwrap_or((arg, "0"));
        let (op, i) = (op.to_string(), i.parse::<usize>().unwrap_or(usize::MAX));
        later(move || share_op(&op, i));
    });
    rt::on_arg("vms.n.agent", |arg, _| {
        let (op, id) = arg.split_once('|').unwrap_or((arg, ""));
        let (op, id) = (op.to_string(), id.to_string());
        later(move || agent_op(&op, &id));
    });
    // settings
    rt::on("vms.e.save", save_settings);
    // the dialogs
    rt::on_arg("vms.w.preset", |p, _| wizard_preset(p));
    rt::on_arg("vms.w.browse", |what, _| {
        let what = what.to_string();
        later(move || wizard_browse(&what));
    });
    rt::on("vms.w.create", wizard_validate);
    rt::on("vms.t.create", template_validate);
}

// ---------- the list ----------

fn all_defs() -> Vec<VmDef> {
    app::with(|a| a.store.items(COLLECTION)).iter().filter_map(VmDef::from_json).collect()
}

fn defs_of(host_id: &str) -> Vec<VmDef> {
    let mut v: Vec<VmDef> = all_defs().into_iter().filter(|d| d.host == host_id).collect();
    v.sort_by_key(|d| d.name.to_lowercase());
    v
}

fn def_of(id: &str) -> Option<VmDef> {
    all_defs().into_iter().find(|d| d.id == id)
}

fn save_def(d: &VmDef) {
    app::with(|a| a.store.put(COLLECTION, &d.id, &d.to_json()));
    st(|s| {
        s.list_sig.clear();
        s.detail_sig.clear();
    });
}

fn items() -> Vec<Item> {
    let host_id = st(|s| s.host_id.clone());
    let mut out = Vec::new();
    for d in defs_of(&host_id) {
        let (running, status) = st(|s| (s.pids.contains_key(&d.id), s.qstatus.get(&d.id).cloned()));
        let paused = running && status.as_deref().is_some_and(|x| x == "paused" || x == "suspended" || x == "prelaunch");
        let state = if !running { "stopped".to_string() } else { status.unwrap_or_else(|| "running".into()) };
        out.push(Item { key: format!("nx:{}", d.id), kind: Kind::Nx, name: d.name.clone(), running, paused, state, def: Some(d), dom: None });
    }
    for dom in st(|s| s.domains.clone()) {
        out.push(Item { key: format!("lv:{}", dom.name), kind: Kind::Lv, name: dom.name.clone(), running: dom.running, paused: dom.paused, state: dom.state.clone(), def: None, dom: Some(dom) });
    }
    out
}

fn item(key: &str) -> Option<Item> {
    items().into_iter().find(|i| i.key == key)
}

/// The list and the VM side by side, or (phone) one of them with a back button on the VM.
fn apply_stack() {
    if root() == R_INVALID_ID {
        return;
    }
    if st(|s| s.avd_mode) {
        // a phone showing an AVD: the bars give their height to it
        let open = st(|s| s.narrow) && avdui::detail_shown();
        for i in 0..2 {
            let c = unsafe { Rwidget_get_child(root(), i) };
            if c != R_INVALID_ID {
                ui::visible(c, !open);
            }
        }
        ui::visible(w("vms.split"), false);
        avdui::apply_stack();
        return;
    }
    ui::visible(w("vms.split"), true);
    let shown = selected_item().is_some();
    let (narrow, open, focus) = st(|s| (s.narrow, s.detail_open && shown, s.focus_mode));
    ui::visible(w("vms.side"), if narrow { !open } else { !focus });
    ui::visible(w("vms.main"), !narrow || open);
    ui::visible(w("vms.back"), narrow);
    // a phone showing a VM: the bar of the host (and its notes) gives its height to the VM
    for i in 0..2 {
        let bar = unsafe { Rwidget_get_child(root(), i) };
        if bar != R_INVALID_ID {
            ui::visible(bar, !focus && !(narrow && open));
        }
    }
}

fn select(key: &str) {
    st(|s| {
        s.detail_open = true;
        s.selected = Some(key.to_string());
        s.list_sig.clear();
        s.detail_sig.clear();
        s.disk_info.clear();
        s.snaps.clear();
        s.snaps_for.clear();
        s.snap_note.clear();
    });
    render_list();
    render_detail();
    tab_opened();
    apply_stack();
}

/// Selects a VM unless it is the one shown.
fn select_quiet(key: &str) {
    if st(|s| s.selected.as_deref() != Some(key)) {
        select(key);
    }
}

fn render() {
    if root() == R_INVALID_ID {
        return;
    }
    render_bar();
    render_list();
    render_detail();
    render_jobs();
}

fn render_bar() {
    if root() == R_INVALID_ID {
        return;
    }
    let (servers, id, connected, busy, error) = st(|s| (s.servers.clone(), s.host_id.clone(), s.hosts.contains_key(&s.host_id), s.connecting.contains(&s.host_id), s.errors.get(&s.host_id).cloned()));
    let live: HashSet<String> = st(|s| s.hosts.keys().cloned().collect());
    let mut names = vec!["This machine".to_string()];
    names.extend(servers.iter().map(|x| format!("{}  ({}){}", x.name, x.target(), if live.contains(&x.id) { "  ●" } else { "" })));
    let sel = if id == LOCAL { 0 } else { servers.iter().position(|x| x.id == id).map(|p| p as i32 + 1).unwrap_or(0) };
    combo_fill(w("vms.host"), &names, sel);
    let color = if id == LOCAL { ld("#2563EB", "#4DA3FF") } else { servers.iter().find(|x| x.id == id).map(|x| x.color.clone()).filter(|c| c.starts_with('#')).unwrap_or_else(|| "#94A3B8".into()) };
    ui::set_attr(w("vms.dot"), "Color", &color);
    let status = w("vms.status");
    let caps = st(|s| s.caps.get(&id).cloned());
    let (text, class) = if busy {
        ("connecting…", "dim")
    } else if id != LOCAL && !connected {
        (if error.is_some() { "not connected (error)" } else { "not connected" }, if error.is_some() { "bad" } else { "muted" })
    } else if caps.is_none() {
        ("looking for QEMU…", "dim")
    } else {
        ("ready", "good")
    };
    ui::set_text(status, text);
    ui::set_attr(status, "Class", class);
    let b = w("vms.connect");
    ui::visible(b, id != LOCAL);
    if !busy {
        ui::set_text(b, if connected { "Disconnect" } else { "Connect" });
    }
    ui::set_attr(b, "Style", if connected { "Default" } else { "Primary" });
    enable(b, !busy);
    lively::apply_busy();
    let version = st(|s| s.versions.get(&id).cloned()).unwrap_or_default();
    let mut info = Vec::new();
    let mut missing: Vec<String> = Vec::new();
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
        // the install command for this machine's distro; for a server, the package names per distro
        let local = id == LOCAL;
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
        } else if let Some(e) = st(|s| s.libvirt_error.clone()) {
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
    ui::set_text(w("vms.info"), &info.join(" · "));
    let m = w("vms.missing");
    ui::set_text(m, &missing.iter().map(|x| format!("• {x}")).collect::<Vec<_>>().join("\n"));
    ui::visible(m, !missing.is_empty());
    apply_mode();
}

/// The sort dropdown of the VMs (src/views/sort.rs).
const SORT_KEY: &str = "vms.list";
const SORT_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind];

/// What "Last started" remembers a VM by (a setting: the records of libvirt are not ours, and VmDef keeps only its
/// own fields).
fn used_key(host_id: &str, key: &str) -> String {
    format!("{host_id}|{key}")
}

fn sort_items(items: &mut Vec<&Item>, host_id: &str) {
    let used = sort::used_map(SORT_KEY);
    let keys = sort::Keys::new(|i: &&Item| i.name.clone())
        .used(|i: &&Item| used.get(&used_key(host_id, &i.key)).copied())
        .created(|i: &&Item| i.def.as_ref().and_then(|d| sort::time_of(&json!(d.created_at))))
        .status(|i: &&Item| if i.running && !i.paused { "0".into() } else if i.running { "1".into() } else { "2".into() })
        .kind(|i: &&Item| if i.kind == Kind::Lv { "libvirt".into() } else { "QEMU".into() });
    sort::apply(items, sort::mode(SORT_KEY, &SORT_MODES), &keys);
}

fn render_list() {
    if root() == R_INVALID_ID {
        return;
    }
    let all = items();
    let (filter, selected, busy, loaded, host_id, connected) = st(|s| (s.filter.clone(), s.selected.clone(), s.busy.clone(), s.loaded, s.host_id.clone(), s.hosts.contains_key(&s.host_id)));
    let mut shown: Vec<&Item> = all
        .iter()
        .filter(|i| {
            filter.is_empty() || {
                let os = i.def.as_ref().map(|d| d.os.clone()).or(i.dom.as_ref().map(|d| d.os.clone())).unwrap_or_default();
                format!("{} {} {} {}", i.name, i.state, os, if i.kind == Kind::Lv { "libvirt" } else { "qemu neximus" }).to_lowercase().contains(&filter)
            }
        })
        .collect();
    sort_items(&mut shown, &host_id);
    // the bulk bar: every VM, the ones the search shows (outside any borrow of St: the actions read it)
    bulk::update(BULK, all.iter().map(|i| (i.key.clone(), i.name.clone())).collect(), shown.iter().map(|i| i.key.clone()).collect());
    let mut chosen = bulk::selected(BULK);
    chosen.sort();
    let sig = format!(
        "{}|{:?}|{:?}|{}|{}|{}|{:?}",
        shown.iter().map(|i| format!("{}:{}:{}:{}", i.key, i.state, i.name, i.def.as_ref().map(|d| format!("{}{}", d.memory, d.cpus)).unwrap_or_default())).collect::<Vec<_>>().join(","),
        selected,
        busy,
        loaded,
        connected,
        ui::app_is_dark(),
        chosen
    );
    let running = all.iter().filter(|i| i.running).count();
    ui::set_text(w("vms.count"), &format!("{} · {} running", all.len(), running));
    if st(|s| s.list_sig == sig) || lively::editing() {
        update_list_cpu(&shown);
        return;
    }
    st(|s| s.list_sig = sig);
    bulk::draw_bar(BULK, w("vms.bulk"));
    let list = w("vms.list");
    ui::clear(list);
    if host_id != LOCAL && !connected {
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Connect to {} to see its VMs.", host_name(&host_id)))));
        return;
    }
    if shown.is_empty() {
        if !loaded {
            ui::add_xml(list, &crate::views::motion::skeleton_xml(3));
            return;
        }
        let text = if filter.is_empty() { "No VM yet. Make one with + New VM, or from a template (Ubuntu, Debian, Arch, Fedora). Or drop an ISO or a disk image here." } else { "No VM matches the search." };
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(text)));
        return;
    }
    for i in &shown {
        let c = ui::add_xml(list, &card(i, selected.as_deref() == Some(i.key.as_str()), busy.get(&i.key)));
        hook_card(c, i);
    }
    update_list_cpu(&shown);
    lively::apply_busy();
}

/// Right click: the VM's menu; double click on its name: rename it in place (VMs run by Neximus); an ISO dropped on
/// it goes into its CD drive.
fn hook_card(c: Rid, i: &Item) {
    let key = i.key.clone();
    let k2 = key.clone();
    lively::card(
        c,
        CardHooks::new().click(bulk::card_click(BULK, &key)).menu(move |_, _| {
            if let Some(i) = item(&k2) {
                vm_menu(&i);
            }
        }),
    );
    // the name is a button (it shows the VM): it takes the right click and, for a VM of Neximus, the double click
    let name_btn = find(c, &format!("vms.vname:{key}"));
    let (k3, nx) = (key.clone(), i.kind == Kind::Nx);
    lively::on_event(name_btn, move |e| {
        if e.type_ != R_EVENT_MOUSE_DOWN {
            return false;
        }
        let k = k3.clone();
        if e.button == R_MOUSE_RIGHT {
            rt::later(0.0, move || {
                if let Some(i) = item(&k) {
                    vm_menu(&i);
                }
            });
            return true;
        }
        if nx && e.button == R_MOUSE_LEFT && e.clicks >= 2 {
            rt::later(0.0, move || rename_inline(&k));
            return true;
        }
        false
    });
    if i.kind == Kind::Nx {
        let k4 = key.clone();
        lively::on_drop(c, move |d| {
            let isos = lively::files_with(&d.paths, &[".iso"]);
            if !d.kind.is_empty() || host_is_remote() {
                return false;
            }
            if d.dropped() {
                let Some(p) = isos.first().cloned() else {
                    toast_error("Drop an .iso file on a VM to put it in its CD drive.");
                    return true;
                };
                let k = k4.clone();
                rt::later(0.0, move || {
                    select_quiet(&k);
                    insert_iso(Some(p));
                });
            }
            true
        });
    }
}

/// Renames a VM run by Neximus in place.
fn rename_inline(key: &str) {
    let Some(i) = item(key) else { return };
    let Some(def) = i.def.clone() else { return };
    let b = w(&format!("vms.vname:{key}"));
    lively::rename_label(b, &def.name, move |n| {
        if let Some(mut d) = def_of(&def.id) {
            d.name = n.chars().take(60).collect();
            save_def(&d);
            crate::views::motion::toast_ok(&format!("Renamed to {}", d.name));
        }
        st(|s| s.list_sig.clear());
        render();
    });
}

fn card_cpu_name(key: &str) -> String {
    format!("vms.cpu.{key}")
}

fn update_list_cpu(shown: &[&Item]) {
    for i in shown {
        let l = w(&card_cpu_name(&i.key));
        if l == R_INVALID_ID {
            continue;
        }
        let text = if i.running { st(|s| s.rates.get(&i.key).map(|r| format!("{:.0}% · {}", r.cpu_pct_vm, gib(r.mem_mib as u64)))).unwrap_or_default() } else { String::new() };
        ui::set_text(l, &text);
    }
}

fn card(i: &Item, selected: bool, busy: Option<&String>) -> String {
    let key = esc(&i.key);
    let color = state_color(i.running, i.paused, busy.is_some());
    let state = busy.cloned().unwrap_or_else(|| i.state.clone());
    let (backend, detail) = match (&i.def, &i.dom) {
        (Some(d), _) => ("QEMU", format!("{} vCPU · {} · {}", d.cpus, gib(d.memory as u64), os_label(d))),
        (_, Some(d)) => ("libvirt", format!("{} vCPU · {}{}", d.vcpus, gib(d.memory_mib), if d.autostart { " · autostart" } else { "" })),
        _ => ("", String::new()),
    };
    let toggle = if i.running {
        if i.paused {
            format!(r#"<Button Name="vms.tg:{key}" Text="&#xf04b;" Style="Flat" Width="30" Tooltip="Resume" OnClicked="vms.do:resume|{key}"/>"#)
        } else {
            format!(r#"<Button Name="vms.tg:{key}" Text="&#xf011;" Style="Flat" Width="30" Tooltip="Shut down (ACPI)" OnClicked="vms.do:shutdown|{key}"/>"#)
        }
    } else {
        format!(r#"<Button Name="vms.tg:{key}" Text="&#xf04b;" Style="Flat" Width="30" Tooltip="Start" OnClicked="vms.do:start|{key}"/>"#)
    };
    format!(
        r#"<Border Class="card{sel}" Padding="10,8">
  <VBox Spacing="5">
    <HBox Spacing="8">
      {check}<Label Text="●" Color="{color}" Slot.VAlign="Center"/>
      <Button Name="vms.vname:{key}" Text="{name}" Style="Flat" TextAlign="Left" Tooltip="{name_tip}" OnClicked="vms.select:{key}" Slot.Fill="1" Slot.VAlign="Center"/>
      <Border Background="{color}26" BorderColor="{color}66" BorderWidth="1" CornerRadius="9" Padding="8,1" Slot.VAlign="Center"><Label Text="{state}" Color="{color}" TextSize="11"/></Border>
    </HBox>
    <HBox Spacing="6">
      <Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Text="{backend}" Class="dim" TextSize="10"/></Border>
      <Label Class="dim" Text="{detail}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/>
      <Label Name="{cpu}" Class="mono" Text="" Slot.VAlign="Center"/>
    </HBox>
    <HBox Spacing="2">
      {toggle}
      <Button Text="&#xf26c;" Style="Flat" Width="30" Tooltip="Screen" OnClicked="vms.do:display|{key}"/>
      <Button Text="&#xf120;" Style="Flat" Width="30" Tooltip="Console" OnClicked="vms.do:console|{key}"/>
      <Spacer Slot.Fill="1"/>
      <Button Text="&#xf141;" Style="Flat" Width="30" Tooltip="More" OnClicked="vms.do:menu|{key}"/>
    </HBox>
  </VBox>
</Border>"#,
        sel = if selected || bulk::is_selected(BULK, &i.key) { " selected" } else { "" },
        check = bulk::check_xml(BULK, &i.key),
        name = esc(&i.name),
        name_tip = if i.kind == Kind::Nx { "Show this VM · double-click to rename · right-click for more" } else { "Show this VM · right-click for more" },
        state = esc(&state),
        cpu = esc(&card_cpu_name(&i.key)),
        detail = esc(&detail),
    )
}

pub fn os_label(d: &VmDef) -> String {
    if !d.template.is_empty() {
        if let Some(t) = templates::all().into_iter().find(|t| t.key == d.template) {
            return t.os_label.to_string();
        }
    }
    match d.os.as_str() {
        "windows" => "Windows".into(),
        "linux" => "Linux".into(),
        _ => "Other OS".into(),
    }
}

fn render_jobs() {
    if root() == R_INVALID_ID {
        return;
    }
    let jobs = st(|s| s.jobs.clone());
    let box_ = w("vms.jobs");
    ui::clear(box_);
    ui::visible(box_, !jobs.is_empty());
    for (id, j) in jobs {
        let g = j.lock();
        let (cls, text) = match &g.error {
            Some(e) => ("bad", e.clone()),
            None => (if g.done { "good" } else { "dim" }, g.text.clone()),
        };
        let bar = if !g.done && g.error.is_none() {
            format!(r#"<ProgressBar Value="{:.3}" Slot.VAlign="Center" Slot.Fill="1"/>"#, if g.frac < 0.0 { 0.02 } else { g.frac.clamp(0.0, 1.0) })
        } else {
            r#"<Spacer Slot.Fill="1"/>"#.to_string()
        };
        let button = if g.done || g.error.is_some() {
            format!(r#"<Button Text="&#xf00d;" Style="Flat" Width="28" Tooltip="Close" OnClicked="vms.job.close:{}"/>"#, esc(&id))
        } else {
            format!(r#"<Button Text="Cancel" Style="Flat" Class="danger" OnClicked="vms.job.cancel:{}"/>"#, esc(&id))
        };
        ui::add_xml(
            box_,
            &format!(
                r#"<Border Class="card" Padding="10,8"><VBox Spacing="4"><Label Text="{}" TextSize="13"/><HBox Spacing="6">{bar}{button}</HBox><Label Class="{cls}" Wrap="true" Text="{}"/></VBox></Border>"#,
                esc(&g.title),
                esc(&text)
            ),
        );
    }
}

// ---------- refreshing ----------

struct Polled {
    host_id: String,
    pids: HashMap<String, u32>,
    status: HashMap<String, String>,
    samples: HashMap<String, Sample>,
    domains: Option<Result<Vec<Domain>, String>>,
    domstats: HashMap<String, DomStats>,
    tck: u64,
}

/// Reads which VMs run, their state and counters (in a thread). `force`: even when a refresh ran a moment ago.
fn refresh(force: bool) {
    let Some(h) = cur_host() else {
        render();
        return;
    };
    let (host_id, busy) = st(|s| {
        let recent = s.last_refresh.is_some_and(|t| t.elapsed() < Duration::from_millis(900));
        let b = s.refreshing || (recent && !force);
        if !b {
            s.refreshing = true;
            s.last_refresh = Some(Instant::now());
        }
        (s.host_id.clone(), b)
    });
    if busy {
        return;
    }
    let caps = cur_caps();
    let ids: Vec<String> = defs_of(&host_id).into_iter().map(|d| d.id).collect();
    let received: HashMap<String, u64> = st(|s| s.screens.iter().filter_map(|(k, v)| k.strip_prefix("nx:").map(|id| (id.to_string(), v.received.load(std::sync::atomic::Ordering::Relaxed)))).collect());
    let with_libvirt = caps.has("virsh");
    spawn(move || {
        let pids = qemu::probe_all(&h, &ids);
        let mut status = HashMap::new();
        let list: Vec<(String, u32)> = pids.iter().map(|(k, v)| (k.clone(), *v)).collect();
        let mut samples = stats::sample_all(&h, &list);
        for (id, _) in &list {
            if let Ok(x) = qemu::status(&h, id) {
                status.insert(id.clone(), x);
            }
            if let (Some(s), Some((rd, wr))) = (samples.get_mut(id), qemu::blockstats(&h, id)) {
                s.disk_rd = rd;
                s.disk_wr = wr;
                stats::estimate_net(s, received.get(id).copied().unwrap_or(0));
            }
        }
        let domains = with_libvirt.then(|| libvirt::list(&h));
        let domstats = if with_libvirt { libvirt::stats(&h) } else { HashMap::new() };
        let tck = stats::clk_tck_of(&h);
        rt::post(move || apply_poll(Polled { host_id, pids, status, samples, domains, domstats, tck }));
    });
}

fn apply_poll(p: Polled) {
    st(|s| s.refreshing = false);
    if st(|s| s.host_id != p.host_id) {
        return;
    }
    // VMs that stopped: their monitor connection goes
    let stopped: Vec<String> = st(|s| s.pids.keys().filter(|k| !p.pids.contains_key(*k)).cloned().collect());
    if let Some(h) = cur_host() {
        for id in &stopped {
            qemu::drop_qmp(&h, id);
        }
    }
    let defs: HashMap<String, VmDef> = defs_of(&p.host_id).into_iter().map(|d| (d.id.clone(), d)).collect();
    st(|s| {
        s.pids = p.pids.clone();
        s.qstatus = p.status;
        s.loaded = true;
        match p.domains {
            Some(Ok(d)) => {
                s.domains = d;
                s.libvirt_error = None;
            }
            Some(Err(e)) => {
                s.domains.clear();
                s.libvirt_error = Some(e);
            }
            None => s.domains.clear(),
        }
        for (id, cur) in p.samples {
            let key = format!("nx:{id}");
            let vcpus = defs.get(&id).map(|d| d.cpus).unwrap_or(1);
            if let Some(prev) = s.prev.get(&key) {
                let r = stats::rates(prev, &cur, p.tck, vcpus);
                s.rates.insert(key.clone(), r);
                s.hist.entry(key.clone()).or_insert_with(|| History::new(HISTORY)).push(r);
            }
            s.prev.insert(key, cur);
        }
        let now = stats::now();
        for (name, cur) in p.domstats {
            let key = format!("lv:{name}");
            if let Some((t, prev)) = s.dom_prev.get(&key) {
                let r = stats::from_domstats(prev, &cur, (now - t).max(0.1));
                s.rates.insert(key.clone(), r);
                s.hist.entry(key.clone()).or_insert_with(|| History::new(HISTORY)).push(r);
            }
            s.dom_prev.insert(key, (now, cur));
        }
        let running: HashSet<String> = s.pids.keys().map(|k| format!("nx:{k}")).chain(s.domains.iter().filter(|d| d.running).map(|d| format!("lv:{}", d.name))).collect();
        s.prev.retain(|k, _| running.contains(k));
        s.dom_prev.retain(|k, _| running.contains(k));
        s.rates.retain(|k, _| running.contains(k));
    });
    for id in stopped {
        let key = format!("nx:{id}");
        if st(|s| s.screens.get(&key).is_some_and(|x| x.closed())) {
            st(|s| s.screens.remove(&key));
        }
    }
    autostart_once();
    if root() == R_INVALID_ID {
        return;
    }
    render_bar();
    render_list();
    render_detail();
    update_plots();
}

fn tick() -> bool {
    let shown = visible() && !st(|s| s.avd_mode);
    let last = st(|s| s.last_refresh);
    let every = if shown { 2.0 } else { 10.0 };
    if last.is_none_or(|t| t.elapsed().as_secs_f64() >= every) && cur_host().is_some() {
        refresh(false);
    }
    if st(|s| s.jobs.iter().any(|j| {
        let g = j.1.lock();
        !g.done && g.error.is_none()
    })) {
        render_jobs();
    }
    if shown {
        render_display_bar();
    }
    true
}

// ---------- the VM shown ----------

fn selected_item() -> Option<Item> {
    st(|s| s.selected.clone()).and_then(|k| item(&k))
}

fn active_tab() -> i32 {
    unsafe { Rtab_view_get_active(w("vms.tabs")) }
}

fn set_tab(i: i32) {
    unsafe { Rtab_view_set_active(w("vms.tabs"), i) };
}

fn button(label: &str, action: &str, style: &str, tooltip: &str) -> String {
    let (cls, style) = if style == "danger" { (r#" Class="danger""#, "Flat") } else { ("", style) };
    format!(r#"<Button Text="{}" Style="{style}"{cls} Tooltip="{}" OnClicked="{}"/>"#, esc(label), esc(tooltip), esc(action))
}

fn render_detail() {
    if root() == R_INVALID_ID {
        return;
    }
    let it = selected_item();
    ui::visible(w("vms.empty"), it.is_none());
    ui::visible(w("vms.detail"), it.is_some());
    let Some(i) = it else {
        if let Some(d) = st(|s| s.display.clone()) {
            d.attach(None);
        }
        return;
    };
    let busy = st(|s| s.busy.get(&i.key).cloned());
    let tab = active_tab();
    let sig = format!("{}|{}|{}|{:?}|{}|{}|{:?}|{:?}", i.key, i.state, i.name, busy, tab, ui::app_is_dark(), i.def.as_ref().map(|d| d.to_json().to_string()), i.dom);
    let changed = st(|s| {
        let c = s.detail_sig != sig;
        s.detail_sig = sig;
        c
    });
    if !changed {
        return;
    }
    let color = state_color(i.running, i.paused, busy.is_some());
    ui::set_attr(w("vms.d.dot"), "Color", &color);
    ui::set_text(w("vms.d.name"), &i.name);
    ui::set_text(w("vms.d.state"), busy.as_deref().unwrap_or(&i.state));
    ui::set_attr(w("vms.d.state"), "Color", &color);
    ui::set_attr(w("vms.d.pill"), "Background", &format!("{color}26"));
    ui::set_attr(w("vms.d.pill"), "BorderColor", &format!("{color}66"));
    ui::set_text(w("vms.d.backend"), if i.kind == Kind::Nx { "QEMU · run by Neximus" } else { "libvirt" });
    let sub = match (&i.def, &i.dom) {
        (Some(d), _) => st(|s| s.pids.get(&d.id).map(|p| format!("pid {p}"))).unwrap_or_default(),
        (_, Some(d)) => d.uuid.clone(),
        _ => String::new(),
    };
    ui::set_text(w("vms.d.sub"), &sub);
    // the action buttons
    let a = w("vms.d.actions");
    ui::clear(a);
    let mut b: Vec<String> = Vec::new();
    if let Some(label) = &busy {
        // spins while the work runs (src/remote/lively.rs)
        b.push(format!(r#"<Button Name="vms.d.busy:{}" Text="{}" Enabled="false"/>"#, esc(&i.key), esc(label)));
    }
    if busy.is_none() {
        if !i.running {
            b.push(button("\u{f04b} Start", "vms.do:start", "Primary", "Start the VM"));
            if i.kind == Kind::Nx {
                b.push(button("Start paused", "vms.do:startpaused", "Flat", "Start with the CPUs stopped (connect the screen first, then Resume)"));
                b.push(button("\u{f0c5} Clone", "vms.do:clone", "Flat", "Copy the VM and its disks"));
            }
            b.push(button("\u{f1f8} Delete", "vms.do:delete", "danger", "Delete the VM"));
        } else if i.paused {
            b.push(button("\u{f04b} Resume", "vms.do:resume", "Primary", ""));
            b.push(button("\u{f01e} Reset", "vms.do:reset", "Flat", "Hard reset"));
            b.push(button("\u{f04d} Force stop", "vms.do:force", "danger", "Pull the plug"));
        } else {
            b.push(button("\u{f011} Shut down", "vms.do:shutdown", "Primary", "ACPI power button: the guest shuts down cleanly"));
            b.push(button("\u{f04c} Pause", "vms.do:pause", "Flat", "Stop the CPUs (the RAM stays)"));
            b.push(button("\u{f01e} Reset", "vms.do:reset", "Flat", "Hard reset"));
            b.push(button("\u{f04d} Force stop", "vms.do:force", "danger", "Pull the plug"));
            if i.kind == Kind::Lv {
                b.push(button("Reboot", "vms.do:reboot", "Flat", "Ask the guest to reboot"));
            }
        }
        if i.kind == Kind::Lv {
            let auto = i.dom.as_ref().is_some_and(|d| d.autostart);
            b.push(button(if auto { "Autostart: on" } else { "Autostart: off" }, if auto { "vms.do:autostart-off" } else { "vms.do:autostart-on" }, "Flat", "Start with the host (libvirt)"));
        }
    }
    for x in b {
        ui::add_xml(a, &x);
    }
    lively::apply_busy();
    match tab {
        0 => render_overview(&i),
        1 => show_display(&i),
        2 => show_console(),
        3 => render_storage(&i),
        4 => render_network(&i),
        5 => render_settings(&i),
        _ => {}
    }
}

/// What a tab needs to load when it is opened (a running VM's screen, disk sizes, snapshots, USB devices).
fn tab_opened() {
    let Some(i) = selected_item() else { return };
    match active_tab() {
        0 => {
            if i.kind == Kind::Nx && st(|s| s.disk_info.is_empty()) {
                load_disk_info();
            }
            update_plots();
        }
        1 => show_display(&i),
        2 => show_console(),
        3 => {
            load_disk_info();
            if st(|s| s.snaps_for != i.key) {
                load_snapshots();
            }
            if i.running && i.kind == Kind::Nx {
                load_usb();
            }
        }
        _ => {}
    }
}

fn chip(text: &str, tooltip: &str) -> String {
    format!(r#"<Border Class="chip" Padding="9,2" Tooltip="{}"><Label Text="{}" TextSize="12"/></Border>"#, esc(tooltip), esc(text))
}

fn render_overview(i: &Item) {
    let facts = w("vms.o.facts");
    ui::clear(facts);
    let caps = cur_caps();
    let mut note = String::new();
    let mut log = String::new();
    match (&i.def, &i.dom) {
        (Some(d), _) => {
            let mut c = vec![
                chip(&format!("{} · {}", d.arch, d.machine), "Architecture and machine type"),
                chip(&format!("{} vCPU", d.cpus), "Virtual CPUs"),
                chip(&gib(d.memory as u64), "Memory"),
                chip(&if d.firmware == "uefi" { format!("UEFI{}", if d.secure_boot { " · Secure Boot" } else { "" }) } else { "BIOS".into() }, "Firmware"),
            ];
            if d.tpm {
                c.push(chip("TPM 2.0", "swtpm"));
            }
            c.push(chip(
                &match d.network.as_str() {
                    "bridge" => format!("bridge {}", d.bridge),
                    "none" => "no network".into(),
                    _ => format!("NAT{}", d.port_forwards.iter().map(|f| format!(" · {}→{}", f.host_port, f.guest_port)).collect::<String>()),
                },
                "Network",
            ));
            for (n, disk) in d.disks.iter().enumerate() {
                let size = st(|s| s.disk_info.get(&disk.path).map(|x| vmcore::bytes(x.virtual_size as f64))).unwrap_or_default();
                c.push(chip(&format!("disk{n} {} {size}", disk.format), &disk.path));
            }
            if !d.cdrom.is_empty() {
                c.push(chip(&format!("ISO {}", d.cdrom.rsplit('/').next().unwrap_or("")), &d.cdrom));
            }
            if !d.shared_folders.is_empty() {
                c.push(chip(&format!("{} shared folder(s) · {}", d.shared_folders.len(), qemu::share_kind(&caps)), "Shared folders"));
            }
            if !d.seed.is_empty() {
                c.push(chip("cloud-init", &d.seed));
            }
            if d.autostart {
                c.push(chip("starts with Neximus", "Autostart"));
            }
            for x in c {
                ui::add_xml(facts, &x);
            }
            if let Some(port) = d.ssh_port() {
                note = format!(
                    "SSH: ssh -p {port} {}127.0.0.1{}",
                    if d.ssh_user.is_empty() { String::new() } else { format!("{}@", d.ssh_user) },
                    if d.host != LOCAL { format!(" (on {})", host_name(&d.host)) } else { String::new() }
                );
            }
            if !d.notes.is_empty() {
                note = if note.is_empty() { d.notes.clone() } else { format!("{note}\n{}", d.notes) };
            }
            if d.host == LOCAL && !i.running {
                let p = Paths::of(&Host::Local, &d.id);
                if let Ok(t) = crate::os::fs::read_to_string(p.log()) {
                    let tail: Vec<&str> = t.lines().rev().filter(|l| !l.trim().is_empty()).take(4).collect();
                    if !tail.is_empty() {
                        log = format!("Last lines of the QEMU log:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
                    }
                }
            }
        }
        (_, Some(d)) => {
            for x in [
                chip(&format!("{} vCPU", d.vcpus), "Virtual CPUs"),
                chip(&gib(d.memory_mib), "Memory"),
                chip(if d.persistent { "persistent" } else { "transient" }, "libvirt domain"),
                chip(if d.autostart { "autostart" } else { "no autostart" }, "Starts with the host"),
            ] {
                ui::add_xml(facts, &x);
            }
            note = format!("Managed by libvirt ({}): edit its hardware with virt-manager or virsh edit {}.", libvirt::URI, d.name);
        }
        _ => {}
    }
    ui::set_text(w("vms.o.note"), &note);
    ui::set_text(w("vms.o.log"), &log);
    render_badges(i);
    update_plots();
}

fn render_badges(i: &Item) {
    let b = w("vms.o.badges");
    ui::clear(b);
    if !i.running {
        return;
    }
    if let Some(r) = st(|s| s.rates.get(&i.key).copied()) {
        for x in [
            chip(&format!("CPU {:.0}% ({:.0}% of a host core)", r.cpu_pct_vm, r.cpu_pct), "CPU"),
            chip(&format!("RAM {}", gib(r.mem_mib as u64)), "Memory used by the VM on the host"),
            chip(&format!("disk ↓{} ↑{}", rate(r.disk_rd_bps), rate(r.disk_wr_bps)), "Disk read / write"),
            chip(&format!("net ↓{} ↑{}", rate(r.net_rx_bps), rate(r.net_tx_bps)), if i.kind == Kind::Nx { "Network in / out (≈: estimated from QEMU's I/O for user-mode NAT)" } else { "Network in / out" }),
        ] {
            ui::add_xml(b, &x);
        }
    }
}

fn update_plots() {
    if root() == R_INVALID_ID || active_tab() != 0 {
        return;
    }
    let Some(key) = st(|s| s.selected.clone()) else { return };
    let series = |which: &str| st(|s| s.hist.get(&key).map(|h| h.series(which)).unwrap_or_default());
    let cpu = series("cpu");
    let mem = series("mem");
    let n = cpu.len();
    let xs: Vec<f64> = (0..n).map(|k| -2.0 * (n - 1 - k) as f64).collect();
    let mb = |v: Vec<f64>| v.into_iter().map(|x| x / 1_000_000.0).collect::<Vec<f64>>();
    let span = -2.0 * (HISTORY as f64 - 1.0);
    unsafe {
        let p = w("vms.o.cpu");
        Rplot_set_series_data(p, 0, xs.as_ptr(), cpu.as_ptr(), n as i32);
        Rplot_set_series_data(p, 1, xs.as_ptr(), mem.as_ptr(), mem.len().min(n) as i32);
        Rplot_set_axis_range(p, R_PLOT_X, span, 0.0);
        Rplot_set_axis_range(p, R_PLOT_Y, 0.0, 100.0);
        let top = mem.iter().cloned().fold(0.0f64, f64::max).max(256.0) * 1.15;
        Rplot_set_axis_range(p, R_PLOT_Y2, 0.0, top);
        let io = w("vms.o.io");
        let mut top = 0.1f64;
        for (k, which) in ["disk_rd", "disk_wr", "net_rx", "net_tx"].iter().enumerate() {
            let v = mb(series(which));
            top = top.max(v.iter().cloned().fold(0.0, f64::max));
            Rplot_set_series_data(io, k as i32, xs.as_ptr(), v.as_ptr(), v.len().min(n) as i32);
        }
        Rplot_set_axis_range(io, R_PLOT_X, span, 0.0);
        Rplot_set_axis_range(io, R_PLOT_Y, 0.0, top * 1.15);
    }
    if let Some(i) = selected_item() {
        render_badges(&i);
    }
}

// ---------- operations ----------

// UI-thread closures parked while a thread works (they are not Send, so they cannot cross to it).
thread_local! {
    static PARKED: RefCell<HashMap<u64, Box<dyn std::any::Any>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

type DoneFn<T> = Box<dyn FnOnce(Result<T, String>)>;

/// Runs blocking work for a VM in a thread, the VM marked busy meanwhile; `done` gets the result on the UI thread.
fn busy<T: Send + 'static>(key: &str, label: &str, work: impl FnOnce(Host, Caps) -> Result<T, String> + Send + 'static, done: impl FnOnce(Result<T, String>) + 'static) {
    let Some(h) = cur_host() else {
        toast_error("Not connected to this host.");
        return;
    };
    if st(|s| s.busy.contains_key(key)) {
        toast("Already busy with this VM.");
        return;
    }
    let caps = cur_caps();
    st(|s| s.busy.insert(key.to_string(), label.to_string()));
    let (tg, db) = (format!("vms.tg:{key}"), format!("vms.d.busy:{key}"));
    lively::busy_named(&tg, "", render_list);
    let mut chars = label.chars();
    let working: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    lively::busy_named(&db, &working, || {});
    render_list();
    render_detail();
    let token = NEXT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    let boxed: DoneFn<T> = Box::new(done);
    PARKED.with(|p| p.borrow_mut().insert(token, Box::new(boxed)));
    let key = key.to_string();
    spawn(move || {
        let r = work(h, caps);
        rt::post(move || {
            st(|s| s.busy.remove(&key));
            lively::busy_done(&tg, r.is_ok());
            lively::busy_done(&db, r.is_ok());
            let f = PARKED.with(|p| p.borrow_mut().remove(&token)).and_then(|b| b.downcast::<DoneFn<T>>().ok());
            if let Some(f) = f {
                (*f)(r);
            }
            refresh(true);
            render();
        });
    });
}

fn report(r: Result<String, String>) {
    match r {
        Ok(t) if !t.is_empty() => toast(&t),
        Ok(_) => {}
        Err(e) => toast_error(&e),
    }
}

fn vm_op(op: &str, key: &str) {
    let Some(i) = item(key) else { return };
    if matches!(op, "start" | "startpaused") {
        sort::touch_setting(SORT_KEY, &used_key(&st(|s| s.host_id.clone()), key));
    }
    match op {
        "menu" => {
            vm_menu(&i);
            return;
        }
        "display" => {
            select_quiet(key);
            set_tab(1);
            st(|s| s.detail_sig.clear());
            render_detail();
            return;
        }
        "console" => {
            select_quiet(key);
            set_tab(2);
            st(|s| s.detail_sig.clear());
            render_detail();
            if !st(|s| s.consoles.contains_key(key)) && i.running && i.kind == Kind::Nx {
                open_serial(key);
            }
            return;
        }
        _ => {}
    }
    match i.kind {
        Kind::Nx => nx_op(op, &i),
        Kind::Lv => lv_op(op, &i),
    }
}

fn vm_menu(i: &Item) {
    let k = esc(&i.key);
    let mut items: Vec<(&str, String)> = Vec::new();
    if i.running {
        if i.paused {
            items.push(("Resume", format!("vms.do:resume|{k}")));
        } else {
            items.push(("Shut down", format!("vms.do:shutdown|{k}")));
            items.push(("Pause", format!("vms.do:pause|{k}")));
        }
        items.push(("Reset", format!("vms.do:reset|{k}")));
        items.push(("Force stop", format!("vms.do:force|{k}")));
    } else {
        items.push(("Start", format!("vms.do:start|{k}")));
        if i.kind == Kind::Nx {
            items.push(("Start paused", format!("vms.do:startpaused|{k}")));
            items.push(("Clone", format!("vms.do:clone|{k}")));
        }
    }
    items.push(("-", String::new()));
    items.push(("Screen", format!("vms.do:display|{k}")));
    items.push(("Console", format!("vms.do:console|{k}")));
    if i.kind == Kind::Nx {
        items.push(("Rename…", format!("vms.do:rename|{k}")));
    }
    items.push(("-", String::new()));
    items.push(("Delete…", if i.running { String::new() } else { format!("vms.do:delete|{k}") }));
    let (mut x, mut y) = (0.0f32, 0.0f32);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    ui::context_menu(app::window(), x, y, &items);
}

fn nx_op(op: &str, i: &Item) {
    let Some(def) = i.def.clone() else { return };
    let key = i.key.clone();
    let id = def.id.clone();
    match op {
        "start" | "startpaused" => {
            let paused = op == "startpaused";
            let d = def.clone();
            let name = def.name.clone();
            let k = key.clone();
            busy(&key, "starting…", move |h, caps| qemu::start_opts(&h, &d, &caps, None, paused), move |r| match r {
                Ok(notes) => {
                    if !notes.is_empty() {
                        toast(&notes.join(" "));
                    }
                    st(|s| s.screen_tries.remove(&k));
                    if active_tab() == 1 && st(|s| s.selected.as_deref() == Some(k.as_str())) {
                        rt::later(0.6, move || open_screen(&k, false));
                    }
                }
                Err(e) => toast_error(&format!("{name} did not start: {e}")),
            });
        }
        "shutdown" => busy(&key, "shutting down…", move |h, _| qemu::powerdown(&h, &id).map(|_| "Asked the guest to shut down (ACPI). If it does not, use Force stop.".to_string()), report),
        "pause" => busy(&key, "pausing…", move |h, _| qemu::simple(&h, &id, "stop").map(|_| String::new()), report),
        "resume" => busy(&key, "resuming…", move |h, _| qemu::simple(&h, &id, "cont").map(|_| String::new()), report),
        "reset" => {
            if ui::confirm(app::window(), "Reset", &format!("Hard reset {}? What the guest did not save is lost.", def.name)) {
                busy(&key, "resetting…", move |h, _| qemu::simple(&h, &id, "system_reset").map(|_| String::new()), report);
            }
        }
        "force" => {
            if ui::confirm(app::window(), "Force stop", &format!("Pull the plug of {}? What the guest did not save is lost.", def.name)) {
                busy(&key, "stopping…", move |h, _| qemu::force_stop(&h, &id).map(|_| String::new()), report);
            }
        }
        "clone" => clone_vm(&def),
        "delete" => delete_vm(i),
        "rename" if w(&format!("vms.vname:{key}")) != R_INVALID_ID => rename_inline(&key),
        "rename" => {
            if let Some(n) = crate::views::prompt("Rename", "The new name of the VM", &def.name) {
                let n = n.trim().to_string();
                if !n.is_empty() {
                    let mut d = def;
                    d.name = n;
                    save_def(&d);
                    render();
                }
            }
        }
        _ => {}
    }
}

fn lv_op(op: &str, i: &Item) {
    let name = i.name.clone();
    let key = i.key.clone();
    let act = match op {
        "start" | "shutdown" | "reboot" | "autostart-on" | "autostart-off" => op.to_string(),
        "pause" => "suspend".into(),
        "resume" => "resume".into(),
        "reset" => {
            if !ui::confirm(app::window(), "Reset", &format!("Hard reset {name}?")) {
                return;
            }
            "reset".into()
        }
        "force" => {
            if !ui::confirm(app::window(), "Force stop", &format!("Pull the plug of {name} (virsh destroy)?")) {
                return;
            }
            "destroy".into()
        }
        "delete" => {
            delete_vm(i);
            return;
        }
        _ => return,
    };
    let label = format!("{act}…");
    busy(&key, &label, move |h, _| libvirt::action(&h, &name, &act).map(|_| String::new()), report);
}

/// A free host port for a forward, from `start` up: not used by another VM, and not taken on this machine.
fn free_port(start: u16, taken_extra: &[u16]) -> u16 {
    let used: HashSet<u16> = all_defs().into_iter().flat_map(|d| d.port_forwards.into_iter().map(|f| f.host_port)).chain(taken_extra.iter().copied()).collect();
    let local = !host_is_remote();
    (start..u16::MAX).find(|p| !used.contains(p) && (!local || std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())).unwrap_or(start)
}

fn clone_vm(def: &VmDef) {
    let taken: Vec<String> = defs_of(&def.host).into_iter().map(|d| d.name).collect();
    let Some(name) = crate::views::prompt("Clone", "The name of the copy (its disks are copied; reflinks on Btrfs or XFS make that instant)", &qemu::copy_name(&def.name, &taken)) else { return };
    let mut new = def.clone();
    new.id = crate::agents::uuid();
    new.name = name.trim().to_string();
    new.mac = String::new();
    new.seed = String::new();
    new.autostart = false;
    new.created_at = crate::agents::chrono_now();
    let mut extra = Vec::new();
    for f in new.port_forwards.iter_mut() {
        f.host_port = free_port(f.host_port, &extra);
        extra.push(f.host_port);
    }
    let src = def.clone();
    let key = format!("nx:{}", def.id);
    busy(
        &key,
        "cloning…",
        move |h, _| {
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
            Ok(new)
        },
        |r| match r {
            Ok(d) => {
                save_def(&d);
                toast(&format!("{} is ready", d.name));
                select(&format!("nx:{}", d.id));
            }
            Err(e) => toast_error(&e),
        },
    );
}

fn delete_vm(i: &Item) {
    if i.running {
        toast_error("Stop the VM first.");
        return;
    }
    let Ok(xml) = crate::os::fs::read_to_string(crate::ui_dir().join("vms-delete.xml")) else { return };
    let content = widget_from_xml(&xml);
    ui::set_text(find(content, "vms.x.title"), &format!("Delete {}?", i.name));
    let disks = match &i.def {
        Some(d) => {
            ui::set_text(find(content, "vms.x.text"), "The VM, its UEFI variables, TPM state and logs are removed. Its disk images too, unless you keep them.");
            d.disks.iter().map(|x| short_path(&x.path)).collect::<Vec<_>>().join("\n")
        }
        None => {
            ui::set_text(find(content, "vms.x.text"), "The libvirt domain is undefined (virsh undefine). Without “Keep”, its storage volumes are removed too.");
            String::new()
        }
    };
    ui::set_text(find(content, "vms.x.disks"), &disks);
    let ok = crate::views::run_dialog_widget(content) == 1;
    let keep = checked(find(content, "vms.x.keep"));
    if !ok {
        return;
    }
    let key = i.key.clone();
    match (&i.def, &i.dom) {
        (Some(d), _) => {
            let d = d.clone();
            let k2 = key.clone();
            busy(
                &k2,
                "deleting…",
                move |h, _| delete_files(&h, &d, keep).map(|_| d.id.clone()),
                move |r| match r {
                    Ok(id) => {
                        forget_deleted(&id, keep);
                        st(|s| {
                            s.selected = None;
                            s.hist.remove(&key);
                            s.list_sig.clear();
                        });
                        toast(if keep { "Deleted; the disk images are kept" } else { "Deleted" });
                    }
                    Err(e) => toast_error(&e),
                },
            );
        }
        (_, Some(d)) => {
            let name = d.name.clone();
            st(|s| s.selected = None);
            busy(&key, "deleting…", move |h, _| libvirt::action(&h, &name, if keep { "undefine" } else { "undefine-storage" }).map(|_| "Undefined".to_string()), report);
        }
        _ => {}
    }
}

/// The files of a VM run by Neximus, as Delete removes them: everything, or all but its disk images (`keep`).
fn delete_files(h: &Host, d: &VmDef, keep: bool) -> Result<(), String> {
    let p = Paths::of(h, &d.id);
    if keep {
        for f in [p.vars(), p.vars_raw(), p.log(), p.serial_log(), p.seed(), format!("{}/swtpm.log", p.dir), format!("{}/known_hosts", p.dir)] {
            h.remove(&f);
        }
        let _ = h.remove_all(&p.tpm_state());
        let _ = h.remove_all(&format!("{}/seed", p.dir));
    } else {
        for disk in &d.disks {
            h.remove(&disk.path);
        }
        h.remove_all(&p.dir)?;
    }
    let _ = h.remove_all(&p.run);
    Ok(())
}

/// After its files: the VM leaves the store (UI thread).
fn forget_deleted(id: &str, keep: bool) {
    app::with(|a| a.store.delete(COLLECTION, id));
    // (the folder holds the disk images of a local VM: it stays when they are kept)
    if !keep {
        let _ = crate::os::fs::remove_dir_all(Paths::of(&Host::Local, id).dir);
    }
}

// ---------- bulk: Start / Shut down / Delete the selected VMs ----------

const BULK: &str = "vms.list";

fn register_bulk() {
    let start = Action::new("start", "Start")
        .verb("Starting")
        .applies(|k, _| match item(k) {
            None => Err("gone".into()),
            Some(i) if i.paused => Err("paused: use Resume".into()),
            Some(i) if i.running => Err("already running".into()),
            _ => Ok(()),
        })
        .detail(|k, _| item(k).map(|i| if i.kind == Kind::Nx { "QEMU".to_string() } else { "libvirt".to_string() }))
        .run(|_| vm_worker(|h, caps, i, _| match (&i.def, i.kind) {
            (Some(d), Kind::Nx) => qemu::start_opts(h, d, caps, None, false).map(|notes| notes.join(" ")),
            _ => libvirt::action(h, &i.name, "start").map(|_| String::new()),
        }));
    let stop = Action::new("stop", "Shut down")
        .verb("Shutting down")
        .option("force", "Force stop: pull the plug (what the guests did not save is lost)", false, "Without it, the guests are asked to shut down (ACPI)")
        .applies(|k, o| match item(k) {
            None => Err("gone".into()),
            Some(i) if !i.running && !i.paused => Err("not running".into()),
            Some(i) if i.paused && !on(o, "force") => Err("paused: it cannot shut down (tick Force stop)".into()),
            _ => Ok(()),
        })
        .warn(|_, o| on(o, "force").then(|| "pulled: unsaved work in the guest is lost".to_string()))
        .run(|_| {
            vm_worker(|h, _, i, o| {
                let force = on(o, "force");
                match (&i.def, i.kind) {
                    (Some(d), Kind::Nx) if force => qemu::force_stop(h, &d.id).map(|_| "Stopped".to_string()),
                    (Some(d), Kind::Nx) => qemu::powerdown(h, &d.id).map(|_| "Asked to shut down (ACPI)".to_string()),
                    _ => libvirt::action(h, &i.name, if force { "destroy" } else { "shutdown" }).map(|_| String::new()),
                }
            })
        });
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The VMs, their UEFI variables, TPM state and logs are removed; libvirt domains are undefined.")
        .option("keep", "Keep the disk images (libvirt: its storage volumes)", true, "As the single Delete: untick to delete the disks too")
        .applies(|k, _| match item(k) {
            None => Err("gone".into()),
            Some(i) if i.running || i.paused => Err("running: shut it down first".into()),
            _ => Ok(()),
        })
        .warn(|k, o| {
            let i = item(k)?;
            if on(o, "keep") {
                return None;
            }
            match &i.def {
                Some(d) if !d.disks.is_empty() => Some(format!("its disk image{} go{} too: {}", if d.disks.len() > 1 { "s" } else { "" }, if d.disks.len() > 1 { "" } else { "es" }, d.disks.iter().map(|x| short_path(&x.path)).collect::<Vec<_>>().join(", "))),
                Some(_) => None,
                None => Some("its storage volumes are removed too (virsh undefine --remove-all-storage)".into()),
            }
        })
        .detail(|k, _| item(k).and_then(|i| i.def.map(|d| format!("{} disk{}", d.disks.len(), if d.disks.len() == 1 { "" } else { "s" }))))
        .run(|_| {
            vm_worker(|h, _, i, o| {
                let keep = on(o, "keep");
                match (&i.def, i.kind) {
                    (Some(d), Kind::Nx) => {
                        delete_files(h, d, keep)?;
                        let id = d.id.clone();
                        rt::post(move || forget_deleted(&id, keep));
                        Ok(if keep { "Deleted; the disk images are kept".into() } else { "Deleted".into() })
                    }
                    _ => libvirt::action(h, &i.name, if keep { "undefine" } else { "undefine-storage" }).map(|_| "Undefined".to_string()),
                }
            })
        });
    bulk::register(
        BULK,
        List::new("VM", "VMs")
            .action(start)
            .action(stop)
            .action(delete)
            .redraw(|| {
                st(|s| s.list_sig.clear());
                render_list();
            })
            .done(|_| {
                st(|s| {
                    // a deleted VM was shown: the detail goes back to none
                    if s.selected.as_ref().is_some_and(|k| !items_keys_of(&s.host_id).contains(k) && k.starts_with("nx:")) {
                        s.selected = None;
                    }
                    s.list_sig.clear();
                    s.detail_sig.clear();
                });
                refresh(true);
                render();
            }),
    );
}

/// The ids of the VMs of Neximus on a host (what the store has now).
fn items_keys_of(host_id: &str) -> Vec<String> {
    defs_of(host_id).into_iter().map(|d| format!("nx:{}", d.id)).collect()
}

/// The worker of a run: the host and its tools are taken on the UI thread, with the VMs as the list has them.
fn vm_worker(f: impl Fn(&Host, &Caps, &Item, &bulk::Opts) -> Result<String, String> + Send + 'static) -> Result<Worker, String> {
    let h = cur_host().ok_or("Not connected to this host.")?;
    let caps = cur_caps();
    let list: HashMap<String, Item> = items().into_iter().map(|i| (i.key.clone(), i)).collect();
    Ok(Box::new(move |k: &str, o: &bulk::Opts| {
        let i = list.get(k).ok_or("gone: refresh")?;
        f(&h, &caps, i, o)
    }))
}

// ---------- the screen ----------

fn selected_screen() -> Option<Arc<Vnc>> {
    let key = st(|s| s.selected.clone())?;
    st(|s| s.screens.get(&key).cloned()).filter(|s| !s.closed())
}

/// Connects the screen of a running VM (in a thread). `manual`: the user asked (errors are shown).
fn open_screen(key: &str, manual: bool) {
    open_screen_with(key, manual, None);
}

fn open_screen_with(key: &str, manual: bool, password: Option<String>) {
    let Some(i) = item(key) else { return };
    if !i.running {
        if manual {
            toast_error("Start the VM first.");
        }
        return;
    }
    if i.def.as_ref().is_some_and(|d| d.display == "none") {
        if manual {
            toast_error("This VM has no display (Settings › Display): use its serial console.");
        }
        return;
    }
    let recent = st(|s| s.screen_tries.get(key).is_some_and(|t| t.elapsed() < Duration::from_secs(4)));
    if recent && !manual {
        return;
    }
    st(|s| s.screen_tries.insert(key.to_string(), Instant::now()));
    let Some(h) = cur_host() else { return };
    let key = key.to_string();
    spawn(move || {
        let stream = match (&i.def, &i.dom) {
            (Some(d), _) => h.connect_unix(&Paths::of(&h, &d.id).vnc()),
            (_, Some(d)) => libvirt::display(&h, &d.name).and_then(|(addr, port)| h.connect_tcp(&addr, port)),
            _ => Err("no VM".into()),
        };
        rt::post(move || match stream {
            Ok(s) => {
                let opts = VncOptions { password, encodings: screen_encodings(&h), ..VncOptions::default() };
                let screen = display::connect(s, &opts);
                if let Some(old) = st(|s| s.screens.insert(key.clone(), screen)) {
                    old.close();
                }
                attach_screens(&key);
            }
            Err(e) => {
                if manual {
                    toast_error(&format!("The screen is not reachable: {e}"));
                }
                if let Some(d) = st(|s| s.display.clone()) {
                    d.set_message(&format!("The screen is not reachable: {e}"));
                }
            }
        });
    });
}

/// The picture encodings for a VM's screen: Raw on this machine (a local socket: no CPU spent compressing),
/// Tight / ZRLE through SSH.
fn screen_encodings(h: &Host) -> Vec<i32> {
    use vmcore::rfb::{ENC_COPYRECT, ENC_RAW};
    if h.is_local() {
        vec![ENC_RAW, ENC_COPYRECT]
    } else {
        Vec::new()
    }
}

/// The screen shown changed state: a password is asked when the server wants one.
fn screen_state_changed() {
    let Some(key) = st(|s| s.selected.clone()) else { return };
    if let Some(s) = st(|s| s.screens.get(&key).cloned()) {
        if let ConnState::Closed(why) = s.state.lock().clone() {
            if why.contains("asks for a password") || why.contains("Wrong VNC password") {
                let key = key.to_string();
                later(move || {
                    if let Some(pw) = crate::views::prompt_password("VNC password", "The screen of this VM asks for a password.") {
                        st(|s| s.screen_tries.remove(&key));
                        open_screen_with(&key, true, Some(pw));
                    }
                });
            }
        }
    }
    render_display_bar();
}

fn close_screen(key: &str) {
    if let Some(s) = st(|s| s.screens.remove(key)) {
        s.close();
    }
    attach_screens(key);
}

/// Shows the screen of `key` in the display tab (when it is the VM shown) and in its popped-out window.
fn attach_screens(key: &str) {
    let screen = st(|s| s.screens.get(key).cloned());
    if st(|s| s.selected.as_deref() == Some(key)) {
        if let Some(d) = st(|s| s.display.clone()) {
            d.attach(screen.clone());
        }
    }
    if let Some((_, d)) = st(|s| s.popouts.get(key).cloned()) {
        d.attach(screen);
    }
    render_display_bar();
}

fn show_display(i: &Item) {
    let Some(d) = st(|s| s.display.clone()) else { return };
    let screen = st(|s| s.screens.get(&i.key).cloned());
    d.set_message(if i.running { "Connecting to the display…" } else { "The VM is not running." });
    d.attach(screen.clone());
    if i.running && screen.as_ref().is_none_or(|s| s.closed()) {
        open_screen(&i.key, false);
    }
    render_display_bar();
}

fn render_display_bar() {
    if root() == R_INVALID_ID {
        return;
    }
    let Some(key) = st(|s| s.selected.clone()) else { return };
    let screen = st(|s| s.screens.get(&key).cloned());
    let on = screen.as_ref().is_some_and(|s| !s.closed());
    let b = w("vms.v.connect");
    ui::set_text(b, if on { "\u{f127} Disconnect" } else { "\u{f26c} Connect" });
    ui::set_attr(b, "Style", if on { "Default" } else { "Primary" });
    let info = match &screen {
        Some(s) if on => {
            let (fw, fh, name) = s.size();
            let lat = s.latency_ms().map(|l| format!(" · {l} ms")).unwrap_or_default();
            format!("{fw}×{fh}{}{}{lat}", if name.is_empty() { String::new() } else { format!(" · {name}") }, if s.ext_keys.load(std::sync::atomic::Ordering::Relaxed) { " · scancodes" } else { "" })
        }
        Some(s) => match s.state.lock().clone() {
            ConnState::Closed(why) => why,
            _ => "connecting…".into(),
        },
        None => String::new(),
    };
    ui::set_text(w("vms.v.info"), &info);
}

fn apply_focus_mode(on: bool) {
    ui::visible(w("vms.side"), !on && !st(|s| s.narrow && s.detail_open));
    let first = unsafe { Rwidget_get_child(root(), 0) };
    if first != R_INVALID_ID {
        ui::visible(first, !on);
    }
    ui::visible(w("vms.d.actions"), !on);
    ui::set_text(w("vms.v.focus"), if on { "\u{f0b2} Leave focus" } else { "\u{f0b2} Focus" });
    apply_stack();
}

unsafe extern "C" fn popout_closed(window: Rid, _d: *mut c_void) -> i32 {
    let key = st(|s| s.popouts.iter().find(|(_, v)| v.0 == window).map(|(k, _)| k.clone()));
    if let Some(k) = key {
        st(|s| s.popouts.remove(&k));
    }
    1
}

fn pop_out(key: &str) {
    if let Some((win, _)) = st(|s| s.popouts.get(key).cloned()) {
        unsafe { Rwindow_focus(win) };
        return;
    }
    let Some(i) = item(key) else { return };
    let k = esc(key);
    let xml = format!(
        r#"<Window Title="{name} — Neximus" Width="1100" Height="760" MinWidth="380" MinHeight="300">
  <VBox Spacing="0">
    <WrapBox Spacing="6" Slot.Padding="10,6">
      <Label Text="{name}" TextSize="15" Slot.VAlign="Center"/>
      <Button Text="Ctrl+Alt+Del" Style="Flat" OnClicked="vms.pop:cad|{k}"/>
      <Button Text="&#xf065; Fit / 1:1" Style="Flat" OnClicked="vms.pop:fit|{k}"/>
      <Button Text="&#xf11c; Type clipboard" Style="Flat" OnClicked="vms.pop:type|{k}"/>
      <Button Text="&#xf31e; Maximize" Style="Flat" OnClicked="vms.pop:max|{k}"/>
    </WrapBox>
    <Custom Name="vms.pop.display" Clip="true" Slot.Fill="1"/>
  </VBox>
</Window>"#,
        name = esc(&i.name),
    );
    let win = window_from_xml(&xml);
    let d = VncView::on_widget(find(win, "vms.pop.display"), &VncOptions::default());
    d.set_message(if i.running { "Connecting to the display…" } else { "The VM is not running." });
    unsafe { Rwindow_set_close_callback(win, Some(popout_closed), std::ptr::null_mut()) };
    st(|s| s.popouts.insert(key.to_string(), (win, d.clone())));
    let screen = st(|s| s.screens.get(key).cloned());
    d.attach(screen.clone());
    d.focus();
    if screen.is_none_or(|s| s.closed()) {
        open_screen(key, true);
    }
}

// ---------- console ----------

fn show_console() {
    if root() == R_INVALID_ID {
        return;
    }
    let key = st(|s| s.selected.clone()).unwrap_or_default();
    let c = st(|s| s.consoles.get(&key).cloned());
    if let Some(t) = st(|s| s.term.clone()) {
        let want = c.as_ref().map(|x| x.1.clone());
        let same = match (&t.session(), &want) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            t.attach(want);
        }
    }
    ui::visible(w("vms.term.empty"), c.is_none());
    let info = match &c {
        Some((kind, s)) => format!("{} · {}", kind, if s.is_live() { "connected" } else { "closed" }),
        None => String::new(),
    };
    ui::set_text(w("vms.c.info"), &info);
    let it = item(&key);
    enable(w("vms.c.serial"), it.as_ref().is_some_and(|i| i.kind == Kind::Nx));
    enable(w("vms.c.ssh"), it.as_ref().and_then(|i| i.def.as_ref()).and_then(|d| d.ssh_port()).is_some());
}

fn open_session(key: &str, kind: &str, launch: Launch) {
    match Session::spawn(launch, 120, 32) {
        Ok(s) => {
            if let Some((_, old)) = st(|x| x.consoles.insert(key.to_string(), (kind.to_string(), s))) {
                old.stop();
            }
            select_quiet(key);
            if active_tab() != 2 {
                set_tab(2);
            }
            show_console();
            if let Some(t) = st(|s| s.term.clone()) {
                t.focus();
            }
        }
        Err(e) => toast_error(&e),
    }
}

fn open_serial(key: &str) {
    let Some(i) = item(key) else { return };
    let Some(d) = i.def.clone() else {
        toast_error("libvirt VMs: use virsh console NAME in a terminal.");
        return;
    };
    if !i.running {
        toast_error("Start the VM first.");
        return;
    }
    let Some(h) = cur_host() else { return };
    let p = Paths::of(&h, &d.id);
    match serial::console_launch(&h, &d.id, &d.name, &p.serial(), &p.serial_log()) {
        Ok(l) => open_session(key, "serial console", l),
        Err(e) => toast_error(&e),
    }
}

/// SSH into the guest through its forwarded port.
fn open_ssh(key: &str) {
    let Some(i) = item(key) else { return };
    let Some(mut d) = i.def.clone() else {
        toast_error("SSH works with the VMs run by Neximus (a port forward to the guest's port 22).");
        return;
    };
    let Some(port) = d.ssh_port() else {
        toast_error("Add a port forward to the guest's port 22 first (Network tab).");
        return;
    };
    if !i.running {
        toast_error("Start the VM first.");
        return;
    }
    if d.ssh_user.is_empty() {
        let Some(u) = crate::views::prompt("SSH user", "The user to log in as in the guest", &crate::sudo::user()) else { return };
        d.ssh_user = u.trim().to_string();
        save_def(&d);
    }
    let Some(h) = cur_host() else { return };
    let local_dir = Paths::of(&Host::Local, &d.id).dir;
    let _ = crate::os::fs::create_dir_all(&local_dir);
    let banner = format!("ssh -p {port} {}@127.0.0.1 ({})\r\n", d.ssh_user, d.name);
    match serial::ssh_launch(&h, port, &d.ssh_user, &format!("{local_dir}/known_hosts"), None, &banner) {
        Ok(l) => open_session(key, "SSH", l),
        Err(e) => toast_error(&e),
    }
}

// ---------- storage ----------

fn need_nx() -> Option<(Item, VmDef)> {
    let i = selected_item()?;
    match i.def.clone() {
        Some(d) => Some((i, d)),
        None => {
            toast_error("This is a libvirt VM: change its hardware with virt-manager or virsh.");
            None
        }
    }
}

fn load_disk_info() {
    let Some(i) = selected_item() else { return };
    let Some(d) = i.def.clone() else { return };
    let Some(h) = cur_host() else { return };
    let caps = cur_caps();
    spawn(move || {
        let infos: Vec<(String, img::ImgInfo)> = d.disks.iter().filter_map(|x| img::info(&h, &caps, &x.path).ok().map(|i| (x.path.clone(), i))).collect();
        rt::post(move || {
            st(|s| {
                for (p, i) in infos {
                    s.disk_info.insert(p, i);
                }
                s.detail_sig.clear();
            });
            render_detail();
        });
    });
}

fn render_storage(i: &Item) {
    let disks = w("vms.s.disks");
    ui::clear(disks);
    if let Some(d) = &i.def {
        if d.disks.is_empty() {
            ui::add_xml(disks, r#"<Label Class="muted" Text="No disk: the VM boots from its ISO only."/>"#);
        }
        for (n, disk) in d.disks.iter().enumerate() {
            let info = st(|s| s.disk_info.get(&disk.path).cloned());
            let size = info
                .as_ref()
                .map(|x| format!("{} virtual · {} used{}", vmcore::bytes(x.virtual_size as f64), vmcore::bytes(x.actual_size as f64), if x.backing.is_empty() { String::new() } else { format!(" · on {}", x.backing.rsplit('/').next().unwrap_or("")) }))
                .unwrap_or_else(|| "…".into());
            ui::add_xml(
                disks,
                &format!(
                    r#"<Border Class="card" Padding="10,8"><VBox Spacing="4">
  <WrapBox Spacing="8"><Label Text="disk{n}" TextSize="14" Slot.VAlign="Center"/><Label Class="dim" Text="{fmt} · {bus}" Slot.VAlign="Center"/><Label Class="mono" Text="{size}" Slot.VAlign="Center"/></WrapBox>
  <Label Class="mono" Text="{path}" Tooltip="{full}" Clip="true"/>
  <WrapBox Spacing="4">
    <Button Text="&#xf065; Grow…" Style="Flat" OnClicked="vms.s.disk:resize|{n}"/>
    <Button Text="Convert…" Style="Flat" Tooltip="qcow2 ↔ raw (the VM stopped)" OnClicked="vms.s.disk:convert|{n}"/>
    <Button Text="Detach" Style="Flat" Class="danger" Tooltip="Remove from the VM (the file stays)" OnClicked="vms.s.disk:detach|{n}"/>
  </WrapBox>
</VBox></Border>"#,
                    fmt = esc(&disk.format),
                    bus = esc(&disk.bus),
                    size = esc(&size),
                    path = esc(&short_path(&disk.path)),
                    full = esc(&disk.path),
                ),
            );
        }
        ui::set_text(w("vms.s.iso"), if d.cdrom.is_empty() { "empty" } else { &d.cdrom });
    } else {
        ui::add_xml(disks, r#"<Label Class="muted" Wrap="true" Text="The disks of a libvirt VM are managed by libvirt (virt-manager, virsh vol-*)."/>"#);
        ui::set_text(w("vms.s.iso"), "");
    }
    // snapshots
    let note = st(|s| s.snap_note.clone());
    ui::set_text(w("vms.s.snapnote"), &note);
    let list = w("vms.s.snaplist");
    ui::clear(list);
    let snaps = st(|s| if s.snaps_for == i.key { s.snaps.clone() } else { Vec::new() });
    for sn in snaps {
        let n = esc(&sn.name);
        let revert = if i.kind == Kind::Nx && !i.running && sn.full {
            format!(r#"<Button Text="&#xf04b; Start from it" Style="Flat" Tooltip="Start the VM in the state of this snapshot (RAM included)" OnClicked="vms.s.snapop:startfrom|{n}"/>"#)
        } else {
            format!(r#"<Button Text="&#xf0e2; Revert" Style="Flat" OnClicked="vms.s.snapop:revert|{n}"/>"#)
        };
        let meta = format!("{}{}{}{}", sn.date, if sn.size.is_empty() { String::new() } else { format!(" · {}", sn.size) }, if sn.full { " · with RAM" } else { " · disks only" }, if sn.current { " · current" } else { "" });
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10,6"><WrapBox Spacing="8"><Label Text="{n}" TextSize="13" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Slot.VAlign="Center"/>{revert}<Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Delete the snapshot" OnClicked="vms.s.snapop:delete|{n}"/></WrapBox></Border>"#,
                esc(&meta)
            ),
        );
    }
    // USB
    let usbnote = w("vms.s.usbnote");
    let ulist = w("vms.s.usblist");
    ui::clear(ulist);
    if i.kind != Kind::Nx {
        ui::set_text(usbnote, "USB passthrough of libvirt VMs: virt-manager › Add Hardware › USB Host Device.");
        return;
    }
    if !i.running {
        ui::set_text(usbnote, "Start the VM to give it a USB device of the host.");
        return;
    }
    let (devs, attached) = st(|s| (s.usb.clone(), s.usb_attached.clone()));
    ui::set_text(usbnote, if devs.is_empty() { "No USB device found (hubs are not listed)." } else { "A device given to the VM leaves the host until it is detached or the VM stops. QEMU needs read and write access to it." });
    for dv in devs {
        let on = attached.contains(&qemu::usb_dev_id(dv.vendor, dv.product));
        let id = esc(&dv.id());
        let btn = if on { format!(r#"<Button Text="Detach" Style="Flat" Class="danger" OnClicked="vms.s.usbop:detach|{id}"/>"#) } else { format!(r#"<Button Text="Give to the VM" Style="Flat" OnClicked="vms.s.usbop:attach|{id}"/>"#) };
        ui::add_xml(
            ulist,
            &format!(r#"<Border Class="card" Padding="10,6"><WrapBox Spacing="8"><Label Text="{}" Slot.VAlign="Center"/><Label Class="mono" Text="{id} · bus {} dev {}" Slot.VAlign="Center"/>{btn}</WrapBox></Border>"#, esc(&dv.name), dv.bus, dv.dev),
        );
    }
}

fn ask_size(title: &str, detail: &str, value: &str) -> Option<u64> {
    let t = crate::views::prompt(title, detail, value)?;
    let t = t.trim().to_lowercase().replace("gib", "").replace("gb", "").replace('g', "");
    match t.trim().parse::<f64>() {
        Ok(g) if g > 0.0 && g < 1_000_000.0 => Some((g * 1073741824.0) as u64),
        _ => {
            toast_error("A size in GiB, e.g. 40");
            None
        }
    }
}

fn new_disk() {
    let Some((i, d)) = need_nx() else { return };
    if i.running {
        toast_error("Stop the VM to add a disk.");
        return;
    }
    let Some(size) = ask_size("New disk", "Size in GiB (qcow2: the file grows as the guest writes)", "20") else { return };
    busy(
        &i.key,
        "making a disk…",
        move |h, caps| {
            let p = Paths::of(&h, &d.id);
            h.mkdir(&p.dir)?;
            let mut n = d.disks.len();
            while d.disks.iter().any(|x| x.path == p.disk(n, "qcow2")) || h.exists(&p.disk(n, "qcow2")) {
                n += 1;
            }
            let path = p.disk(n, "qcow2");
            img::create(&h, &caps, &path, "qcow2", size)?;
            let mut d = d;
            d.disks.push(Disk { path, format: "qcow2".into(), bus: "virtio".into() });
            Ok(d)
        },
        |r| match r {
            Ok(d) => {
                save_def(&d);
                load_disk_info();
                toast("Disk added");
            }
            Err(e) => toast_error(&e),
        },
    );
}

/// A file of the host: the desktop's file dialog on this machine, a typed path on a server.
fn pick_file(title: &str, filter_name: &str, patterns: &str, start: &str) -> Option<String> {
    if host_is_remote() {
        let where_ = host_name(&st(|s| s.host_id.clone()));
        return crate::views::prompt(title, &format!("A path on {where_}"), "").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let dir = cstr(start);
        let fname = cstr(filter_name);
        let pats = cstr(patterns);
        let all_n = cstr("All files");
        let all_p = cstr("*");
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: pats.as_ptr() }, RFileFilter { name: all_n.as_ptr(), patterns: all_p.as_ptr() }];
        desc.parent = app::window();
        desc.title = t.as_ptr();
        if !start.is_empty() {
            desc.directory = dir.as_ptr();
        }
        desc.filters = filters.as_ptr();
        desc.filter_count = 2;
        let path = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!path.is_empty()).then_some(path)
    }
}

fn attach_disk() {
    let Some((i, mut d)) = need_nx() else { return };
    if i.running {
        toast_error("Stop the VM to attach a disk.");
        return;
    }
    let Some(path) = pick_file("Attach a disk image", "Disk images", "*.qcow2;*.img;*.raw", &crate::store::home().to_string_lossy()) else { return };
    if [".vmdk", ".vdi", ".vhdx", ".vhd"].iter().any(|x| path.to_lowercase().ends_with(x)) {
        toast_error("Convert VMDK / VDI / VHDX images to qcow2 first (qemu-img convert -O qcow2 in.vmdk out.qcow2).");
        return;
    }
    let format = if path.ends_with(".qcow2") { "qcow2" } else { "raw" };
    d.disks.push(Disk { path, format: format.into(), bus: "virtio".into() });
    save_def(&d);
    load_disk_info();
    render_detail();
}

fn disk_op(op: &str, n: usize) {
    let Some((i, mut d)) = need_nx() else { return };
    let Some(disk) = d.disks.get(n).cloned() else { return };
    let key = i.key.clone();
    match op {
        "resize" => {
            let cur = st(|s| s.disk_info.get(&disk.path).map(|x| x.virtual_size)).unwrap_or(0);
            let proposal = if cur > 0 { format!("{:.0}", (cur as f64 / 1073741824.0).ceil() + 10.0) } else { "40".into() };
            let Some(size) = ask_size("Grow the disk", "The new size in GiB (bigger than now). Grow the partition in the guest afterwards (growpart and resize2fs, or Disk Management).", &proposal) else { return };
            if cur > 0 && size <= cur {
                toast_error("Disks can only grow here.");
                return;
            }
            let id = d.id.clone();
            let running = i.running;
            busy(
                &key,
                "resizing…",
                move |h, caps| {
                    if running {
                        qemu::block_resize(&h, &id, n, size)?;
                    } else {
                        img::resize(&h, &caps, &disk.path, size)?;
                    }
                    Ok(format!("disk{n}: {}", vmcore::bytes(size as f64)))
                },
                |r| {
                    report(r);
                    load_disk_info();
                },
            );
        }
        "convert" => {
            if i.running {
                toast_error("Stop the VM to convert a disk.");
                return;
            }
            let to = if disk.format == "qcow2" { "raw" } else { "qcow2" };
            if !ui::confirm(app::window(), "Convert", &format!("Convert disk{n} to {to}? The new file is made next to the old one, which is kept (delete it yourself when the VM works).")) {
                return;
            }
            let base = disk.path.rsplit_once('.').map(|(b, _)| b.to_string()).unwrap_or(disk.path.clone());
            let dst = format!("{base}.{}", if to == "raw" { "img" } else { "qcow2" });
            busy(
                &key,
                "converting…",
                move |h, caps| {
                    if h.exists(&dst) {
                        return Err(format!("{dst} exists already."));
                    }
                    img::convert(&h, &caps, &disk.path, &dst, to)?;
                    d.disks[n] = Disk { path: dst, format: to.into(), ..disk };
                    Ok(d)
                },
                |r| match r {
                    Ok(d) => {
                        save_def(&d);
                        load_disk_info();
                        toast("Converted; the old file is kept");
                    }
                    Err(e) => toast_error(&e),
                },
            );
        }
        "detach" => {
            if i.running {
                toast_error("Stop the VM to detach a disk.");
                return;
            }
            if ui::confirm(app::window(), "Detach", &format!("Remove disk{n} from the VM? The file stays:\n{}", disk.path)) {
                d.disks.remove(n);
                save_def(&d);
                render_detail();
            }
        }
        _ => {}
    }
}

fn insert_iso(path: Option<String>) {
    let Some((i, mut d)) = need_nx() else { return };
    let iso = match path {
        Some(p) => p,
        None => match pick_file("Insert an ISO", "ISO images", "*.iso", &crate::store::home().join("Downloads").to_string_lossy()) {
            Some(p) => p,
            None => return,
        },
    };
    d.cdrom = iso.clone();
    save_def(&d);
    if i.running {
        let id = d.id.clone();
        busy(&i.key, "changing the CD…", move |h, _| qemu::change_cdrom(&h, &id, &iso).map(|_| if iso.is_empty() { "Ejected".to_string() } else { "ISO inserted".to_string() }), report);
    } else {
        render_detail();
    }
}

fn load_snapshots() {
    let Some(i) = selected_item() else { return };
    let Some(h) = cur_host() else { return };
    let caps = cur_caps();
    let key = i.key.clone();
    spawn(move || {
        let r: Result<(Vec<SnapRow>, String), String> = match (&i.def, &i.dom) {
            (Some(d), _) if i.running => qemu::snapshots_live(&h, &d.id).map(|v| (v.into_iter().map(|(name, size, date, _clock)| SnapRow { full: size != "0 B", name, size, date, current: false }).collect(), String::new())),
            (Some(d), _) => match d.disks.iter().find(|x| x.format == "qcow2") {
                Some(disk) => img::info(&h, &caps, &disk.path).map(|inf| {
                    let rows = inf.snapshots.into_iter().map(|s| SnapRow { full: s.vm_state_size > 0, size: if s.vm_state_size > 0 { vmcore::bytes(s.vm_state_size as f64) } else { String::new() }, date: date_text(s.date), name: s.name, current: false }).collect();
                    (rows, String::new())
                }),
                None => Ok((Vec::new(), "Snapshots need a qcow2 disk.".into())),
            },
            (_, Some(d)) => libvirt::snapshots(&h, &d.name).map(|v| (v.into_iter().map(|s| SnapRow { full: s.state != "disk-snapshot" && s.state != "shutoff", name: s.name, size: String::new(), date: s.created, current: s.current }).collect(), String::new())),
            _ => Ok((Vec::new(), String::new())),
        };
        rt::post(move || {
            st(|s| {
                s.snaps_for = key.clone();
                match r {
                    Ok((v, note)) => {
                        s.snap_note = if v.is_empty() && note.is_empty() { "No snapshot yet.".into() } else { note };
                        s.snaps = v;
                    }
                    Err(e) => {
                        s.snaps.clear();
                        s.snap_note = e;
                    }
                }
                s.detail_sig.clear();
            });
            render_detail();
        });
    });
}

pub fn date_text(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    unsafe {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    }
}

fn take_snapshot() {
    let Some(i) = selected_item() else { return };
    let default = format!("snap-{}", date_text(stats::now() as i64).replace([' ', ':'], "-"));
    let detail = if i.running { "A name without spaces. A running VM saves its RAM too (it pauses while it is written; every disk must be qcow2)." } else { "A name without spaces. The VM is stopped: the disks only." };
    let Some(name) = crate::views::prompt("Take a snapshot", detail, &default) else { return };
    let name = name.trim().replace(' ', "-");
    if !name.is_empty() {
        snapshot_op("create", &name);
    }
}

fn snapshot_op(op: &str, name: &str) {
    let Some(i) = selected_item() else { return };
    let key = i.key.clone();
    let name = name.to_string();
    let ask = match op {
        "revert" => Some(format!("Go back to the snapshot {name}? What changed since is lost.")),
        "delete" => Some(format!("Delete the snapshot {name}?")),
        _ => None,
    };
    if let Some(q) = ask {
        if !ui::confirm(app::window(), "Snapshot", &q) {
            return;
        }
    }
    if op == "startfrom" {
        let Some(d) = i.def.clone() else { return };
        busy(&key, "starting…", move |h, caps| qemu::start_opts(&h, &d, &caps, Some(&name), false).map(|_| format!("Started from {name}")), report);
        return;
    }
    let op = op.to_string();
    let running = i.running;
    let label = match op.as_str() {
        "create" => "saving a snapshot…",
        "revert" => "reverting…",
        _ => "deleting a snapshot…",
    };
    busy(
        &key,
        label,
        move |h, caps| match (&i.def, &i.dom) {
            (Some(d), _) if running => {
                let cmd = match op.as_str() {
                    "create" => "savevm",
                    "revert" => "loadvm",
                    _ => "delvm",
                };
                qemu::snapshot_live(&h, &d.id, cmd, &name).map(|_| String::new())
            }
            (Some(d), _) => {
                let qop = match op.as_str() {
                    "create" => "create",
                    "revert" => "apply",
                    _ => "delete",
                };
                for disk in d.disks.iter().filter(|x| x.format == "qcow2") {
                    img::snapshot(&h, &caps, &disk.path, qop, &name)?;
                }
                Ok(String::new())
            }
            (_, Some(d)) => libvirt::snapshot(&h, &d.name, &op, &name).map(|_| String::new()),
            _ => Ok(String::new()),
        },
        |r| {
            report(r);
            load_snapshots();
        },
    );
}

fn load_usb() {
    let Some(h) = cur_host() else { return };
    let id = selected_item().filter(|i| i.running).and_then(|i| i.def.map(|d| d.id));
    spawn(move || {
        let devs = usb::list(&h);
        let attached = id.map(|id| qemu::usb_attached(&h, &id)).unwrap_or_default();
        rt::post(move || {
            st(|s| {
                s.usb = devs;
                s.usb_attached = attached;
                s.detail_sig.clear();
            });
            render_detail();
        });
    });
}

fn usb_op(op: &str, dev_id: &str) {
    let Some((i, d)) = need_nx() else { return };
    let Some(dev) = st(|s| s.usb.iter().find(|x| x.id() == dev_id).cloned()) else { return };
    let id = d.id.clone();
    let attach = op == "attach";
    busy(
        &i.key,
        if attach { "attaching USB…" } else { "detaching USB…" },
        move |h, _| {
            if attach {
                if !usb::accessible(&h, &dev) {
                    return Err(format!("QEMU cannot open {} ({}). {}", dev.node(), dev.name, usb::access_hint(&dev)));
                }
                qemu::usb_attach(&h, &id, dev.vendor, dev.product).map(|_| format!("{} given to the VM", dev.name))
            } else {
                qemu::usb_detach(&h, &id, dev.vendor, dev.product).map(|_| format!("{} is back on the host", dev.name))
            }
        },
        |r| {
            match r {
                Err(e) if e.contains("udev") => ui::alert(app::window(), "USB access", &e),
                r => report(r),
            }
            load_usb();
        },
    );
}

// ---------- network ----------

fn render_network(i: &Item) {
    let fw = w("vms.n.fwds");
    let sh = w("vms.n.shares");
    let ag = w("vms.n.agents");
    ui::clear(fw);
    ui::clear(sh);
    ui::clear(ag);
    let Some(d) = &i.def else {
        ui::set_text(w("vms.n.mode"), "The network of a libvirt VM is set in libvirt (virt-manager, virsh net-*).");
        ui::set_text(w("vms.n.sharenote"), "");
        enable(w("vms.n.sshbtn"), false);
        return;
    };
    let kind = qemu::share_kind(&cur_caps());
    ui::set_text(
        w("vms.n.mode"),
        &match d.network.as_str() {
            "bridge" => format!("Bridged to {} of the host: the guest gets an address of your network (QEMU's bridge helper must allow it: allow {} in /etc/qemu/bridge.conf).", d.bridge, d.bridge),
            "none" => "No network.".into(),
            _ => "NAT (user mode): the guest reaches the network through QEMU; the host reaches the guest through the port forwards below (on 127.0.0.1 of the host).".into(),
        },
    );
    if d.port_forwards.is_empty() {
        ui::add_xml(fw, r#"<Label Class="muted" Text="No port forward."/>"#);
    }
    for (n, f) in d.port_forwards.iter().enumerate() {
        ui::add_xml(
            fw,
            &format!(
                r#"<Border Class="card" Padding="10,6"><WrapBox Spacing="8"><Label Class="mono" Text="{} {}:{} → guest {}" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Slot.VAlign="Center"/><Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Remove" OnClicked="vms.n.rmfwd:{n}"/></WrapBox></Border>"#,
                esc(&f.proto),
                esc(if f.host_addr.is_empty() { "127.0.0.1" } else { &f.host_addr }),
                f.host_port,
                f.guest_port,
                if f.guest_port == 22 { "SSH" } else { "" }
            ),
        );
    }
    enable(w("vms.n.sshbtn"), d.ssh_port().is_some() && i.running);
    ui::set_text(
        w("vms.n.sharenote"),
        &format!("Shared over {kind}{}. Changes apply at the next start of the VM. In the guest, run the mount command of the folder (an agent run in the VM mounts it by itself).", if kind == "9p" { " (virtiofsd is not installed)" } else { "" }),
    );
    for (n, s) in d.shared_folders.iter().enumerate() {
        ui::add_xml(
            sh,
            &format!(
                r#"<Border Class="card" Padding="10,6"><VBox Spacing="4"><WrapBox Spacing="8"><Label Class="mono" Text="{}" Tooltip="{}" Slot.VAlign="Center"/><Label Class="dim" Text="→ {} (tag {}){}" Slot.VAlign="Center"/></WrapBox><WrapBox Spacing="4"><Button Text="&#xf0c5; Mount command" Style="Flat" OnClicked="vms.n.share:copy|{n}"/><Button Text="{}" Style="Flat" OnClicked="vms.n.share:ro|{n}"/><Button Text="&#xf1f8; Remove" Style="Flat" Class="danger" OnClicked="vms.n.share:remove|{n}"/></WrapBox></VBox></Border>"#,
                esc(&short_path(&s.path)),
                esc(&s.path),
                esc(&s.mount),
                esc(&s.tag),
                if s.readonly { " · read-only" } else { "" },
                if s.readonly { "Make writable" } else { "Make read-only" },
            ),
        );
    }
    // agents
    let agents = app::with(|a| a.agents.clone());
    if agents.is_empty() {
        ui::add_xml(ag, r#"<Label Class="muted" Text="No agent yet (Workspace › + Add agent)."/>"#);
    }
    for a in agents {
        let folder = a.folder();
        let shared = d.shared_folders.iter().find(|s| folder == s.path || folder.starts_with(&format!("{}/", s.path.trim_end_matches('/'))));
        let id = esc(&a.id());
        let state = match shared {
            Some(s) => format!("shared → {}", s.mount),
            None => "not shared".into(),
        };
        let buttons = if shared.is_some() {
            format!(r#"<Button Text="&#xf04b; Run in the VM" Style="Flat" Tooltip="ssh into the VM and start the agent's CLI in its folder" OnClicked="vms.n.agent:run|{id}"/>"#)
        } else {
            format!(r#"<Button Text="&#xf067; Share its folder" Style="Flat" OnClicked="vms.n.agent:share|{id}"/>"#)
        };
        ui::add_xml(
            ag,
            &format!(
                r#"<Border Class="card" Padding="10,6"><WrapBox Spacing="8"><Label Text="{}" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Slot.VAlign="Center"/>{buttons}</WrapBox></Border>"#,
                esc(&a.name()),
                esc(&short_path(&folder)),
                esc(&state)
            ),
        );
    }
}

/// "8080:80", "tcp 8080 80", "udp 5353:53", "0.0.0.0:8080:80" → a forward.
pub fn parse_forward(text: &str) -> Option<Forward> {
    let t = text.trim().to_lowercase();
    let (proto, rest) = if let Some(r) = t.strip_prefix("udp") {
        ("udp", r)
    } else if let Some(r) = t.strip_prefix("tcp") {
        ("tcp", r)
    } else {
        ("tcp", t.as_str())
    };
    let parts: Vec<&str> = rest.split(|c: char| c == ':' || c.is_whitespace() || c == '-' || c == '>').filter(|s| !s.is_empty()).collect();
    let (addr, hp, gp) = match parts.as_slice() {
        [h, g] => (String::new(), *h, *g),
        [a, h, g] => (a.to_string(), *h, *g),
        [h] => (String::new(), *h, *h),
        _ => return None,
    };
    Some(Forward { proto: proto.into(), host_port: hp.parse().ok()?, guest_port: gp.parse().ok()?, host_addr: if addr == "127.0.0.1" { String::new() } else { addr } })
}

fn add_forward() {
    let Some((i, mut d)) = need_nx() else { return };
    if d.network != "nat" && !d.network.is_empty() {
        toast_error("Port forwards are for NAT (user-mode) networking.");
        return;
    }
    let Some(t) = crate::views::prompt("Port forward", "host port:guest port, e.g. 8080:80 (tcp), udp 5353:53, or 0.0.0.0:8080:80 to open it to your network", "") else { return };
    let Some(f) = parse_forward(&t) else {
        toast_error("Write it as host:guest, e.g. 8080:80");
        return;
    };
    d.port_forwards.push(f.clone());
    if let Err(e) = d.validate() {
        toast_error(&e);
        return;
    }
    save_def(&d);
    if i.running {
        let id = d.id.clone();
        busy(&i.key, "adding the forward…", move |h, _| qemu::hostfwd_add(&h, &id, &f).map(|_| "Forward added (live)".to_string()), report);
    } else {
        render_detail();
    }
}

fn remove_forward(n: usize) {
    let Some((i, mut d)) = need_nx() else { return };
    if n >= d.port_forwards.len() {
        return;
    }
    let before = d.clone();
    let f = d.port_forwards.remove(n);
    save_def(&d);
    if i.running {
        let id = d.id.clone();
        busy(&i.key, "removing the forward…", move |h, _| qemu::hostfwd_remove(&h, &id, &f).map(|_| String::new()), report);
    } else {
        render_detail();
        // a stopped VM only has it in its settings: Undo puts it back
        crate::views::motion::toast_undo("Port forward removed", move || {
            save_def(&before);
            st(|s| s.detail_sig.clear());
            render_detail();
            crate::views::motion::toast_ok("Port forward restored");
        });
    }
}

fn add_share(path: Option<String>) -> Option<VmDef> {
    let (_, mut d) = need_nx()?;
    let path = match path {
        Some(p) => p,
        None if host_is_remote() => crate::views::prompt("Share a folder", "A folder of the server", "")?.trim().to_string(),
        None => crate::views::pick_folder("Share a folder with the VM", &crate::store::home().to_string_lossy())?,
    };
    if path.is_empty() {
        return None;
    }
    let taken: Vec<String> = d.shared_folders.iter().map(|s| s.tag.clone()).collect();
    let tag = vmcore::def::tag_for(&path, &taken);
    let mount = format!("/mnt/{tag}");
    d.shared_folders.push(Share { path, tag, mount, readonly: false });
    if let Err(e) = d.validate() {
        toast_error(&e);
        return None;
    }
    save_def(&d);
    toast("Shared: the guest sees it after the next start of the VM");
    render_detail();
    Some(d)
}

fn share_op(op: &str, n: usize) {
    let Some((_, mut d)) = need_nx() else { return };
    if n >= d.shared_folders.len() {
        return;
    }
    match op {
        "copy" => {
            let s = &d.shared_folders[n];
            ui::clipboard_set(&qemu::mount_command(qemu::share_kind(&cur_caps()), &s.tag, &s.mount));
            toast("Mount command copied: run it in the guest");
        }
        "ro" => {
            d.shared_folders[n].readonly = !d.shared_folders[n].readonly;
            save_def(&d);
            render_detail();
        }
        "remove" => {
            let before = d.clone();
            d.shared_folders.remove(n);
            save_def(&d);
            render_detail();
            crate::views::motion::toast_undo("Shared folder removed", move || {
                save_def(&before);
                st(|s| s.detail_sig.clear());
                render_detail();
                crate::views::motion::toast_ok("Shared folder restored");
            });
        }
        _ => {}
    }
}

fn agent_op(op: &str, agent_id: &str) {
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    let Some((i, d)) = need_nx() else { return };
    match op {
        "share" => {
            add_share(Some(agent.folder()));
        }
        "run" => {
            let command = crate::agents::build_command(&agent, &agent.kind(), false);
            match sandbox_launch(&d.id, &agent.folder(), &command) {
                Ok(l) => open_session(&i.key, "agent over SSH", l),
                Err(e) => toast_error(&e),
            }
        }
        _ => {}
    }
}

// ---------- settings ----------

fn field(label: &str, inner: &str) -> String {
    format!(r#"<VBox Spacing="4"><Label Text="{}" Class="dim"/>{inner}</VBox>"#, esc(label))
}

fn combo_xml(name: &str, items: &[&str], sel: usize, width: u32) -> String {
    format!(r#"<ComboBox Name="{name}" Items="{}" Selected="{sel}" Width="{width}"/>"#, esc(&items.join("|")))
}

const OSES: [&str; 3] = ["linux", "windows", "other"];
const FIRMWARES: [&str; 2] = ["bios", "uefi"];
const MACHINES: [&str; 2] = ["q35", "pc"];
const NETS: [&str; 3] = ["nat", "bridge", "none"];
const NICS: [&str; 3] = ["", "virtio", "e1000e"];
const DISPLAYS: [&str; 4] = ["std", "virtio", "qxl", "none"];

fn render_settings(i: &Item) {
    let b = w("vms.e.box");
    ui::clear(b);
    let Some(d) = &i.def else {
        ui::add_xml(b, r#"<Label Class="muted" Wrap="true" Text="A libvirt VM is configured in libvirt: virt-manager, or virsh edit NAME in a terminal."/>"#);
        return;
    };
    let pos = |v: &str, list: &[&str]| list.iter().position(|x| *x == v).unwrap_or(0);
    let xml = format!(
        r#"<VBox Spacing="8">
  <Label Class="dim" Wrap="true" Text="{note}"/>
  {name}
  <WrapBox Spacing="12">{cpus}{mem}{os}</WrapBox>
  <WrapBox Spacing="12">{fwc}<Checkbox Name="vms.e.secure" Text="Secure Boot" Checked="{sb}" Slot.VAlign="Bottom"/><Checkbox Name="vms.e.tpm" Text="TPM 2.0" Checked="{tpm}" Slot.VAlign="Bottom"/>{mach}</WrapBox>
  <WrapBox Spacing="12">{net}{bridge}{nic}{disp}</WrapBox>
  <WrapBox Spacing="12">{user}<Checkbox Name="vms.e.autostart" Text="Start with Neximus" Checked="{auto}" Slot.VAlign="Bottom"/></WrapBox>
  {extra}
  {notes}
  <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="&#xf0c7; Save" Style="Primary" OnClicked="vms.e.save"/></HBox>
</VBox>"#,
        note = esc(if i.running { "The VM is running: these settings apply at its next start." } else { "These settings apply at the next start." }),
        name = field("Name", &format!(r#"<TextInput Name="vms.e.name" Text="{}"/>"#, esc(&d.name))),
        cpus = field("vCPUs", &format!(r#"<TextInput Name="vms.e.cpus" Text="{}" Width="80"/>"#, d.cpus)),
        mem = field("Memory (MiB)", &format!(r#"<TextInput Name="vms.e.mem" Text="{}" Width="110"/>"#, d.memory)),
        os = field("OS", &combo_xml("vms.e.os", &["Linux", "Windows", "Other"], pos(&d.os, &OSES), 130)),
        fwc = field("Firmware", &combo_xml("vms.e.fw", &["BIOS", "UEFI"], pos(&d.firmware, &FIRMWARES), 110)),
        sb = d.secure_boot,
        tpm = d.tpm,
        mach = field("Machine", &combo_xml("vms.e.machine", &["q35 (modern)", "pc (i440fx, old guests)"], pos(&d.machine, &MACHINES), 190)),
        net = field("Network", &combo_xml("vms.e.net", &["NAT", "Bridge", "None"], pos(&d.network, &NETS), 110)),
        bridge = field("Bridge", &format!(r#"<TextInput Name="vms.e.bridge" Text="{}" Width="90"/>"#, esc(&d.bridge))),
        nic = field("Network card", &combo_xml("vms.e.nic", &["Auto", "virtio", "e1000e"], pos(&d.nic, &NICS), 110)),
        disp = field("Display", &combo_xml("vms.e.display", &["Standard VGA", "virtio-gpu", "QXL", "None"], pos(&d.display, &DISPLAYS), 150)),
        user = field("SSH user in the guest", &format!(r#"<TextInput Name="vms.e.user" Text="{}" Width="150"/>"#, esc(&d.ssh_user))),
        auto = d.autostart,
        extra = field("More QEMU arguments", &format!(r#"<TextInput Name="vms.e.extra" Text="{}" Placeholder="e.g. -device intel-hda -device hda-duplex"/>"#, esc(&d.extra_args))),
        notes = field("Notes", &format!(r#"<TextInput Name="vms.e.notes" Text="{}"/>"#, esc(&d.notes))),
    );
    ui::add_xml(b, &xml);
}

fn save_settings() {
    let Some((_, mut d)) = need_nx() else { return };
    let txt = |n: &str| ui::input_text(w(n)).trim().to_string();
    let pick = |n: &str, list: &[&str]| list.get(combo_index(w(n)).max(0) as usize).copied().unwrap_or(list[0]).to_string();
    d.name = txt("vms.e.name");
    d.cpus = txt("vms.e.cpus").parse().unwrap_or(0);
    d.memory = txt("vms.e.mem").parse().unwrap_or(0);
    d.os = pick("vms.e.os", &OSES);
    d.firmware = pick("vms.e.fw", &FIRMWARES);
    d.secure_boot = checked(w("vms.e.secure"));
    d.tpm = checked(w("vms.e.tpm"));
    d.machine = pick("vms.e.machine", &MACHINES);
    d.network = pick("vms.e.net", &NETS);
    d.bridge = txt("vms.e.bridge");
    d.nic = pick("vms.e.nic", &NICS);
    d.display = pick("vms.e.display", &DISPLAYS);
    d.ssh_user = txt("vms.e.user");
    d.autostart = checked(w("vms.e.autostart"));
    d.extra_args = txt("vms.e.extra");
    d.notes = txt("vms.e.notes");
    if let Err(e) = d.validate() {
        toast_error(&e);
        return;
    }
    let caps = cur_caps();
    if d.firmware == "uefi" && caps.firmware(d.secure_boot).is_none() {
        toast_error(&format!("{} on this host ({}).", if d.secure_boot { "No Secure Boot UEFI firmware" } else { "No UEFI firmware" }, crate::views::help::install_hint("ovmf")));
        return;
    }
    if d.tpm && !caps.has("swtpm") {
        toast_error(&format!("TPM needs swtpm on this host ({}).", crate::views::help::install_hint("swtpm")));
        return;
    }
    save_def(&d);
    toast("Saved");
    render();
}

// ---------- new VM ----------

thread_local! {
    static WIZ_DEF: RefCell<Option<VmDef>> = const { RefCell::new(None) };
    /// an ISO (true) or a disk image dropped on the list: the wizard opens with it
    static WIZ_DROP: RefCell<Option<(bool, String)>> = const { RefCell::new(None) };
    /// (size of the new disk in bytes, 0 = no new disk; start it now)
    static WIZ_EXTRA: Cell<(u64, bool)> = const { Cell::new((0, false)) };
}

fn wizard() {
    wizard_with(false);
}

fn wizard_with(existing: bool) {
    let host_id = st(|s| s.host_id.clone());
    let Some(h) = cur_host() else {
        toast_error(&format!("Connect to {} first.", host_name(&host_id)));
        return;
    };
    let caps = cur_caps();
    if caps.detected && !caps.has("qemu-system-x86_64") {
        ui::alert(app::window(), "QEMU is not installed", &format!("Neximus runs VMs with QEMU. Install it ({}), then press Refresh.", crate::views::help::install_hint("qemu")));
        return;
    }
    let Ok(xml) = crate::os::fs::read_to_string(crate::ui_dir().join("vms-wizard.xml")) else { return };
    let content = widget_from_xml(&xml);
    DIALOG.with(|d| d.set(content));
    fit_dialog("vms.w.root", "vms.w.scroll", 560.0);
    let dir = h.vm_dir("ID");
    ui::set_text(dw("vms.w.where"), &format!("On {}. Its files go to {}.", host_name(&host_id), short_path(dir.trim_end_matches("/ID"))));
    ui::set_text(dw("vms.w.hostinfo"), &if caps.cpus > 0 { format!("This host: {} CPUs, {} of memory{}.", caps.cpus, gib(caps.mem_mib), if caps.kvm { ", KVM" } else { ", no KVM (slow)" }) } else { String::new() });
    let fwinfo = match (caps.firmware(false), caps.firmware(true)) {
        (Some((c, _)), Some(_)) => format!("UEFI: {} (Secure Boot available).", short_path(&c)),
        (Some((c, _)), None) => format!("UEFI: {} (no Secure Boot build found).", short_path(&c)),
        _ => format!("No UEFI firmware found: BIOS only ({}).", crate::views::help::install_hint("ovmf")),
    };
    let tpm = if caps.has("swtpm") { "" } else { " No TPM emulator: sudo pacman -S swtpm." };
    ui::set_text(dw("vms.w.fwinfo"), &format!("{fwinfo}{tpm}"));
    ui::set_input_text(dw("vms.w.sshport"), &free_port(2222, &[]).to_string());
    if existing {
        ui::set_text(dw("vms.w.title"), "New VM for an existing disk");
        ui::set_input_text(dw("vms.w.disk"), "0");
    }
    let n = defs_of(&host_id).len() + 1;
    ui::set_input_text(dw("vms.w.name"), &format!("vm{n}"));
    WIZ_DEF.with(|w| *w.borrow_mut() = None);
    if let Some((iso, p)) = WIZ_DROP.with(|x| x.borrow_mut().take()) {
        wizard_path(iso, &p);
    }
    let result = crate::views::run_dialog_widget(content);
    DIALOG.with(|d| d.set(R_INVALID_ID));
    if result != 1 {
        return;
    }
    let Some(def) = WIZ_DEF.with(|w| w.borrow_mut().take()) else { return };
    let (size, start) = WIZ_EXTRA.with(|w| w.get());
    create_vm(def, size, start);
}

fn wizard_preset(p: &str) {
    let set = |n: &str, v: &str| ui::set_input_text(dw(n), v);
    let sel = |n: &str, i: i32| unsafe { Rcombo_box_set_selected(dw(n), i) };
    let check = |n: &str, on: bool| unsafe { Rcheckbox_set_checked(dw(n), on as i32) };
    match p {
        "win11" | "win10" => {
            let eleven = p == "win11";
            sel("vms.w.os", 1);
            set("vms.w.cpus", "4");
            set("vms.w.mem", if eleven { "8192" } else { "4096" });
            set("vms.w.disk", if eleven { "80" } else { "64" });
            sel("vms.w.bus", 1);
            sel("vms.w.fw", eleven as i32);
            check("vms.w.secure", eleven);
            check("vms.w.tpm", eleven);
            check("vms.w.ssh", false);
        }
        "linux" => {
            sel("vms.w.os", 0);
            set("vms.w.cpus", "2");
            set("vms.w.mem", "2048");
            set("vms.w.disk", "32");
            sel("vms.w.bus", 0);
            sel("vms.w.fw", 0);
            check("vms.w.secure", false);
            check("vms.w.tpm", false);
            check("vms.w.ssh", true);
        }
        _ => {
            sel("vms.w.os", 2);
            sel("vms.w.bus", 1);
            check("vms.w.ssh", false);
        }
    }
}

fn wizard_browse(what: &str) {
    let iso = what == "iso";
    let (title, name, pats) = if iso { ("Install ISO", "ISO images", "*.iso") } else { ("Disk image", "Disk images", "*.qcow2;*.img;*.raw") };
    let start = if iso { crate::store::home().join("Downloads") } else { crate::store::home() }.to_string_lossy().into_owned();
    let Some(p) = pick_file(title, name, pats, &start) else { return };
    wizard_path(iso, &p);
}

/// An ISO or a disk image for the wizard (browsed, or dropped on the list).
fn wizard_path(iso: bool, p: &str) {
    let field = if iso { "vms.w.iso" } else { "vms.w.existing" };
    ui::set_input_text(dw(field), p);
    if iso {
        let lower = p.to_lowercase();
        if lower.contains("win") {
            wizard_preset(if lower.contains("win10") || lower.contains("windows_10") || lower.contains("windows10") { "win10" } else { "win11" });
        }
        if ui::input_text(dw("vms.w.name")).starts_with("vm") {
            let stem = p.rsplit('/').next().unwrap_or("").trim_end_matches(".iso");
            ui::set_input_text(dw("vms.w.name"), &stem.chars().take(24).collect::<String>());
        }
    }
}

fn wizard_error(t: &str) {
    let e = dw("vms.w.error");
    ui::set_text(e, t);
    ui::visible(e, !t.is_empty());
}

/// Checks the form; closes the dialog with a definition ready.
fn wizard_validate() {
    let txt = |n: &str| ui::input_text(dw(n)).trim().to_string();
    let host_id = st(|s| s.host_id.clone());
    let caps = cur_caps();
    let mut d = VmDef { id: crate::agents::uuid(), host: host_id, created_at: crate::agents::chrono_now(), ..Default::default() };
    d.name = txt("vms.w.name");
    d.cdrom = txt("vms.w.iso");
    d.os = OSES[combo_index(dw("vms.w.os")).clamp(0, 2) as usize].into();
    d.cpus = txt("vms.w.cpus").parse().unwrap_or(0);
    d.memory = txt("vms.w.mem").parse().unwrap_or(0);
    d.firmware = FIRMWARES[combo_index(dw("vms.w.fw")).clamp(0, 1) as usize].into();
    d.secure_boot = d.firmware == "uefi" && checked(dw("vms.w.secure"));
    d.tpm = checked(dw("vms.w.tpm"));
    d.network = NETS[combo_index(dw("vms.w.net")).clamp(0, 2) as usize].into();
    d.bridge = txt("vms.w.bridge");
    d.display = DISPLAYS[combo_index(dw("vms.w.display")).clamp(0, 3) as usize].into();
    d.autostart = checked(dw("vms.w.autostart"));
    if d.os == "windows" {
        d.nic = "e1000e".into();
    }
    if checked(dw("vms.w.ssh")) && d.network == "nat" {
        let port: u16 = txt("vms.w.sshport").parse().unwrap_or(0);
        if port == 0 {
            wizard_error("The SSH host port is a number, e.g. 2222.");
            return;
        }
        d.port_forwards.push(Forward { proto: "tcp".into(), host_port: port, guest_port: 22, host_addr: String::new() });
    }
    if caps.cpus > 0 && d.cpus > caps.cpus * 2 {
        wizard_error(&format!("This host has {} CPUs.", caps.cpus));
        return;
    }
    if caps.mem_mib > 0 && d.memory as u64 > caps.mem_mib {
        wizard_error(&format!("This host has {} of memory.", gib(caps.mem_mib)));
        return;
    }
    if d.firmware == "uefi" && caps.firmware(d.secure_boot).is_none() {
        wizard_error(if d.secure_boot { "No Secure Boot UEFI firmware on this host: sudo pacman -S edk2-ovmf" } else { "No UEFI firmware on this host: sudo pacman -S edk2-ovmf" });
        return;
    }
    if d.tpm && !caps.has("swtpm") {
        wizard_error("TPM needs swtpm: sudo pacman -S swtpm");
        return;
    }
    let existing = txt("vms.w.existing");
    let bus = ["virtio", "sata", "nvme"][combo_index(dw("vms.w.bus")).clamp(0, 2) as usize].to_string();
    let mut size = 0u64;
    if !existing.is_empty() {
        let format = if existing.ends_with(".qcow2") { "qcow2" } else { "raw" };
        d.disks.push(Disk { path: existing, format: format.into(), bus });
    } else {
        let g: f64 = txt("vms.w.disk").parse().unwrap_or(0.0);
        if g > 0.0 {
            let format = if combo_index(dw("vms.w.fmt")) == 1 { "raw" } else { "qcow2" };
            size = (g * 1073741824.0) as u64;
            d.disks.push(Disk { path: String::new(), format: format.into(), bus });
        } else if d.cdrom.is_empty() {
            wizard_error("Give the VM a disk, an existing disk image or an ISO.");
            return;
        }
    }
    if let Err(e) = d.validate() {
        wizard_error(&e);
        return;
    }
    WIZ_EXTRA.with(|w| w.set((size, checked(dw("vms.w.start")))));
    WIZ_DEF.with(|w| *w.borrow_mut() = Some(d));
    crate::views::close_dialog(1);
}

/// Makes the disk of a new VM (when it has a new one), saves it, and starts it.
fn create_vm(def: VmDef, size: u64, start: bool) {
    let key = format!("nx:{}", def.id);
    save_def(&def);
    select(&key);
    busy(
        &key,
        "making the disk…",
        move |h, caps| {
            let mut def = def;
            let p = Paths::of(&h, &def.id);
            h.mkdir(&p.dir)?;
            if let Some(disk) = def.disks.first_mut() {
                if disk.path.is_empty() {
                    disk.path = p.disk(0, &disk.format);
                    img::create(&h, &caps, &disk.path, &disk.format, size)?;
                }
            }
            Ok(def)
        },
        move |r| match r {
            Ok(d) => {
                save_def(&d);
                if start {
                    let k = format!("nx:{}", d.id);
                    later(move || vm_op("start", &k));
                } else {
                    toast(&format!("{} is ready", d.name));
                }
            }
            Err(e) => toast_error(&format!("The disk was not made: {e}")),
        },
    );
}

// ---------- templates ----------

thread_local! {
    static TPL: RefCell<Option<TemplateForm>> = const { RefCell::new(None) };
}

struct TemplateForm {
    t: templates::Template,
    name: String,
    seed: cloudinit::Seed,
    cpus: u32,
    memory: u32,
    disk: u64,
    port: u16,
    start: bool,
}

fn template_dialog() {
    let host_id = st(|s| s.host_id.clone());
    let Some(h) = cur_host() else {
        toast_error(&format!("Connect to {} first.", host_name(&host_id)));
        return;
    };
    let caps = cur_caps();
    let list = templates::all();
    if list.is_empty() {
        return;
    }
    let Ok(xml) = crate::os::fs::read_to_string(crate::ui_dir().join("vms-template.xml")) else { return };
    let content = widget_from_xml(&xml);
    DIALOG.with(|d| d.set(content));
    fit_dialog("vms.t.root", "vms.t.scroll", 560.0);
    let cached: Vec<bool> = if h.is_local() { list.iter().map(|t| templates::cached(&h, t).is_some()).collect() } else { vec![false; list.len()] };
    let names: Vec<String> = list.iter().zip(&cached).map(|(t, c)| format!("{}{}", t.name, if *c { "  (downloaded)" } else { "" })).collect();
    combo_fill(dw("vms.t.image"), &names, 0);
    ui::set_text(dw("vms.t.where"), &format!("On {}. Images are downloaded once into {}.", host_name(&host_id), short_path(&h.images_dir())));
    let keys = cloudinit::local_ssh_keys();
    ui::set_text(
        dw("vms.t.keyinfo"),
        &if keys.is_empty() { "No SSH public key in ~/.ssh: set a password, or make a key (ssh-keygen -t ed25519).".to_string() } else { format!("{} key(s) of ~/.ssh: {}", keys.len(), keys.iter().map(|k| k.split_whitespace().nth(2).unwrap_or("key").to_string()).collect::<Vec<_>>().join(", ")) },
    );
    if keys.is_empty() {
        unsafe { Rcheckbox_set_checked(dw("vms.t.key"), 0) };
    }
    ui::set_text(
        dw("vms.t.seedinfo"),
        &match caps.iso_tool() {
            Some(t) => format!("The cloud-init seed is an ISO made with {t}."),
            None => "No ISO tool on this host: the cloud-init seed is given to the VM as a FAT drive labelled cidata.".into(),
        },
    );
    ui::set_input_text(dw("vms.t.sshport"), &free_port(2222, &[]).to_string());
    let fill = move |i: i32| {
        let Some(t) = list.get(i.max(0) as usize) else { return };
        let n = defs_of(&host_id).iter().filter(|d| d.template == t.key).count() + 1;
        let name = format!("{}-{n}", t.key);
        ui::set_input_text(dw("vms.t.name"), &name);
        ui::set_input_text(dw("vms.t.hostname"), &name);
        ui::set_input_text(dw("vms.t.user"), t.user);
        ui::set_input_text(dw("vms.t.disk"), &t.min_disk_gib.max(20).to_string());
        let done = cached.get(i.max(0) as usize).copied().unwrap_or(false);
        ui::set_text(dw("vms.t.imageinfo"), &format!("{}{}", t.note, if done { " Already downloaded." } else { " Downloaded when you create the VM." }));
    };
    fill(0);
    on_combo(dw("vms.t.image"), fill);
    TPL.with(|t| *t.borrow_mut() = None);
    let result = crate::views::run_dialog_widget(content);
    DIALOG.with(|d| d.set(R_INVALID_ID));
    if result != 1 {
        return;
    }
    if let Some(form) = TPL.with(|t| t.borrow_mut().take()) {
        start_template_job(form);
    }
}

fn template_error(t: &str) {
    let e = dw("vms.t.error");
    ui::set_text(e, t);
    ui::visible(e, !t.is_empty());
}

fn template_validate() {
    let txt = |n: &str| ui::input_text(dw(n)).trim().to_string();
    let Some(t) = templates::all().get(combo_index(dw("vms.t.image")).max(0) as usize).cloned() else { return };
    let name = txt("vms.t.name");
    let hostname: String = txt("vms.t.hostname").chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' }).collect();
    let user = txt("vms.t.user");
    let password = ui::input_text(dw("vms.t.password"));
    let keys = if checked(dw("vms.t.key")) { cloudinit::local_ssh_keys() } else { Vec::new() };
    if name.is_empty() {
        template_error("Give the VM a name.");
        return;
    }
    if user.is_empty() || !user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        template_error("The user: letters, digits, _ or -.");
        return;
    }
    if password.is_empty() && keys.is_empty() {
        template_error("Set a password or log in with an SSH key: else nobody can log in.");
        return;
    }
    let cpus: u32 = txt("vms.t.cpus").parse().unwrap_or(0);
    let memory: u32 = txt("vms.t.mem").parse().unwrap_or(0);
    let disk_g: u64 = txt("vms.t.disk").parse().unwrap_or(0);
    let port: u16 = txt("vms.t.sshport").parse().unwrap_or(0);
    if cpus == 0 || memory < 256 || disk_g < t.min_disk_gib as u64 || port == 0 {
        template_error(&format!("vCPUs: 1 or more, memory: 256 MiB or more, disk: {} GiB or more, and an SSH port.", t.min_disk_gib));
        return;
    }
    let packages: Vec<String> = txt("vms.t.packages").split_whitespace().map(String::from).collect();
    let seed = cloudinit::Seed { hostname: if hostname.is_empty() { "vm".into() } else { hostname }, user, password, ssh_keys: keys, packages, ..Default::default() };
    TPL.with(|x| *x.borrow_mut() = Some(TemplateForm { t, name, seed, cpus, memory, disk: disk_g * 1073741824, port, start: checked(dw("vms.t.start")) }));
    crate::views::close_dialog(1);
}

fn start_template_job(f: TemplateForm) {
    let Some(h) = cur_host() else { return };
    let caps = cur_caps();
    let host_id = st(|s| s.host_id.clone());
    let job: Job = Arc::new(Mutex::new(JobInfo { title: format!("{} ({})", f.name, f.t.name), text: "Starting…".into(), frac: -1.0, ..Default::default() }));
    let job_id = crate::agents::uuid();
    st(|s| s.jobs.push((job_id, job.clone())));
    render_jobs();
    let (port, user, start) = (f.port, f.seed.user.clone(), f.start);
    spawn(move || {
        let r = (|| -> Result<VmDef, String> {
            // 1. the image (downloaded once)
            let image = match templates::cached(&h, &f.t) {
                Some(p) => p,
                None => {
                    job.lock().text = "Downloading the image…".into();
                    let dl = templates::start(h.clone(), caps.clone(), &f.t, || {});
                    job.lock().download = Some(dl.clone());
                    loop {
                        std::thread::sleep(Duration::from_millis(400));
                        let s = dl.snapshot();
                        {
                            let mut g = job.lock();
                            g.frac = if s.total > 0 { s.done as f32 / s.total as f32 } else { -1.0 };
                            g.text = format!("Downloading: {} of {}{}", vmcore::bytes(s.done as f64), if s.total > 0 { vmcore::bytes(s.total as f64) } else { "?".into() }, if s.bps > 0.0 { format!(" · {}", rate(s.bps)) } else { String::new() });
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
            let mut def = templates::new_vm(&f.t, &f.name, &id, f.port);
            def.host = host_id.clone();
            def.cpus = f.cpus;
            def.memory = f.memory;
            def.ssh_user = f.seed.user.clone();
            def.created_at = crate::agents::chrono_now();
            let p = Paths::of(&h, &id);
            h.mkdir(&p.dir)?;
            {
                let mut g = job.lock();
                g.text = "Making the disk…".into();
                g.frac = -1.0;
            }
            let disk = p.disk(0, "qcow2");
            img::overlay(&h, &caps, &image, &disk, f.disk)?;
            def.disks = vec![Disk { path: disk, format: "qcow2".into(), bus: "virtio".into() }];
            job.lock().text = "Writing the cloud-init seed…".into();
            let mut seed = f.seed.clone();
            seed.mac = if def.mac.is_empty() { vmcore::def::mac_for(&id) } else { def.mac.clone() };
            def.seed = cloudinit::build(&h, &caps, &seed, &id, &p.dir)?;
            def.validate()?;
            Ok(def)
        })();
        rt::post(move || {
            let mut g = job.lock();
            match r {
                Ok(def) => {
                    g.done = true;
                    g.frac = 1.0;
                    g.text = format!("Ready. SSH: ssh -p {port} {user}@127.0.0.1 (the first boot takes a minute or two)");
                    drop(g);
                    save_def(&def);
                    let key = format!("nx:{}", def.id);
                    select(&key);
                    if start {
                        later(move || vm_op("start", &key));
                    }
                }
                Err(e) => g.error = Some(e),
            }
            render_jobs();
            render_list();
        });
    });
}

// ---------- autostart, and what other menus use ----------

fn autostart_once() {
    if st(|s| s.autostarted || !s.loaded || s.host_id != LOCAL) {
        return;
    }
    st(|s| s.autostarted = true);
    autostart();
}

/// Starts the VMs of this machine marked "Start with Neximus" that are not running (in a thread). Run the first
/// time the menu reads the VMs of this machine; main.rs may call it at startup. UI thread.
pub fn autostart() {
    let caps = st(|s| s.caps.get(LOCAL).cloned());
    let defs: Vec<VmDef> = defs_of(LOCAL).into_iter().filter(|d| d.autostart).collect();
    if defs.is_empty() {
        return;
    }
    spawn(move || {
        let caps = caps.unwrap_or_else(|| host::detect(&Host::Local));
        for d in defs {
            if qemu::probe(&Host::Local, &d.id).is_none() {
                let r = qemu::start(&Host::Local, &d, &caps);
                let name = d.name.clone();
                rt::post(move || match r {
                    Ok(_) => toast(&format!("{name} started (autostart)")),
                    Err(e) => toast_error(&format!("{name} did not start: {e}")),
                });
            }
        }
        rt::post(|| refresh(true));
    });
}

/// The VMs of the host shown in the menu: (name, running, CPU % of its vCPUs). For the Monitor menu. UI thread.
#[allow(dead_code)] // for the Monitor menu
pub fn summary() -> Vec<(String, bool, f32)> {
    items().into_iter().map(|i| (i.name.clone(), i.running, st(|s| s.rates.get(&i.key).map(|r| r.cpu_pct_vm)).unwrap_or(0.0))).collect()
}

/// A terminal launch that runs `command` inside the VM `vm_id`, in `folder` (shared into the VM), over SSH. See the
/// top of this file. UI thread (it reads the store and the menu's connections).
pub fn sandbox_launch(vm_id: &str, folder: &str, command: &str) -> Result<Launch, String> {
    let d = def_of(vm_id).ok_or("No such VM.")?;
    let h = if d.host == LOCAL {
        Host::Local
    } else {
        st(|s| s.hosts.get(&d.host).cloned()).filter(|h| h.alive()).ok_or_else(|| format!("Connect to {} in the Virtual machines menu first.", host_name(&d.host)))?
    };
    let caps = st(|s| s.caps.get(&d.host).cloned()).unwrap_or_default();
    sandbox_launch_on(&h, &caps, &d, folder, command)
}

/// `sandbox_launch` for a VM and a host given (the web version keeps its own connections to the servers).
pub fn sandbox_launch_on(h: &Host, caps: &Caps, d: &VmDef, folder: &str, command: &str) -> Result<Launch, String> {
    if h.is_local() && qemu::probe(h, &d.id).is_none() {
        return Err(format!("{} is not running.", d.name));
    }
    let port = d.ssh_port().ok_or_else(|| format!("{} has no port forward to its SSH port (22).", d.name))?;
    if d.ssh_user.is_empty() {
        return Err(format!("Set the SSH user of {} (Settings tab).", d.name));
    }
    let folder = folder.trim_end_matches('/');
    let share = d
        .shared_folders
        .iter()
        .find(|s| folder == s.path.trim_end_matches('/') || folder.starts_with(&format!("{}/", s.path.trim_end_matches('/'))))
        .ok_or_else(|| format!("{folder} is not shared with {}: add it in Network › Shared folders (then restart the VM).", d.name))?;
    let rel = folder.strip_prefix(share.path.trim_end_matches('/')).unwrap_or("").trim_start_matches('/');
    let dir = if rel.is_empty() { share.mount.clone() } else { format!("{}/{rel}", share.mount.trim_end_matches('/')) };
    let kind = qemu::share_kind(caps);
    let script = sandbox_script(&share.mount, &qemu::mount_command(kind, &share.tag, &share.mount), &dir, command);
    let local_dir = Paths::of(&Host::Local, &d.id).dir;
    let _ = crate::os::fs::create_dir_all(&local_dir);
    serial::ssh_launch(h, port, &d.ssh_user, &format!("{local_dir}/known_hosts"), Some(&script), &format!("{command} in {} ({dir})\r\n", d.name))
}

/// What runs in the guest for a sandboxed agent: the share mounted if it is not, then the command in the folder.
fn sandbox_script(mount: &str, mount_cmd: &str, dir: &str, command: &str) -> String {
    let inner = format!("cd {} && exec {}", vmcore::sh_quote(dir), command);
    format!("mountpoint -q {m} || {mount_cmd}; exec \"${{SHELL:-/bin/sh}}\" -lc {}", vmcore::sh_quote(&inner), m = vmcore::sh_quote(mount))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_typed() {
        let f = parse_forward("8080:80").unwrap();
        assert_eq!((f.proto.as_str(), f.host_port, f.guest_port, f.host_addr.as_str()), ("tcp", 8080, 80, ""));
        let f = parse_forward("udp 5353:53").unwrap();
        assert_eq!((f.proto.as_str(), f.host_port, f.guest_port), ("udp", 5353, 53));
        let f = parse_forward("0.0.0.0:8443:443").unwrap();
        assert_eq!(f.host_addr, "0.0.0.0");
        let f = parse_forward("tcp 2222 -> 22").unwrap();
        assert_eq!((f.host_port, f.guest_port), (2222, 22));
        assert!(parse_forward("web").is_none());
    }

    #[test]
    fn sandbox_command() {
        let s = sandbox_script("/mnt/p", "sudo mount -t 9p p /mnt/p", "/mnt/p/sub dir", "claude --resume");
        assert_eq!(s, "mountpoint -q /mnt/p || sudo mount -t 9p p /mnt/p; exec \"${SHELL:-/bin/sh}\" -lc 'cd '\\''/mnt/p/sub dir'\\'' && exec claude --resume'");
    }
}
