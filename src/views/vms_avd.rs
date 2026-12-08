//! The Android (AVD) tab of the Virtual machines menu (ui/vms_avd.xml): the AVDs of this machine and the devices adb
//! sees, in one list; making, editing, copying, renaming, wiping and deleting AVDs; starting the emulator (cold,
//! wiped, headless, GPU mode, port) and stopping it; the system images (download and remove as jobs with progress);
//! and the tools for a running device: install an APK (file picker or drop), live logcat with filters, a screen made
//! of screenshots (a click taps, the wheel swipes, the system keys, typing), adb shell in a terminal, snapshots.
//!
//! Always the machine running Neximus (vms.rs hides its SSH host picker meanwhile). The work is done by
//! `vmcore::avd` (src/vms/avd/), whose functions block: they run in threads here. The devices are polled every 3 s,
//! only while this tab is shown; logcat and the live screen run only while their tab is shown.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::vmcore::avd::{self as core, adb, avds, emu, images, jobs, sdk, SdkInfo};
use super::{checked, chip, combo_fill, combo_index, enable, gib, ld, on_combo, short_path, spawn, toast, toast_error};
use crate::app;
use crate::remote::lively::{self, CardHooks};
use crate::views::bulk::{self, Action, List, Worker};
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use adb::{LogLine, LogcatFilter, Snapshot};
use avds::{Avd, AvdHw, AvdSpec, DeviceProfile};
use emu::{Kind as RunKind, Running, StartOpts};
use images::SysImage;
use parking_lot::Mutex;
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Seconds between two polls of the AVDs and devices (while the tab is shown).
const POLL: f64 = 3.0;
/// Logcat lines kept in memory (the filters and Save work on them).
const LOG_KEEP: usize = 20_000;
/// Lines written again into the view when a filter changes.
const LOG_REDRAW: usize = 3_000;
/// The tabs of the right side.
const TABS: [&str; 6] = ["Overview", "Screen", "Logcat", "Shell", "Snapshots", "Settings"];
const TAB_OVERVIEW: i32 = 0;
const TAB_SCREEN: i32 = 1;
const TAB_LOGCAT: i32 = 2;
const TAB_SHELL: i32 = 3;
const TAB_SNAPS: i32 = 4;
const TAB_SETTINGS: i32 = 5;
const LEVELS: [&str; 7] = ["", "V", "D", "I", "W", "E", "F"];
/// The GPU choices of a start: "" keeps the AVD's own setting.
const START_GPU: [&str; 4] = ["", "auto", "host", "swiftshader_indirect"];
const IMAGES: &str = "images";

/// A logcat running for the device shown: its lines arrive in `queue` from a thread.
struct LogRun {
    serial: String,
    stop: Arc<AtomicBool>,
    queue: Arc<Mutex<Vec<LogLine>>>,
    ended: Arc<Mutex<Option<String>>>,
}

#[derive(Default)]
struct St {
    active: bool,
    sdk: Option<SdkInfo>,
    avds: Vec<Avd>,
    running: Vec<Running>,
    installed: Vec<SysImage>,
    loaded: bool,
    polling: bool,
    last_poll: Option<Instant>,
    /// the emulator log of the AVD shown (read with each poll)
    log_tail: String,
    /// "avd:NAME", "dev:SERIAL", or "images" (the system images)
    selected: Option<String>,
    /// phone width: the right side is shown instead of the list
    detail_open: bool,
    filter: String,
    list_sig: String,
    detail_sig: String,
    images_sig: String,
    jobs_sig: String,
    busy: HashMap<String, String>,
    /// start options per AVD (the Overview's checkboxes)
    start: HashMap<String, StartOpts>,
    // the system images
    available: Option<Vec<SysImage>>,
    avail_error: Option<String>,
    avail_loading: bool,
    img_api: String,
    img_tag: String,
    img_abi: Option<String>,
    img_installed: bool,
    /// jobs started here: their end is told with a toast
    watched: HashSet<String>,
    // the screen
    shot_serial: String,
    shot_png: Vec<u8>,
    shot_size: (i32, i32),
    shot_tex: Option<Rid>,
    shot_busy: bool,
    shot_auto: bool,
    shot_at: Option<Instant>,
    shot_info: String,
    shot_fit: (f32, f32),
    // logcat
    log: Option<LogRun>,
    log_serial: String,
    log_lines: VecDeque<LogLine>,
    log_paused: bool,
    log_filter: LogcatFilter,
    log_note: String,
    log_view: Option<Rc<TermView>>,
    // adb shell
    shells: HashMap<String, Arc<Session>>,
    shell_view: Option<Rc<TermView>>,
    // snapshots
    snaps: Vec<Snapshot>,
    snaps_for: String,
    snap_note: String,
    // the create dialog
    devices: Option<Result<Vec<DeviceProfile>, String>>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
    /// the create dialog's form: the devices of the chosen category, the images listed, the last automatic name
    static FORM: RefCell<Form> = RefCell::new(Form::default());
}

#[derive(Default)]
struct Form {
    devices: Vec<DeviceProfile>,
    images: Vec<SysImage>,
    auto_name: String,
    spec: Option<(AvdSpec, bool)>,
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
    let r = root();
    if r == R_INVALID_ID {
        return R_INVALID_ID;
    }
    find(r, name)
}

fn dw(name: &str) -> Rid {
    super::dw(name)
}

fn filling() -> bool {
    super::st(|s| s.filling)
}

/// Whether the tab is on screen (the Virtual machines menu shown, on its Android tab).
fn visible() -> bool {
    root() != R_INVALID_ID && st(|s| s.active) && super::visible()
}

fn cur_sdk() -> Option<SdkInfo> {
    st(|s| s.sdk.clone())
}

fn ok_or_toast(r: Result<String, String>) {
    match r {
        Ok(t) if !t.is_empty() => toast(&t),
        Ok(_) => {}
        Err(e) => toast_error(&e),
    }
}

/// A size in MiB as text (0 = none).
fn mib(v: u64) -> String {
    if v == 0 {
        "none".into()
    } else {
        gib(v)
    }
}

// ---------- public, for vms.rs ----------

/// Builds the tab into `host` the first time; refreshes it after.
pub(super) fn show(host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    st(|s| s.active = true);
    if root() == R_INVALID_ID {
        let file = crate::ui_dir().join("vms_avd.xml");
        let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
        if r == R_INVALID_ID {
            return;
        }
        unsafe { Rwidget_add_child(host, r) };
        ROOT.with(|x| x.set(r));
        build();
    }
    st(|s| {
        s.list_sig.clear();
        s.detail_sig.clear();
    });
    render();
    refresh(true);
    tab_opened();
}

/// The tab is shown (true) or left for the VMs (false): polling, logcat and the live screen run only while shown.
pub(super) fn set_active(on: bool) {
    st(|s| s.active = on);
    if !on {
        stop_logcat();
    }
}

/// A phone-width window showing an AVD or the images: vms.rs hides its bars to give the height to it.
pub(super) fn detail_shown() -> bool {
    st(|s| s.detail_open && s.selected.is_some())
}

/// "+ New" of the top bar while the tab is shown.
pub(super) fn action() {
    rt::later(0.0, create_dialog);
}

/// The note in the host bar: this machine, the SDK, KVM.
pub(super) fn host_note() -> String {
    let Some(s) = cur_sdk() else { return "This machine · looking for the Android SDK…".into() };
    let mut v = vec!["This machine".to_string(), if s.root_exists { "Android SDK".to_string() } else { "no Android SDK".to_string() }];
    v.push(s.host_abi.clone());
    if s.kvm.access {
        v.push("KVM".into());
    }
    if !s.display {
        v.push("no display: headless only".into());
    }
    v.join(" · ")
}

/// The tooltip of the host bar's note: where the SDK and the AVDs are.
pub(super) fn host_tip() -> String {
    cur_sdk().map(|s| format!("AVDs always run on the machine running Neximus.\nSDK: {}\nAVDs: {}", short_path(&s.root.to_string_lossy()), short_path(&s.avd_home.to_string_lossy()))).unwrap_or_default()
}

/// The list and the right side, or (phone) one of them; vms.rs calls it with its own.
pub(super) fn apply_stack() {
    if root() == R_INVALID_ID {
        return;
    }
    let narrow = super::st(|s| s.narrow);
    let open = detail_shown();
    ui::visible(w("avd.side"), !narrow || !open);
    ui::visible(w("avd.main"), !narrow || open);
    ui::visible(w("avd.back"), narrow);
    ui::visible(w("avd.i.back"), narrow);
}

// ---------- building ----------

fn build() {
    let log = TermView::new(w("avd.log"));
    let term = TermView::new(w("avd.term"));
    st(|s| {
        s.log_view = Some(log);
        s.shell_view = Some(term);
        s.img_installed = false;
    });
    ui::on_text_changed(w("avd.search"), |t| {
        st(|s| {
            s.filter = t.to_lowercase();
            s.list_sig.clear();
        });
        render_list();
    });
    register_bulk();
    bulk::keys(BULK, w("avd.side"));
    ui::on_tab_changed(w("avd.tabs"), |_| {
        st(|s| s.detail_sig.clear());
        render_detail();
        tab_opened();
    });
    crate::views::responsive::tab_picker(w("avd.tabpick"), w("avd.tabs"), &TABS, 1000.0);
    // the system images' filters
    for name in ["avd.i.api", "avd.i.tag", "avd.i.abi"] {
        let n = name.to_string();
        on_combo(w(name), move |i| {
            if filling() {
                return;
            }
            image_filter(&n, i);
        });
    }
    ui::on_check(w("avd.i.inst"), |on| {
        st(|s| {
            s.img_installed = on;
            s.images_sig.clear();
        });
        render_images();
    });
    // the screen
    ui::on_check(w("avd.s.auto"), |on| {
        st(|s| s.shot_auto = on);
        if on {
            take_shot();
        }
    });
    ui::on_text_committed(w("avd.s.text"), |_| type_text());
    bind_screen();
    // logcat's filters: the lines kept are written again with them
    on_combo(w("avd.l.level"), |i| {
        st(|s| s.log_filter.level = LEVELS.get(i.max(0) as usize).copied().unwrap_or("").to_string());
        redraw_log();
    });
    ui::on_text_changed(w("avd.l.tag"), |t| {
        st(|s| s.log_filter.tag = t.trim().to_string());
        redraw_log();
    });
    ui::on_text_changed(w("avd.l.text"), |t| {
        st(|s| s.log_filter.text = t.trim().to_string());
        redraw_log();
    });
    bind_drop();
    if !BOUND.with(|b| b.replace(true)) {
        bind_actions();
        rt::every(0.5, tick);
    }
    apply_stack();
}

/// .apk files dropped on the right side (or on a running device's card) install on that device.
fn bind_drop() {
    lively::on_drop(w("avd.main"), |d| {
        let apks = lively::files_with(&d.paths, &[".apk"]);
        if !d.kind.is_empty() {
            return false;
        }
        if d.dropped() {
            match (selected_serial(), apks.first()) {
                (Some(s), Some(p)) => {
                    let (s, p) = (s.serial.clone(), p.clone());
                    rt::later(0.0, move || install_apk_file(&s, &p));
                }
                (None, _) => toast_error("Choose a running emulator or a connected device first, then drop the .apk on it."),
                (_, None) => toast_error("Drop an .apk file to install it."),
            }
        }
        true
    });
}

fn bind_actions() {
    rt::on("avd.refresh", || {
        st(|s| {
            s.list_sig.clear();
            s.detail_sig.clear();
        });
        refresh(true);
    });
    rt::on("avd.new", || super::later(create_dialog));
    rt::on("avd.images", || select(IMAGES));
    rt::on_arg("avd.select", |key, _| select(key));
    rt::on("avd.back", || {
        st(|s| s.detail_open = false);
        apply_stack();
        super::apply_stack();
    });
    rt::on_arg("avd.do", |arg, _| {
        let (op, key) = arg.split_once('|').unwrap_or((arg, ""));
        let key = if key.is_empty() { st(|s| s.selected.clone()).unwrap_or_default() } else { key.to_string() };
        let op = op.to_string();
        rt::later(0.0, move || op_on(&op, &key));
    });
    // a tab of the right side by its number (also for scripted checks: NEXIMUS_INPUT "action:avd.tab:2")
    rt::on_arg("avd.tab", |i, _| {
        set_tab(i.parse().unwrap_or(0));
        st(|s| s.detail_sig.clear());
        render_detail();
        tab_opened();
    });
    rt::on("avd.sdk.install", || {
        crate::views::help::install_deps(&["android-sdk", "android-emulator"], "Android SDK + emulator (for the AVD Manager)");
        toast("The install runs in Help › Dependencies. The AVD tab looks for the SDK again when you come back.");
    });
    rt::on("avd.o.start", || {
        if let Some(name) = selected_avd_name() {
            rt::later(0.0, move || start_avd(&name));
        }
    });
    rt::on("avd.e.save", save_settings);
    // the jobs
    rt::on_arg("avd.job.cancel", |id, _| {
        jobs::cancel(id);
    });
    rt::on_arg("avd.job.close", |id, _| {
        jobs::close(id);
        st(|s| s.jobs_sig.clear());
        render_jobs();
    });
    // the system images
    rt::on("avd.i.reload", || load_available(true));
    rt::on("avd.i.licence", || super::later(show_licence));
    rt::on_arg("avd.i.install", |pkg, _| {
        let pkg = pkg.to_string();
        rt::later(0.0, move || install_image(&pkg));
    });
    rt::on_arg("avd.i.remove", |pkg, _| {
        let pkg = pkg.to_string();
        rt::later(0.0, move || remove_image(&pkg));
    });
    // the screen
    rt::on("avd.s.shot", take_shot);
    rt::on_arg("avd.s.key", |k, _| send_key(k));
    rt::on("avd.s.type", type_text);
    rt::on("avd.s.save", || super::later(save_shot));
    // logcat
    rt::on("avd.l.pause", || {
        let paused = st(|s| {
            s.log_paused = !s.log_paused;
            s.log_paused
        });
        ui::set_text(w("avd.l.pause"), if paused { "\u{f04b} Resume" } else { "\u{f04c} Pause" });
        if !paused {
            redraw_log();
        }
        log_info();
    });
    rt::on("avd.l.clear", clear_log);
    rt::on("avd.l.save", || super::later(save_log));
    // the shell
    rt::on("avd.t.open", open_shell);
    rt::on("avd.t.close", || {
        if let Some(s) = selected_serial() {
            if let Some(sess) = st(|x| x.shells.remove(&s.serial)) {
                sess.stop();
            }
        }
        show_shell();
    });
    rt::on("avd.t.copy", || {
        if let Some(t) = st(|s| s.shell_view.clone()) {
            if !t.copy() {
                if let Some(s) = t.session() {
                    ui::clipboard_set(&s.text(2000));
                }
            }
            toast("Copied");
        }
    });
    // snapshots
    rt::on("avd.n.save", || super::later(save_snapshot));
    rt::on("avd.n.list", load_snapshots);
    rt::on_arg("avd.n.op", |arg, _| {
        let (op, name) = arg.split_once('|').unwrap_or((arg, ""));
        let (op, name) = (op.to_string(), name.to_string());
        rt::later(0.0, move || snapshot_op(&op, &name));
    });
    // the create dialog
    rt::on("avd.c.create", create_validate);
    rt::on("avd.c.images", || {
        crate::views::close_dialog(0);
        rt::later(0.0, || select(IMAGES));
    });
}

// ---------- polling ----------

/// Reads the SDK, the AVDs, the running emulators and devices and the installed images (in a thread). `force`: even
/// when a poll ran a moment ago.
fn refresh(force: bool) {
    if st(|s| s.polling) {
        return;
    }
    if !force && st(|s| s.last_poll.is_some_and(|t| t.elapsed().as_secs_f64() < POLL)) {
        return;
    }
    let shown = selected_avd_name();
    st(|s| {
        s.polling = true;
        s.last_poll = Some(Instant::now());
    });
    spawn(move || {
        let sdk = sdk::detect();
        let mut list = avds::list(&sdk);
        let running = if sdk.adb.is_some() { emu::running(&sdk) } else { Vec::new() };
        avds::attach_running(&mut list, &running);
        let installed = images::installed(&sdk);
        let tail = shown.map(|n| emu::log_tail(&sdk, &n, 14)).unwrap_or_default();
        rt::post(move || apply_poll(sdk, list, running, installed, tail));
    });
}

fn apply_poll(sdk: SdkInfo, list: Vec<Avd>, running: Vec<Running>, installed: Vec<SysImage>, tail: String) {
    st(|s| {
        s.sdk = Some(sdk);
        s.avds = list;
        s.running = running;
        s.installed = installed;
        s.log_tail = tail;
        s.loaded = true;
        s.polling = false;
        // a device that went away: nothing to show any more
        if let Some(k) = s.selected.clone() {
            let gone = match k.split_once(':') {
                Some(("avd", n)) => !s.avds.iter().any(|a| a.name == n),
                Some(("dev", serial)) => !s.running.iter().any(|r| r.serial == serial),
                _ => false,
            };
            if gone && !s.busy.contains_key(&k) {
                s.selected = None;
            }
        }
    });
    if root() == R_INVALID_ID {
        return;
    }
    render();
    super::render_bar();
}

fn tick() -> bool {
    if root() == R_INVALID_ID {
        return true;
    }
    let shown = visible();
    if shown {
        refresh(false);
    }
    jobs_tick();
    logcat_tick(shown);
    if shown && active_tab() == TAB_SCREEN && st(|s| s.shot_auto && !s.shot_busy && s.shot_at.is_none_or(|t| t.elapsed().as_secs_f64() >= 1.0)) {
        take_shot();
    }
    if shown && active_tab() == TAB_SCREEN {
        fit_screen();
    }
    true
}

// ---------- the list ----------

fn running_of<'a>(a: &Avd, running: &'a [Running]) -> Option<&'a Running> {
    let serial = a.running_serial.as_deref()?;
    running.iter().find(|r| r.serial == serial)
}

/// The rows of "Devices": physical devices, and emulators that are not one of the AVDs listed.
fn devices_listed(avds: &[Avd], running: &[Running]) -> Vec<Running> {
    running.iter().filter(|r| r.kind == RunKind::Device || r.avd.as_ref().is_none_or(|n| !avds.iter().any(|a| &a.name == n))).cloned().collect()
}

/// (state text, colour) of an AVD.
fn avd_state(a: &Avd, r: Option<&Running>, busy: Option<&String>) -> (String, String) {
    if let Some(b) = busy {
        return (b.clone(), ld("#2563EB", "#4DA3FF"));
    }
    if a.pid.is_some() || r.is_some() {
        return if r.is_some_and(|r| r.booted) { ("running".into(), ld("#059669", "#34D399")) } else { ("booting…".into(), ld("#2563EB", "#4DA3FF")) };
    }
    if a.broken.is_some() {
        return ("needs attention".into(), ld("#B45309", "#FBBF24"));
    }
    ("stopped".into(), ld("#64748B", "#64748F"))
}

/// (state text, colour) of a device.
fn dev_state(r: &Running) -> (String, String) {
    match r.state.as_str() {
        "device" if r.booted => ("ready".into(), ld("#059669", "#34D399")),
        "device" | "starting" | "offline" => ("booting…".into(), ld("#2563EB", "#4DA3FF")),
        "unauthorized" => ("unauthorized".into(), ld("#B45309", "#FBBF24")),
        other => (other.to_string(), ld("#DC2626", "#F87171")),
    }
}

fn pill(text: &str, color: &str) -> String {
    format!(r#"<Border Background="{color}26" BorderColor="{color}66" BorderWidth="1" CornerRadius="9" Padding="8,1" Slot.VAlign="Center"><Label Text="{}" Color="{color}" TextSize="11"/></Border>"#, esc(text))
}

fn render_list() {
    if root() == R_INVALID_ID {
        return;
    }
    let (avds, running, filter, selected, busy, loaded) = st(|s| (s.avds.clone(), s.running.clone(), s.filter.clone(), s.selected.clone(), s.busy.clone(), s.loaded));
    let matches = |t: &str| filter.is_empty() || t.to_lowercase().contains(&filter);
    let shown: Vec<&Avd> = avds.iter().filter(|a| matches(&format!("{} {} {} API {} {} {} {}", a.name, a.display_name, a.android_name, a.api, a.tag_label, a.abi, a.device_name))).collect();
    let devs: Vec<Running> = devices_listed(&avds, &running).into_iter().filter(|r| matches(&format!("{} {} {} {}", r.serial, r.model, r.state, r.avd.clone().unwrap_or_default()))).collect();
    let up = avds.iter().filter(|a| a.pid.is_some() || a.running_serial.is_some()).count();
    ui::set_text(w("avd.count"), &format!("{} AVDs · {} running · {} devices", avds.len(), up, devs.iter().filter(|r| r.kind == RunKind::Device).count()));
    // the bulk bar: every AVD, the ones the search shows (devices are not selected: they are not ours to delete)
    bulk::update(BULK, avds.iter().map(|a| (format!("avd:{}", a.name), if a.display_name.is_empty() { a.name.clone() } else { a.display_name.clone() })).collect(), shown.iter().map(|a| format!("avd:{}", a.name)).collect());
    let mut chosen = bulk::selected(BULK);
    chosen.sort();
    let sig = format!("{:?}|{:?}|{}|{:?}|{:?}|{}|{}|{:?}", shown, devs, filter, selected, busy, loaded, ui::app_is_dark(), chosen);
    if st(|s| s.list_sig == sig) || lively::editing() {
        return;
    }
    st(|s| s.list_sig = sig);
    bulk::draw_bar(BULK, w("avd.bulk"));
    let list = w("avd.list");
    ui::clear(list);
    if !loaded {
        ui::add_xml(list, &crate::views::motion::skeleton_xml(3));
        return;
    }
    if shown.is_empty() {
        let text = if !filter.is_empty() {
            "No AVD matches the search."
        } else if cur_sdk().is_some_and(|s| !s.ok_for.create) {
            "No AVD yet. Install the Android SDK first (above), then make one with + New AVD."
        } else {
            "No AVD yet. Make one with + New AVD (it needs a system image: System images)."
        };
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(text)));
    }
    for a in &shown {
        let key = format!("avd:{}", a.name);
        let c = ui::add_xml(list, &avd_card(a, running_of(a, &running), selected.as_deref() == Some(key.as_str()), busy.get(&key)));
        hook_card(c, &key);
    }
    if !devs.is_empty() {
        ui::add_xml(list, r#"<Label Text="Devices" Class="dim" Slot.Padding="0,6,0,0"/>"#);
        for r in &devs {
            let key = format!("dev:{}", r.serial);
            let c = ui::add_xml(list, &dev_card(r, selected.as_deref() == Some(key.as_str())));
            hook_card(c, &key);
        }
    }
    lively::apply_busy();
}

fn hook_card(c: Rid, key: &str) {
    let k = key.to_string();
    let hooks = CardHooks::new().menu(move |_, _| card_menu(&k));
    lively::card(c, if key.starts_with("avd:") { hooks.click(bulk::card_click(BULK, key)) } else { hooks });
    let k2 = key.to_string();
    lively::on_drop(c, move |d| {
        if !d.kind.is_empty() {
            return false;
        }
        if d.dropped() {
            let apks = lively::files_with(&d.paths, &[".apk"]);
            let k = k2.clone();
            rt::later(0.0, move || match (serial_of_key(&k), apks.first()) {
                (Some(s), Some(p)) => install_apk_file(&s, p),
                (None, _) => toast_error("Start the emulator first: an .apk installs on a running device."),
                (_, None) => toast_error("Drop an .apk file to install it."),
            });
        }
        true
    });
}

fn avd_card(a: &Avd, r: Option<&Running>, selected: bool, busy: Option<&String>) -> String {
    let key = esc(&format!("avd:{}", a.name));
    let (state, color) = avd_state(a, r, busy);
    let up = a.pid.is_some() || r.is_some();
    let toggle = if up {
        format!(r#"<Button Name="avd.tg:{key}" Text="&#xf04d;" Style="Flat" Width="30" Tooltip="Stop the emulator" OnClicked="avd.do:stop|{key}"/>"#)
    } else {
        format!(r#"<Button Name="avd.tg:{key}" Text="&#xf04b;" Style="Flat" Width="30" Tooltip="Start the emulator" OnClicked="avd.do:start|{key}"/>"#)
    };
    let detail = [a.tag_label.as_str(), a.abi.as_str(), a.device_name.as_str()].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
    let api = if a.api.is_empty() { "unknown image".to_string() } else { format!("{} · API {}", a.android_name, a.api) };
    format!(
        r#"<Border Class="card{sel}" Padding="10,8">
  <VBox Spacing="5">
    <HBox Spacing="8">
      {check}<Label Text="&#xe70e;" Color="{color}" Slot.VAlign="Center"/>
      <Button Name="avd.vname:{key}" Text="{name}" Style="Flat" TextAlign="Left" Tooltip="Show this AVD · right-click for more" OnClicked="avd.select:{key}" Slot.Fill="1" Slot.VAlign="Center"/>
      {pill}
    </HBox>
    <HBox Spacing="6">
      <Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Text="{api}" Class="dim" TextSize="10"/></Border>
      <Label Class="dim" Text="{detail}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/>
    </HBox>
    <HBox Spacing="2">
      {toggle}
      <Button Text="&#xf10b;" Style="Flat" Width="30" Tooltip="Screen" OnClicked="avd.do:screen|{key}"/>
      <Button Text="&#xf03a;" Style="Flat" Width="30" Tooltip="Logcat" OnClicked="avd.do:logcat|{key}"/>
      <Button Text="&#xf120;" Style="Flat" Width="30" Tooltip="adb shell" OnClicked="avd.do:shell|{key}"/>
      <Spacer Slot.Fill="1"/>
      <Label Class="mono" Text="{mem}" Slot.VAlign="Center"/>
      <Button Text="&#xf141;" Style="Flat" Width="30" Tooltip="More" OnClicked="avd.do:menu|{key}"/>
    </HBox>
  </VBox>
</Border>"#,
        sel = if selected || bulk::is_selected(BULK, &format!("avd:{}", a.name)) { " selected" } else { "" },
        check = bulk::check_xml(BULK, &format!("avd:{}", a.name)),
        name = esc(if a.display_name.is_empty() { &a.name } else { &a.display_name }),
        pill = pill(&state, &color),
        api = esc(&api),
        detail = esc(&detail),
        mem = esc(&gib(a.ram_mb)),
    )
}

fn dev_card(r: &Running, selected: bool) -> String {
    let key = esc(&format!("dev:{}", r.serial));
    let (state, color) = dev_state(r);
    let (icon, kind) = match r.kind {
        RunKind::Emulator => ("&#xe70e;", "emulator".to_string()),
        RunKind::Device if r.serial.contains(':') => ("&#xf1eb;", "Wi-Fi device".to_string()),
        RunKind::Device => ("&#xf10b;", "USB device".to_string()),
    };
    let name = if !r.model.is_empty() { r.model.replace('_', " ") } else { r.avd.clone().unwrap_or_else(|| r.serial.clone()) };
    let stop = if r.kind == RunKind::Emulator { format!(r#"<Button Text="&#xf04d;" Style="Flat" Width="30" Tooltip="Stop the emulator" OnClicked="avd.do:stop|{key}"/>"#) } else { String::new() };
    format!(
        r#"<Border Class="card{sel}" Padding="10,8">
  <VBox Spacing="5">
    <HBox Spacing="8">
      <Label Text="{icon}" Color="{color}" Slot.VAlign="Center"/>
      <Button Text="{name}" Style="Flat" TextAlign="Left" Tooltip="Show this device" OnClicked="avd.select:{key}" Slot.Fill="1" Slot.VAlign="Center"/>
      {pill}
    </HBox>
    <HBox Spacing="6">
      <Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Text="{kind}" Class="dim" TextSize="10"/></Border>
      <Label Class="mono" Text="{serial}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/>
    </HBox>
    <HBox Spacing="2">
      {stop}
      <Button Text="&#xf10b;" Style="Flat" Width="30" Tooltip="Screen" OnClicked="avd.do:screen|{key}"/>
      <Button Text="&#xf03a;" Style="Flat" Width="30" Tooltip="Logcat" OnClicked="avd.do:logcat|{key}"/>
      <Button Text="&#xf120;" Style="Flat" Width="30" Tooltip="adb shell" OnClicked="avd.do:shell|{key}"/>
    </HBox>
  </VBox>
</Border>"#,
        sel = if selected { " selected" } else { "" },
        name = esc(&name),
        pill = pill(&state, &color),
        kind = esc(&kind),
        serial = esc(&r.serial),
    )
}

fn card_menu(key: &str) {
    let k = esc(key);
    let mut items: Vec<(&str, String)> = Vec::new();
    match find_avd(key) {
        Some(a) => {
            let up = a.pid.is_some() || a.running_serial.is_some();
            if up {
                items.push(("Stop", format!("avd.do:stop|{k}")));
                items.push(("Install APK…", format!("avd.do:apk|{k}")));
            } else {
                items.push(("Start", format!("avd.do:start|{k}")));
                items.push(("Cold boot", format!("avd.do:cold|{k}")));
                items.push(("Start headless", format!("avd.do:headless|{k}")));
            }
            items.push(("-", String::new()));
            items.push(("Screen", format!("avd.do:screen|{k}")));
            items.push(("Logcat", format!("avd.do:logcat|{k}")));
            items.push(("adb shell", format!("avd.do:shell|{k}")));
            items.push(("-", String::new()));
            items.push(("Edit hardware…", format!("avd.do:edit|{k}")));
            items.push(("Duplicate…", format!("avd.do:duplicate|{k}")));
            items.push(("Rename…", if up { String::new() } else { format!("avd.do:rename|{k}") }));
            items.push(("Show on disk", format!("avd.do:folder|{k}")));
            items.push(("-", String::new()));
            items.push(("Wipe data…", if up { String::new() } else { format!("avd.do:wipe|{k}") }));
            items.push(("Delete…", if up { String::new() } else { format!("avd.do:delete|{k}") }));
        }
        None => {
            items.push(("Screen", format!("avd.do:screen|{k}")));
            items.push(("Logcat", format!("avd.do:logcat|{k}")));
            items.push(("adb shell", format!("avd.do:shell|{k}")));
            items.push(("Install APK…", format!("avd.do:apk|{k}")));
            if key.starts_with("dev:emulator-") {
                items.push(("-", String::new()));
                items.push(("Stop", format!("avd.do:stop|{k}")));
            }
        }
    }
    let (mut x, mut y) = (0.0f32, 0.0f32);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    ui::context_menu(app::window(), x, y, &items);
}

fn render_jobs() {
    if root() == R_INVALID_ID {
        return;
    }
    let list = jobs::list();
    let b = w("avd.jobs");
    ui::clear(b);
    ui::visible(b, !list.is_empty());
    for j in &list {
        ui::add_xml(b, &job_xml(j, true));
    }
}

fn job_xml(j: &jobs::JobInfo, title: bool) -> String {
    let (cls, text) = match &j.error {
        Some(e) => (if j.cancelled { "dim" } else { "bad" }, e.clone()),
        None if j.done => ("good", if j.text.is_empty() { "Done.".to_string() } else { format!("Done. {}", j.text) }),
        None => ("dim", j.text.clone()),
    };
    let bar = if !j.done { format!(r#"<ProgressBar Value="{:.3}" Slot.VAlign="Center" Slot.Fill="1"/>"#, j.percent.map(|p| p as f32 / 100.0).unwrap_or(0.02)) } else { r#"<Spacer Slot.Fill="1"/>"#.to_string() };
    let pct = match (j.done, j.percent) {
        (false, Some(p)) => format!(r#"<Label Class="mono" Text="{p}%" Slot.VAlign="Center"/>"#),
        _ => String::new(),
    };
    let button = if j.done {
        format!(r#"<Button Text="&#xf00d;" Style="Flat" Width="28" Tooltip="Close" OnClicked="avd.job.close:{}"/>"#, esc(&j.id))
    } else {
        format!(r#"<Button Text="Cancel" Style="Flat" Class="danger" OnClicked="avd.job.cancel:{}"/>"#, esc(&j.id))
    };
    let head = if title { format!(r#"<Label Text="{}" TextSize="13" Wrap="true"/>"#, esc(&j.title)) } else { String::new() };
    format!(r#"<Border Class="card" Padding="10,8"><VBox Spacing="4">{head}<HBox Spacing="6">{bar}{pct}{button}</HBox><Label Class="{cls}" Wrap="true" Text="{}"/></VBox></Border>"#, esc(&text))
}

/// Jobs: redrawn while they change; the end of one started here is told and the lists are read again.
fn jobs_tick() {
    let list = jobs::list();
    let sig = format!("{:?}{}", list.iter().map(|j| (&j.id, j.percent, &j.text, j.done)).collect::<Vec<_>>(), ui::app_is_dark());
    if st(|s| s.jobs_sig == sig) {
        return;
    }
    st(|s| {
        s.jobs_sig = sig;
        s.images_sig.clear();
    });
    render_jobs();
    let ended: Vec<jobs::JobInfo> = st(|s| {
        let done: Vec<jobs::JobInfo> = list.iter().filter(|j| j.done && s.watched.contains(&j.id)).cloned().collect();
        for j in &done {
            s.watched.remove(&j.id);
        }
        done
    });
    for j in &ended {
        match (&j.error, j.cancelled) {
            (_, true) => toast(&format!("{}: cancelled", j.title)),
            (Some(e), _) => toast_error(&format!("{}: {e}", j.title)),
            (None, _) => crate::views::motion::toast_ok(&format!("{}: done", j.title)),
        }
    }
    if !ended.is_empty() {
        refresh(true);
        if ended.iter().any(|j| j.kind.starts_with("image-")) {
            // the installed marks of the available list
            st(|s| {
                if let Some(av) = s.available.as_mut() {
                    for j in &ended {
                        if let Some(i) = av.iter_mut().find(|i| i.pkg == j.target) {
                            if j.ok {
                                i.installed = j.kind == "image-install";
                            }
                        }
                    }
                }
            });
        }
    }
    if st(|s| s.selected.as_deref() == Some(IMAGES)) {
        render_images();
    }
}

// ---------- selection ----------

fn find_avd(key: &str) -> Option<Avd> {
    let name = key.strip_prefix("avd:")?;
    st(|s| s.avds.iter().find(|a| a.name == name).cloned())
}

fn selected_avd_name() -> Option<String> {
    st(|s| s.selected.as_deref().and_then(|k| k.strip_prefix("avd:")).map(String::from))
}

/// The adb serial behind a list key: a running AVD's emulator, or the device itself.
fn serial_of_key(key: &str) -> Option<String> {
    if let Some(serial) = key.strip_prefix("dev:") {
        return Some(serial.to_string());
    }
    find_avd(key).and_then(|a| a.running_serial)
}

/// The running device behind the selection, as adb lists it.
fn selected_serial() -> Option<Running> {
    let key = st(|s| s.selected.clone())?;
    let serial = serial_of_key(&key)?;
    st(|s| s.running.iter().find(|r| r.serial == serial).cloned())
}

/// The device shown can take adb commands (it is listed as "device").
fn usable(r: &Running) -> bool {
    r.state == "device"
}

fn select(key: &str) {
    let changed = st(|s| {
        let c = s.selected.as_deref() != Some(key);
        s.selected = Some(key.to_string());
        s.detail_open = true;
        s.list_sig.clear();
        s.detail_sig.clear();
        s.images_sig.clear();
        if c {
            s.snaps.clear();
            s.snaps_for.clear();
            s.snap_note.clear();
            s.log_tail.clear();
        }
        c
    });
    if changed {
        stop_logcat();
    }
    render();
    if key == IMAGES {
        load_available(false);
    } else {
        tab_opened();
        if key.starts_with("avd:") {
            refresh(true);
        }
    }
    apply_stack();
    super::apply_stack();
}

fn select_quiet(key: &str) {
    if st(|s| s.selected.as_deref() != Some(key)) {
        select(key);
    }
}

fn active_tab() -> i32 {
    let t = w("avd.tabs");
    if t == R_INVALID_ID {
        return 0;
    }
    unsafe { Rtab_view_get_active(t) }
}

fn set_tab(i: i32) {
    let t = w("avd.tabs");
    if t != R_INVALID_ID {
        unsafe { Rtab_view_set_active(t, i) };
    }
}

// ---------- rendering ----------

fn render() {
    if root() == R_INVALID_ID {
        return;
    }
    render_sdk();
    render_list();
    render_main();
    render_jobs();
}

fn render_sdk() {
    let Some(s) = cur_sdk() else {
        ui::visible(w("avd.sdk"), false);
        return;
    };
    let tools_missing: Vec<&&str> = s.missing.iter().filter(|m| **m != "kvm").collect();
    let show = !s.missing.is_empty();
    ui::visible(w("avd.sdk"), show);
    if !show {
        return;
    }
    let names: Vec<&str> = s
        .missing
        .iter()
        .map(|m| match *m {
            "sdk" => "the Android SDK",
            "cmdline-tools" => "the command-line tools (sdkmanager, avdmanager)",
            "emulator" => "the emulator",
            "platform-tools" => "platform-tools (adb)",
            "java" => "Java",
            "kvm" => "KVM access",
            other => other,
        })
        .collect();
    ui::set_text(w("avd.sdk.title"), &format!("Missing: {}", names.join(", ")));
    let mut lines: Vec<String> = s.hints.iter().map(|h| format!("• {h}")).collect();
    if s.missing.contains(&"kvm") && !s.kvm.hint.is_empty() && !s.hints.iter().any(|h| h == &s.kvm.hint) {
        lines.push(format!("• {}", s.kvm.hint));
    }
    lines.push(format!("SDK folder: {}{}", short_path(&s.root.to_string_lossy()), if s.root_exists { "" } else { " (not there yet)" }));
    ui::set_text(w("avd.sdk.text"), &lines.join("\n"));
    ui::visible(w("avd.sdk.install"), !tools_missing.is_empty());
    enable(w("avd.newbtn"), s.ok_for.create);
}

fn render_main() {
    let sel = st(|s| s.selected.clone());
    let images = sel.as_deref() == Some(IMAGES);
    let item = sel.is_some() && !images;
    ui::visible(w("avd.empty"), !images && !item);
    ui::visible(w("avd.imgs"), images);
    ui::visible(w("avd.detail"), item);
    if images {
        render_images();
    } else if item {
        render_detail();
    }
}

fn button(label: &str, action: &str, style: &str, tooltip: &str) -> String {
    super::button(label, action, style, tooltip)
}

fn render_detail() {
    let Some(key) = st(|s| s.selected.clone()).filter(|k| k != IMAGES) else { return };
    let avd = find_avd(&key);
    let run = if let Some(a) = &avd { st(|s| running_of(a, &s.running).cloned()) } else { key.strip_prefix("dev:").and_then(|serial| st(|s| s.running.iter().find(|r| r.serial == serial).cloned())) };
    let busy = st(|s| s.busy.get(&key).cloned());
    let tab = active_tab();
    let sdk = cur_sdk();
    let display = sdk.as_ref().is_some_and(|s| s.display);
    let sig = format!("{key}|{avd:?}|{run:?}|{busy:?}|{tab}|{display}|{}", ui::app_is_dark());
    let log = w("avd.o.log");
    if log != R_INVALID_ID {
        ui::set_text(log, &st(|s| s.log_tail.clone()));
    }
    let changed = st(|s| {
        let c = s.detail_sig != sig;
        s.detail_sig = sig;
        c
    });
    if !changed {
        return;
    }
    // the head
    let (name, state, color, kind, sub) = match (&avd, &run) {
        (Some(a), r) => {
            let (st_, c) = avd_state(a, r.as_ref(), busy.as_ref());
            let sub = match r {
                Some(r) => format!("{}{}", r.serial, r.pid.or(a.pid).map(|p| format!(" · pid {p}")).unwrap_or_default()),
                None => a.pid.map(|p| format!("pid {p}")).unwrap_or_default(),
            };
            (if a.display_name.is_empty() { a.name.clone() } else { a.display_name.clone() }, st_, c, "AVD · emulator".to_string(), sub)
        }
        (None, Some(r)) => {
            let (st_, c) = dev_state(r);
            let kind = if r.kind == RunKind::Emulator { "emulator" } else if r.serial.contains(':') { "device over Wi-Fi" } else { "USB device" };
            (if r.model.is_empty() { r.serial.clone() } else { r.model.replace('_', " ") }, st_, c, kind.to_string(), r.serial.clone())
        }
        (None, None) => (key.clone(), "gone".into(), ld("#64748B", "#64748F"), String::new(), String::new()),
    };
    ui::set_attr(w("avd.d.dot"), "Color", &color);
    ui::set_text(w("avd.d.name"), &name);
    ui::set_text(w("avd.d.state"), &state);
    ui::set_attr(w("avd.d.state"), "Color", &color);
    ui::set_attr(w("avd.d.pill"), "Background", &format!("{color}26"));
    ui::set_attr(w("avd.d.pill"), "BorderColor", &format!("{color}66"));
    ui::set_text(w("avd.d.kind"), &kind);
    ui::set_text(w("avd.d.sub"), &sub);
    // the actions
    let a_box = w("avd.d.actions");
    ui::clear(a_box);
    let mut b: Vec<String> = Vec::new();
    if let Some(label) = &busy {
        b.push(format!(r#"<Button Name="avd.d.busy:{}" Text="{}" Enabled="false"/>"#, esc(&key), esc(label)));
    } else if let Some(a) = &avd {
        let up = a.pid.is_some() || run.is_some();
        if up {
            b.push(button("\u{f04d} Stop", "avd.do:stop", "Primary", "Stop the emulator (adb emu kill; killed after 30 s if it does not stop)"));
            if run.as_ref().is_some_and(usable) {
                b.push(button("\u{f019} Install APK…", "avd.do:apk", "Flat", "Install an app (.apk) on it; you can also drop the file here"));
            }
        } else {
            b.push(button("\u{f04b} Start", "avd.o.start", "Primary", "Start the emulator with the start options of the Overview"));
            b.push(button("\u{f0c5} Duplicate", "avd.do:duplicate", "Flat", "Copy the AVD (its data too)"));
            b.push(button("\u{f246} Rename", "avd.do:rename", "Flat", ""));
            b.push(button("\u{f12d} Wipe data", "avd.do:wipe", "Flat", "Back to a freshly installed device (apps, data and snapshots go)"));
        }
        b.push(button("\u{f07c} Show on disk", "avd.do:folder", "Flat", &short_path(&a.path)));
        if !up {
            b.push(button("\u{f1f8} Delete", "avd.do:delete", "danger", "Delete the AVD and its data"));
        }
    } else if let Some(r) = &run {
        if usable(r) {
            b.push(button("\u{f019} Install APK…", "avd.do:apk", "Primary", "Install an app (.apk) on it; you can also drop the file here"));
        }
        if r.kind == RunKind::Emulator {
            b.push(button("\u{f04d} Stop", "avd.do:stop", "Flat", "Stop the emulator"));
        }
    }
    for x in b {
        ui::add_xml(a_box, &x);
    }
    lively::apply_busy();
    match tab {
        TAB_OVERVIEW => render_overview(avd.as_ref(), run.as_ref()),
        TAB_SCREEN => render_screen_bar(),
        TAB_LOGCAT => log_info(),
        TAB_SHELL => show_shell(),
        TAB_SNAPS => render_snapshots(),
        TAB_SETTINGS => render_settings(avd.as_ref()),
        _ => {}
    }
}

/// What a tab needs when it is opened: logcat starts, the screen's first picture, the snapshots.
fn tab_opened() {
    if root() == R_INVALID_ID || st(|s| s.selected.as_deref().is_none_or(|k| k == IMAGES)) {
        return;
    }
    match active_tab() {
        TAB_SCREEN => {
            render_screen_bar();
            let serial = selected_serial().map(|r| r.serial);
            let shown = st(|s| s.shot_serial.clone());
            if serial.as_deref() != Some(shown.as_str()) {
                clear_shot();
            }
            if serial.is_some() && st(|s| s.shot_tex.is_none()) {
                take_shot();
            }
        }
        TAB_LOGCAT => start_logcat(),
        TAB_SHELL => show_shell(),
        TAB_SNAPS => {
            let serial = selected_serial().map(|r| r.serial).unwrap_or_default();
            if st(|s| s.snaps_for != serial) {
                load_snapshots();
            }
        }
        _ => {}
    }
}

fn fact(text: &str, tooltip: &str) -> String {
    chip(text, tooltip)
}

fn render_overview(avd: Option<&Avd>, run: Option<&Running>) {
    let b = w("avd.o.box");
    ui::clear(b);
    let sdk = cur_sdk();
    let mut x = String::new();
    if let Some(a) = avd {
        let mut facts = vec![
            fact(&if a.api.is_empty() { "No image".into() } else { format!("{} · API {}", a.android_name, a.api) }, &a.image_pkg),
            fact(&if a.tag_label.is_empty() { a.tag.clone() } else { a.tag_label.clone() }, "System image tag"),
            fact(&a.abi, "CPU architecture"),
            fact(&format!("\u{f10b} {}", if a.device_name.is_empty() { &a.device_id } else { &a.device_name }), "Device profile"),
            fact(&format!("RAM {}", gib(a.ram_mb)), "Memory"),
            fact(&format!("Storage {}", gib(a.storage_mb)), "Internal storage (data partition)"),
            fact(&format!("SD {}", mib(a.sdcard_mb)), "SD card"),
            fact(&format!("GPU {}", a.gpu), "Graphics"),
        ];
        if a.keyboard {
            facts.push(fact("\u{f11c} keyboard", "The computer's keyboard types into the device"));
        }
        if a.frame {
            facts.push(fact("frame", "The emulator window shows a device frame"));
        }
        facts.push(fact(&format!("\u{f0a0} {} on disk", gib(a.size_on_disk_mb)), &short_path(&a.path)));
        x.push_str(&format!(r#"<WrapBox Spacing="8">{}</WrapBox>"#, facts.join("")));
        if let Some(e) = &a.broken {
            x.push_str(&format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("\u{f071} {e}"))));
            if e.contains("not installed") {
                x.push_str(r#"<WrapBox Spacing="6"><Button Text="&#xf1c0; System images" Style="Flat" OnClicked="avd.images"/></WrapBox>"#);
            }
        }
        let up = a.pid.is_some() || run.is_some();
        if up {
            x.push_str(&running_facts(run, a.pid));
        } else {
            x.push_str(&start_options_xml(&a.name, a, sdk.as_ref()));
        }
        x.push_str(r#"<Label Text="Emulator log" Class="dim"/><Label Name="avd.o.log" Class="mono" Wrap="true" Text=""/>"#);
    } else if let Some(r) = run {
        let mut facts = vec![fact(&format!("\u{f10b} {}", if r.model.is_empty() { "unknown model".to_string() } else { r.model.replace('_', " ") }), "Model"), fact(&r.serial, "adb serial")];
        if let Some(n) = &r.avd {
            facts.push(fact(&format!("AVD {n}"), "The AVD this emulator runs"));
        }
        x.push_str(&format!(r#"<WrapBox Spacing="8">{}</WrapBox>"#, facts.join("")));
        x.push_str(&running_facts(Some(r), r.pid));
        let note = match r.state.as_str() {
            "unauthorized" => "Unlock the device and accept the \u{201c}Allow USB debugging?\u{201d} prompt; it then shows as ready.",
            s if s.starts_with("no permissions") => "adb may not open this USB device: a udev rule for Android devices is missing (package android-udev on most distros), then plug it in again.",
            "offline" => "adb sees the device but it does not answer yet (booting, or the cable / Wi-Fi pairing dropped).",
            _ => "",
        };
        if !note.is_empty() {
            x.push_str(&format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(note)));
        }
        x.push_str(r#"<Label Name="avd.o.log" Visibility="Collapsed" Text=""/>"#);
    }
    ui::add_xml(b, &format!(r#"<VBox Spacing="10">{x}</VBox>"#));
    ui::set_text(w("avd.o.log"), &st(|s| s.log_tail.clone()));
    if let Some(a) = avd.filter(|a| a.pid.is_none() && run.is_none()) {
        hook_start_options(&a.name);
    }
}

fn running_facts(run: Option<&Running>, pid: Option<u32>) -> String {
    let mut f = Vec::new();
    match run {
        Some(r) => {
            f.push(fact(&format!("adb: {}", r.state), "The state adb reports"));
            f.push(fact(if r.booted { "\u{f00c} booted" } else { "booting…" }, "sys.boot_completed"));
            if let Some(p) = r.port {
                f.push(fact(&format!("port {p}"), "Console port (adb uses the next one)"));
            }
            match r.headless {
                Some(true) => f.push(fact("headless", "No window: use the Screen tab")),
                Some(false) => f.push(fact("window", "Started with a window")),
                None => {}
            }
        }
        None => f.push(fact("starting…", "adb does not list the emulator yet")),
    }
    if let Some(p) = pid {
        f.push(fact(&format!("pid {p}"), "The emulator process"));
    }
    format!(r#"<Label Text="Running" TextSize="15"/><WrapBox Spacing="8">{}</WrapBox>"#, f.join(""))
}

fn start_opts_of(name: &str) -> StartOpts {
    let display = cur_sdk().is_some_and(|s| s.display);
    st(|s| s.start.get(name).cloned()).unwrap_or(StartOpts { headless: !display, ..Default::default() })
}

fn start_options_xml(name: &str, a: &Avd, sdk: Option<&SdkInfo>) -> String {
    let o = start_opts_of(name);
    let display = sdk.is_some_and(|s| s.display);
    let gpu_items = format!("AVD's setting ({})|auto|host|swiftshader_indirect", a.gpu);
    let gsel = START_GPU.iter().position(|g| *g == o.gpu).unwrap_or(0);
    let check = |n: &str, text: &str, on: bool, tip: &str, enabled: bool| format!(r#"<Checkbox Name="{n}" Text="{}" Checked="{on}" Enabled="{enabled}" Tooltip="{}"/>"#, esc(text), esc(tip));
    format!(
        r#"<Label Text="Start options" TextSize="15"/>
<WrapBox Spacing="14">
  {cold}{wipe}{headless}{anim}
</WrapBox>
<WrapBox Spacing="12">
  <VBox Spacing="4"><Label Text="Graphics" Class="dim"/><ComboBox Name="avd.o.gpu" Items="{gpu_items}" Selected="{gsel}" Width="230"/></VBox>
  <VBox Spacing="4"><Label Text="Console port (empty = first free)" Class="dim"/><TextInput Name="avd.o.port" Text="{port}" Placeholder="5554" Width="120"/></VBox>
</WrapBox>
<Label Class="muted" Wrap="true" Text="{note}"/>
<WrapBox Spacing="6"><Button Text="&#xf04b; Start" Style="Primary" OnClicked="avd.o.start"/></WrapBox>"#,
        cold = check("avd.o.cold", "Cold boot", o.cold, "Boot from scratch instead of the quick-boot snapshot (-no-snapshot-load)", true),
        wipe = check("avd.o.wipe", "Wipe data", o.wipe, "Start as a freshly installed device (-wipe-data)", true),
        headless = check("avd.o.headless", "Headless (no window)", o.headless || !display, "-no-window -no-audio: use the Screen tab to see and touch it", display),
        anim = check("avd.o.noanim", "No boot animation", o.no_boot_anim, "-no-boot-anim: boots a little faster", true),
        port = o.port.map(|p| p.to_string()).unwrap_or_default(),
        note = esc(if display { "Headless emulators have no window: the Screen tab shows them and takes taps, keys and text." } else { "No display on this machine: emulators start headless; the Screen tab shows them." }),
    )
}

fn hook_start_options(name: &str) {
    let set = |name: String, f: Box<dyn Fn(&mut StartOpts)>| {
        let mut o = start_opts_of(&name);
        f(&mut o);
        st(|s| s.start.insert(name, o));
    };
    let set = Rc::new(set);
    for (widget, which) in [("avd.o.cold", 0), ("avd.o.wipe", 1), ("avd.o.headless", 2), ("avd.o.noanim", 3)] {
        let (n, set) = (name.to_string(), set.clone());
        ui::on_check(w(widget), move |on| {
            set(
                n.clone(),
                Box::new(move |o| match which {
                    0 => o.cold = on,
                    1 => o.wipe = on,
                    2 => o.headless = on,
                    _ => o.no_boot_anim = on,
                }),
            )
        });
    }
    let (n, s2) = (name.to_string(), set.clone());
    on_combo(w("avd.o.gpu"), move |i| s2(n.clone(), Box::new(move |o| o.gpu = START_GPU.get(i.max(0) as usize).copied().unwrap_or("").to_string())));
    let (n, s3) = (name.to_string(), set);
    ui::on_text_changed(w("avd.o.port"), move |t| {
        let p = t.trim().parse::<u16>().ok();
        s3(n.clone(), Box::new(move |o| o.port = p))
    });
}

// ---------- operations ----------

/// Runs blocking work in a thread with the item marked busy; `done` gets the result on the UI thread.
fn busy<T: Send + 'static>(key: &str, label: &str, work: impl FnOnce(SdkInfo) -> Result<T, String> + Send + 'static, done: impl FnOnce(Result<T, String>) + Send + 'static) {
    let Some(sdk) = cur_sdk() else {
        toast_error("Still looking for the Android SDK…");
        return;
    };
    if st(|s| s.busy.contains_key(key)) {
        toast("Already busy with this one.");
        return;
    }
    st(|s| s.busy.insert(key.to_string(), label.to_string()));
    let (tg, db) = (format!("avd.tg:{key}"), format!("avd.d.busy:{key}"));
    lively::busy_named(&tg, "", render_list);
    let mut chars = label.chars();
    let working: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    lively::busy_named(&db, &working, || {});
    render_list();
    render_detail();
    let key = key.to_string();
    spawn(move || {
        let r = work(sdk);
        rt::post(move || {
            st(|s| s.busy.remove(&key));
            lively::busy_done(&tg, r.is_ok());
            lively::busy_done(&db, r.is_ok());
            done(r);
            st(|s| {
                s.list_sig.clear();
                s.detail_sig.clear();
            });
            refresh(true);
            render();
        });
    });
}

fn op_on(op: &str, key: &str) {
    match op {
        "menu" => return card_menu(key),
        "screen" | "logcat" | "shell" => {
            select_quiet(key);
            set_tab(match op {
                "screen" => TAB_SCREEN,
                "logcat" => TAB_LOGCAT,
                _ => TAB_SHELL,
            });
            st(|s| s.detail_sig.clear());
            render_detail();
            tab_opened();
            if let Some(r) = selected_serial().filter(|r| op == "shell" && usable(r)) {
                if !st(|s| s.shells.contains_key(&r.serial)) {
                    open_shell();
                }
            }
            return;
        }
        "apk" => {
            let Some(serial) = serial_of_key(key) else { return toast_error("Start the emulator first.") };
            return pick_apk(&serial);
        }
        "stop" => return stop(key),
        _ => {}
    }
    let Some(a) = find_avd(key) else { return };
    match op {
        "start" => start_avd(&a.name),
        "cold" => {
            let mut o = start_opts_of(&a.name);
            o.cold = true;
            start_with(&a.name, o);
        }
        "headless" => {
            let mut o = start_opts_of(&a.name);
            o.headless = true;
            start_with(&a.name, o);
        }
        "edit" => {
            select_quiet(key);
            set_tab(TAB_SETTINGS);
            st(|s| s.detail_sig.clear());
            render_detail();
        }
        "duplicate" => {
            let Some(new) = ask_name("Duplicate AVD", &format!("A copy of {} (its data too). The new name:", a.name), &format!("{}_copy", a.name)) else { return };
            let (old, k2) = (a.name.clone(), format!("avd:{new}"));
            busy(key, "copying…", move |sdk| avds::duplicate(&sdk, &old, &new).map(|_| new), move |r| match r {
                Ok(n) => {
                    crate::views::motion::toast_ok(&format!("Copied to {n}"));
                    rt::later(0.0, move || select(&k2));
                }
                Err(e) => toast_error(&e),
            });
        }
        "rename" => {
            let Some(new) = ask_name("Rename AVD", "The new name (letters, digits, dot, dash, underscore):", &a.name) else { return };
            if new == a.name {
                return;
            }
            let (old, k2) = (a.name.clone(), format!("avd:{new}"));
            busy(key, "renaming…", move |sdk| avds::rename(&sdk, &old, &new).map(|_| new), move |r| match r {
                Ok(n) => {
                    crate::views::motion::toast_ok(&format!("Renamed to {n}"));
                    rt::later(0.0, move || select(&k2));
                }
                Err(e) => toast_error(&e),
            });
        }
        "wipe" => {
            if !ui::confirm(app::window(), &format!("Wipe the data of {}?", a.name), "Its apps, data, SD card contents and snapshots are removed: it starts like a freshly installed device. The AVD and its settings stay.") {
                return;
            }
            let n = a.name.clone();
            busy(key, "wiping…", move |sdk| avds::wipe(&sdk, &n).map(|_| "Data wiped".to_string()), ok_or_toast);
        }
        "delete" => {
            if !ui::confirm(app::window(), &format!("Delete {}?", a.name), &format!("The AVD and everything in it ({} on disk, {}) are removed. System images stay installed.", gib(a.size_on_disk_mb), short_path(&a.path))) {
                return;
            }
            let n = a.name.clone();
            st(|s| s.selected = None);
            busy(key, "deleting…", move |sdk| avds::delete(&sdk, &n).map(|_| "Deleted".to_string()), ok_or_toast);
        }
        "folder" => {
            let p = a.path.clone();
            spawn(move || {
                let r = crate::desktop::reveal(&format!("{p}/config.ini"));
                rt::post(move || {
                    if let Err(e) = r {
                        toast_error(&e)
                    }
                });
            });
        }
        _ => {}
    }
}

// ---------- bulk: Start / Stop / Delete the selected AVDs ----------

const BULK: &str = "avd.list";

fn up(a: &Avd) -> bool {
    a.pid.is_some() || a.running_serial.is_some()
}

fn register_bulk() {
    let start = Action::new("start", "Start")
        .verb("Starting")
        .applies(|k, _| match find_avd(k) {
            None => Err("gone".into()),
            Some(a) if up(&a) => Err("already running".into()),
            Some(a) if a.broken.is_some() => Err(a.broken.unwrap_or_default()),
            _ if cur_sdk().is_some_and(|s| !s.ok_for.run) => Err("the emulator cannot run here yet (see the SDK note)".into()),
            _ => Ok(()),
        })
        .detail(|k, _| find_avd(k).map(|a| if a.api.is_empty() { gib(a.ram_mb) } else { format!("API {} · {}", a.api, gib(a.ram_mb)) }))
        .notes(|ids, _| if ids.len() > 2 { vec![format!("{} emulators at once need a lot of memory: each takes its RAM (and more).", ids.len())] } else { Vec::new() })
        .run(|_| {
            // each one's start options (the Overview's checkboxes) are read here, on the UI thread
            let opts: HashMap<String, StartOpts> = st(|s| s.avds.iter().map(|a| a.name.clone()).collect::<Vec<_>>()).into_iter().map(|n| (n.clone(), start_opts_of(&n))).collect();
            avd_worker(move |sdk, a| {
                let o = opts.get(&a.name).cloned().unwrap_or_default();
                emu::start(sdk, &a.name, &o).map(|r| format!("on {}", r.serial))
            })
        });
    let stop = Action::new("stop", "Stop")
        .verb("Stopping")
        .applies(|k, _| match find_avd(k) {
            None => Err("gone".into()),
            Some(a) if a.running_serial.is_some() => Ok(()),
            Some(a) if a.pid.is_some() => Err("still starting: adb does not list it yet".into()),
            _ => Err("not running".into()),
        })
        .run(|_| avd_worker(|sdk, a| emu::stop(sdk, a.running_serial.as_deref().unwrap_or("")).map(|_| String::new())));
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The AVDs and everything in them (apps, data, snapshots) are removed. System images stay installed.")
        .applies(|k, _| match find_avd(k) {
            None => Err("gone".into()),
            Some(a) if up(&a) => Err("running: stop it first".into()),
            _ => Ok(()),
        })
        .detail(|k, _| find_avd(k).map(|a| format!("{} on disk", gib(a.size_on_disk_mb))))
        .run(|_| avd_worker(|sdk, a| avds::delete(sdk, &a.name).map(|_| String::new())));
    bulk::register(
        BULK,
        List::new("AVD", "AVDs")
            .action(start)
            .action(stop)
            .action(delete)
            .redraw(|| {
                st(|s| s.list_sig.clear());
                render_list();
            })
            .done(|_| {
                st(|s| {
                    if s.selected.as_ref().is_some_and(|k| k.starts_with("avd:")) {
                        s.detail_sig.clear();
                    }
                    s.list_sig.clear();
                });
                refresh(true);
                render();
            }),
    );
}

/// The worker of a run: the SDK and the AVDs as the list has them now are taken on the UI thread.
fn avd_worker(f: impl Fn(&SdkInfo, &Avd) -> Result<String, String> + Send + 'static) -> Result<Worker, String> {
    let sdk = cur_sdk().ok_or("Still looking for the Android SDK…")?;
    let list: HashMap<String, Avd> = st(|s| s.avds.iter().map(|a| (format!("avd:{}", a.name), a.clone())).collect());
    Ok(Box::new(move |k: &str, _: &bulk::Opts| {
        let a = list.get(k).ok_or("gone: refresh")?;
        f(&sdk, a)
    }))
}

/// An AVD or snapshot name asked for and checked.
fn ask_name(title: &str, detail: &str, value: &str) -> Option<String> {
    let mut v = value.to_string();
    loop {
        let n = crate::views::prompt(title, detail, &v)?.trim().to_string();
        if core::valid_avd_name(&n) {
            return Some(n);
        }
        toast_error("Use letters, digits, dot, dash and underscore only (at most 64).");
        v = n;
    }
}

fn start_avd(name: &str) {
    start_with(name, start_opts_of(name));
}

fn start_with(name: &str, o: StartOpts) {
    let key = format!("avd:{name}");
    if let Some(a) = find_avd(&key) {
        if let Some(e) = &a.broken {
            toast_error(e);
            return;
        }
    }
    if cur_sdk().is_some_and(|s| !s.ok_for.run) {
        let hint = cur_sdk().map(|s| s.hints.join(" ")).unwrap_or_default();
        toast_error(&format!("The emulator cannot run here yet. {hint}"));
        return;
    }
    let n = name.to_string();
    let headless = o.headless;
    busy(&key, "starting…", move |sdk| emu::start(&sdk, &n, &o).map(|r| format!("Started on {}{}", r.serial, if headless { " (headless: see the Screen tab)" } else { "" })), ok_or_toast);
}

fn stop(key: &str) {
    let Some(serial) = serial_of_key(key) else {
        // an emulator adb does not list yet: its pid is known
        if let Some(a) = find_avd(key) {
            if a.pid.is_some() {
                toast_error("The emulator is still starting: try again when adb lists it.");
            }
        }
        return;
    };
    busy(key, "stopping…", move |sdk| emu::stop(&sdk, &serial).map(|_| "Stopped".to_string()), ok_or_toast);
}

// ---------- settings ----------

fn field(label: &str, inner: &str) -> String {
    super::field(label, inner)
}

fn render_settings(avd: Option<&Avd>) {
    let b = w("avd.e.box");
    ui::clear(b);
    let Some(a) = avd else {
        ui::add_xml(b, r#"<Label Class="muted" Wrap="true" Text="A device that is not an AVD of this machine has no settings here."/>"#);
        return;
    };
    let up = a.pid.is_some() || a.running_serial.is_some();
    let gsel = avds::GPU_MODES.iter().position(|g| *g == a.gpu).unwrap_or(0);
    let xml = format!(
        r#"<VBox Spacing="8">
  <Label Text="Hardware" TextSize="15"/>
  <Label Class="dim" Wrap="true" Text="{note}"/>
  <WrapBox Spacing="12">
    {ram}{storage}{sd}
  </WrapBox>
  <WrapBox Spacing="12">
    {gpu}
    <Checkbox Name="avd.e.kb" Text="Hardware keyboard" Checked="{kb}" Slot.VAlign="Bottom"/>
    <Checkbox Name="avd.e.frame" Text="Device frame" Checked="{frame}" Slot.VAlign="Bottom"/>
  </WrapBox>
  <Label Class="muted" Wrap="true" Text="A new SD card size makes a new, empty SD card. Internal storage grows on the next start (it never shrinks the data)."/>
  <WrapBox Spacing="6"><Button Name="avd.e.savebtn" Text="&#xf0c7; Save" Style="Primary" Enabled="{can}" OnClicked="avd.e.save"/></WrapBox>
  <Separator/>
  <Label Text="Files" TextSize="15"/>
  <Label Class="mono" Wrap="true" Text="{path}"/>
  <Label Class="dim" Wrap="true" Text="{image}"/>
</VBox>"#,
        note = esc(if up { "Stop the emulator to change its hardware." } else { "These are written to the AVD's config.ini." }),
        ram = field("Memory (MiB)", &format!(r#"<TextInput Name="avd.e.ram" Text="{}" Width="110"/>"#, a.ram_mb)),
        storage = field("Internal storage (MiB)", &format!(r#"<TextInput Name="avd.e.storage" Text="{}" Width="140"/>"#, a.storage_mb)),
        sd = field("SD card (MiB, 0 = none)", &format!(r#"<TextInput Name="avd.e.sd" Text="{}" Width="140"/>"#, a.sdcard_mb)),
        gpu = field("Graphics", &format!(r#"<ComboBox Name="avd.e.gpu" Items="{}" Selected="{gsel}" Width="190"/>"#, avds::GPU_MODES.join("|"))),
        kb = a.keyboard,
        frame = a.frame,
        can = !up,
        path = esc(&short_path(&a.path)),
        image = esc(&format!("System image: {}", if a.image_pkg.is_empty() { "unknown" } else { &a.image_pkg })),
    );
    ui::add_xml(b, &xml);
}

/// Reads and checks a hardware form (`prefix` "avd.e" in Settings, "avd.c" in the create dialog).
fn read_hw(get: &dyn Fn(&str) -> Rid, prefix: &str) -> Result<AvdHw, String> {
    let num = |n: &str, what: &str| ui::input_text(get(&format!("{prefix}.{n}"))).trim().parse::<u64>().map_err(|_| format!("{what} is a number of MiB."));
    let hw = AvdHw {
        ram_mb: num("ram", "Memory")?,
        storage_mb: num("storage", "Internal storage")?,
        sdcard_mb: num("sd", "The SD card")?,
        gpu: avds::GPU_MODES.get(combo_index(get(&format!("{prefix}.gpu"))).max(0) as usize).copied().unwrap_or("auto").to_string(),
        keyboard: checked(get(&format!("{prefix}.kb"))),
        frame: checked(get(&format!("{prefix}.frame"))),
    };
    if !(256..=65536).contains(&hw.ram_mb) {
        return Err("Memory: 256 to 65536 MiB.".into());
    }
    if !(512..=1_048_576).contains(&hw.storage_mb) {
        return Err("Internal storage: 512 MiB to 1 TiB.".into());
    }
    if hw.sdcard_mb != 0 && !(10..=1_048_576).contains(&hw.sdcard_mb) {
        return Err("SD card: 0 (none), or 10 MiB to 1 TiB.".into());
    }
    Ok(hw)
}

fn save_settings() {
    let Some(name) = selected_avd_name() else { return };
    let hw = match read_hw(&w, "avd.e") {
        Ok(h) => h,
        Err(e) => return toast_error(&e),
    };
    let key = format!("avd:{name}");
    busy(&key, "saving…", move |sdk| avds::edit(&sdk, &name, &hw).map(|_| "Saved".to_string()), ok_or_toast);
}

// ---------- the create dialog ----------

/// A device profile's label in the list.
fn device_label(d: &DeviceProfile) -> String {
    let mut t = d.name.clone();
    if !d.screen.is_empty() {
        t.push_str(&format!("  ({})", d.screen));
    }
    if !d.oem.is_empty() && d.oem != "Generic" && !d.name.contains(&d.oem) {
        t.push_str(&format!(" · {}", d.oem));
    }
    t
}

fn image_label(i: &SysImage) -> String {
    format!("{} (API {}) · {} · {}", i.android_name, i.api, i.tag_label, i.abi)
}

/// The image group a device category boots best (for the image picked first).
fn group_for(cat: &str) -> &'static [&'static str] {
    match cat {
        "tv" => &["TV"],
        "wear" => &["Wear"],
        "automotive" => &["Automotive"],
        "desktop" => &["Desktop", "Google APIs", "Google Play"],
        "xr" => &["XR"],
        _ => &["Google Play", "Google APIs", "AOSP"],
    }
}

fn create_dialog() {
    let Some(sdk) = cur_sdk() else { return };
    if !sdk.ok_for.create {
        ui::alert(app::window(), "The Android SDK is not complete", &format!("Making AVDs needs avdmanager and Java. {}\n\nUse \u{201c}Install Android SDK + emulator\u{201d} above the list.", sdk.hints.join(" ")));
        return;
    }
    let Ok(xml) = crate::os::fs::read_to_string(crate::ui_dir().join("vms_avd_create.xml")) else { return };
    let content = widget_from_xml(&xml);
    super::DIALOG.with(|d| d.set(content));
    super::fit_dialog("avd.c.root", "avd.c.scroll", 560.0);
    // a phone-size window: the wide lists fit the dialog
    let (mut ww, mut wh) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut ww, &mut wh) };
    if ww > 0 {
        let max = (ww as f32 - 110.0).max(200.0);
        for (n, wd) in [("avd.c.dev", 300.0f32), ("avd.c.img", 360.0)] {
            ui::set_attr(dw(n), "Width", &format!("{:.0}", wd.min(max)));
        }
    }
    ui::set_text(dw("avd.c.where"), &format!("On this machine, in {}.", short_path(&sdk.avd_home.to_string_lossy())));
    let imgs: Vec<SysImage> = st(|s| s.installed.clone());
    FORM.with(|f| *f.borrow_mut() = Form { images: imgs.clone(), ..Default::default() });
    let cats: Vec<String> = avds::CATEGORIES.iter().map(|c| c.1.to_string()).collect();
    combo_fill(dw("avd.c.cat"), &cats, 0);
    if imgs.is_empty() {
        combo_fill(dw("avd.c.img"), &["No system image installed".to_string()], 0);
        enable(dw("avd.c.img"), false);
        ui::set_text(dw("avd.c.imgnote"), "Download a system image first (\u{201c}Download…\u{201d}), then make the AVD.");
    } else {
        combo_fill(dw("avd.c.img"), &imgs.iter().map(image_label).collect::<Vec<_>>(), 0);
    }
    on_combo(dw("avd.c.cat"), |_| {
        if !filling() {
            form_category();
        }
    });
    on_combo(dw("avd.c.dev"), |_| {
        if !filling() {
            form_auto_name();
        }
    });
    on_combo(dw("avd.c.img"), |_| {
        if !filling() {
            form_auto_name();
        }
    });
    // the device profiles (avdmanager: Java, a few seconds the first time)
    match st(|s| s.devices.clone()) {
        Some(Ok(_)) => form_category(),
        _ => {
            combo_fill(dw("avd.c.dev"), &["Reading the device profiles…".to_string()], 0);
            enable(dw("avd.c.dev"), false);
            spawn(move || {
                let r = avds::devices(&sdk);
                rt::post(move || {
                    st(|s| s.devices = Some(r));
                    if dw("avd.c.dev") != R_INVALID_ID {
                        form_category();
                    }
                });
            });
        }
    }
    let result = crate::views::run_dialog_widget(content);
    super::DIALOG.with(|d| d.set(R_INVALID_ID));
    if result != 1 {
        return;
    }
    let Some((spec, start)) = FORM.with(|f| f.borrow_mut().spec.take()) else { return };
    create_avd(spec, start);
}

/// The devices of the category chosen, and an image that suits them.
fn form_category() {
    let cat = avds::CATEGORIES.get(combo_index(dw("avd.c.cat")).max(0) as usize).map(|c| c.0).unwrap_or("phone");
    let devices = st(|s| s.devices.clone());
    let list: Vec<DeviceProfile> = match &devices {
        Some(Ok(v)) => v.iter().filter(|d| d.category == cat).cloned().collect(),
        _ => Vec::new(),
    };
    match &devices {
        Some(Err(e)) => {
            combo_fill(dw("avd.c.dev"), &["Device profiles unavailable".to_string()], 0);
            enable(dw("avd.c.dev"), false);
            ui::set_text(dw("avd.c.devnote"), e);
        }
        Some(Ok(_)) if list.is_empty() => {
            combo_fill(dw("avd.c.dev"), &["No device of this kind".to_string()], 0);
            enable(dw("avd.c.dev"), false);
            ui::set_text(dw("avd.c.devnote"), "");
        }
        Some(Ok(_)) => {
            // a Pixel first for phones, else the first one
            let pick = list.iter().position(|d| d.id == "pixel_9" || d.id == "medium_phone").or_else(|| list.iter().position(|d| d.oem == "Google")).unwrap_or(0);
            combo_fill(dw("avd.c.dev"), &list.iter().map(device_label).collect::<Vec<_>>(), pick as i32);
            enable(dw("avd.c.dev"), true);
            ui::set_text(dw("avd.c.devnote"), &format!("{} {} profiles.", list.len(), avds::CATEGORIES.iter().find(|c| c.0 == cat).map(|c| c.1).unwrap_or("")));
        }
        None => {}
    }
    FORM.with(|f| f.borrow_mut().devices = list);
    // an installed image of the kind (Wear for watches, TV for TVs…)
    let imgs = FORM.with(|f| f.borrow().images.clone());
    let groups = group_for(cat);
    if let Some(i) = groups.iter().find_map(|g| imgs.iter().position(|i| i.tag_group == *g && i.recommended).or_else(|| imgs.iter().position(|i| i.tag_group == *g))) {
        unsafe { Rcombo_box_set_selected(dw("avd.c.img"), i as i32) };
        ui::set_text(dw("avd.c.imgnote"), "");
    } else if !imgs.is_empty() {
        ui::set_text(dw("avd.c.imgnote"), &format!("No {} image installed: \u{201c}Download…\u{201d} finds one.", groups[0]));
    }
    form_auto_name();
}

/// A name from the device and the image (Pixel_9_API_36), unless the user typed one.
fn form_auto_name() {
    let input = dw("avd.c.name");
    let (devs, imgs, last) = FORM.with(|f| {
        let f = f.borrow();
        (f.devices.clone(), f.images.clone(), f.auto_name.clone())
    });
    let now = ui::input_text(input);
    if !now.is_empty() && now != last {
        return;
    }
    let d = devs.get(combo_index(dw("avd.c.dev")).max(0) as usize);
    let i = imgs.get(combo_index(dw("avd.c.img")).max(0) as usize);
    let base: String = d.map(|d| d.name.clone()).unwrap_or_else(|| "Device".into()).chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    let mut name = match i {
        Some(i) => format!("{base}_API_{}", i.api),
        None => base,
    };
    name = name.trim_matches('_').chars().take(56).collect();
    let taken: HashSet<String> = st(|s| s.avds.iter().map(|a| a.name.clone()).collect());
    if taken.contains(&name) {
        let mut n = 2;
        while taken.contains(&format!("{name}_{n}")) {
            n += 1;
        }
        name = format!("{name}_{n}");
    }
    ui::set_input_text(input, &name);
    FORM.with(|f| f.borrow_mut().auto_name = name);
}

fn form_error(t: &str) {
    let e = dw("avd.c.error");
    ui::set_text(e, t);
    ui::visible(e, !t.is_empty());
}

fn create_validate() {
    let name = ui::input_text(dw("avd.c.name")).trim().to_string();
    if !core::valid_avd_name(&name) {
        return form_error("The name: letters, digits, dot, dash and underscore (at most 64), e.g. Pixel_9_API_36.");
    }
    if st(|s| s.avds.iter().any(|a| a.name == name)) {
        return form_error(&format!("An AVD named {name} exists already."));
    }
    let (devs, imgs) = FORM.with(|f| (f.borrow().devices.clone(), f.borrow().images.clone()));
    let Some(dev) = devs.get(combo_index(dw("avd.c.dev")).max(0) as usize).cloned() else {
        return form_error("Choose a device (the profiles are still being read, or none is there for this kind).");
    };
    let Some(img) = imgs.get(combo_index(dw("avd.c.img")).max(0) as usize).cloned() else {
        return form_error("Choose a system image (download one first: \u{201c}Download…\u{201d}).");
    };
    let hw = match read_hw(&dw, "avd.c") {
        Ok(h) => h,
        Err(e) => return form_error(&e),
    };
    let spec = AvdSpec { name, display_name: String::new(), device_id: dev.id, image_pkg: img.pkg, hw };
    let start = checked(dw("avd.c.start"));
    FORM.with(|f| f.borrow_mut().spec = Some((spec, start)));
    crate::views::close_dialog(1);
}

fn create_avd(spec: AvdSpec, start: bool) {
    let key = format!("avd:{}", spec.name);
    let (k2, name) = (key.clone(), spec.name.clone());
    busy(&key, "making…", move |sdk| avds::create(&sdk, &spec).map(|a| a.name), move |r| match r {
        Ok(n) => {
            crate::views::motion::toast_ok(&format!("{n} is ready"));
            rt::later(0.0, move || {
                select(&k2);
                if start {
                    start_avd(&name);
                }
            });
        }
        Err(e) => toast_error(&e),
    });
}

// ---------- the system images ----------

fn load_available(refresh: bool) {
    let Some(sdk) = cur_sdk() else { return };
    if st(|s| s.avail_loading) || (!refresh && st(|s| s.available.is_some())) {
        render_images();
        return;
    }
    if !sdk.ok_for.images {
        st(|s| s.avail_error = Some(format!("Listing and downloading images needs sdkmanager and Java. {}", sdk.hints.join(" "))));
        render_images();
        return;
    }
    st(|s| {
        s.avail_loading = true;
        s.images_sig.clear();
    });
    crate::views::rowfx::spin(root(), "avd.i.reload", "Asking sdkmanager…");
    render_images();
    spawn(move || {
        let r = images::available(&sdk, refresh);
        rt::post(move || {
            let ok = r.is_ok();
            st(|s| {
                s.avail_loading = false;
                s.images_sig.clear();
                match r {
                    Ok(v) => {
                        s.available = Some(v);
                        s.avail_error = None;
                    }
                    Err(e) => s.avail_error = Some(e),
                }
            });
            crate::views::rowfx::spun("avd.i.reload", ok);
            render_images();
        });
    });
}

/// All images known: the available list (with the installed ones marked), else the installed ones.
fn all_images() -> Vec<SysImage> {
    st(|s| {
        let mut v = s.available.clone().unwrap_or_default();
        for i in &mut v {
            i.installed = s.installed.iter().any(|x| x.pkg == i.pkg);
        }
        for i in &s.installed {
            if !v.iter().any(|x| x.pkg == i.pkg) {
                v.push(i.clone());
            }
        }
        images::sort(&mut v);
        v
    })
}

fn image_filter(which: &str, i: i32) {
    let imgs = all_images();
    let i = i.max(0) as usize;
    st(|s| {
        match which {
            "avd.i.api" => s.img_api = if i == 0 { String::new() } else { api_options(&imgs).get(i - 1).map(|x| x.0.clone()).unwrap_or_default() },
            "avd.i.tag" => s.img_tag = if i == 0 { String::new() } else { tag_options(&imgs).get(i - 1).cloned().unwrap_or_default() },
            _ => s.img_abi = Some(if i == 0 { String::new() } else { abi_options(&imgs).get(i - 1).cloned().unwrap_or_default() }),
        }
        s.images_sig.clear();
    });
    render_images();
}

fn api_options(imgs: &[SysImage]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for i in imgs {
        if !v.iter().any(|x| x.0 == i.api) {
            v.push((i.api.clone(), format!("{} (API {})", i.android_name, i.api)));
        }
    }
    v
}

fn tag_options(imgs: &[SysImage]) -> Vec<String> {
    let order = ["Google Play", "Google APIs", "AOSP", "ATD", "TV", "Wear", "Automotive", "Desktop", "XR", "Other"];
    order.iter().filter(|g| imgs.iter().any(|i| i.tag_group == **g)).map(|g| g.to_string()).collect()
}

fn abi_options(imgs: &[SysImage]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for i in imgs {
        if !v.contains(&i.abi) {
            v.push(i.abi.clone());
        }
    }
    v.sort();
    v
}

fn render_images() {
    if root() == R_INVALID_ID || st(|s| s.selected.as_deref() != Some(IMAGES)) {
        return;
    }
    let sdk = cur_sdk();
    let host_abi = sdk.as_ref().map(|s| s.host_abi.clone()).unwrap_or_else(|| "x86_64".into());
    let imgs = all_images();
    let (api, tag, abi, inst_only, loading, error, have_list) = st(|s| (s.img_api.clone(), s.img_tag.clone(), s.img_abi.clone(), s.img_installed, s.avail_loading, s.avail_error.clone(), s.available.is_some()));
    // the ABI of this machine unless another one was chosen
    let abi = abi.unwrap_or_else(|| if imgs.iter().any(|i| i.abi == host_abi) { host_abi.clone() } else { String::new() });
    let jobs = jobs::list();
    let using: HashMap<String, Vec<String>> = st(|s| {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for a in &s.avds {
            m.entry(a.image_pkg.clone()).or_default().push(a.name.clone());
        }
        m
    });
    let sig = format!("{}|{api}|{tag}|{abi}|{inst_only}|{loading}|{error:?}|{:?}|{}", imgs.len() + imgs.iter().filter(|i| i.installed).count() * 1000, jobs.iter().map(|j| (&j.id, j.percent, &j.text, j.done)).collect::<Vec<_>>(), ui::app_is_dark());
    if st(|s| s.images_sig == sig) {
        return;
    }
    st(|s| s.images_sig = sig);
    // the filters
    let apis = api_options(&imgs);
    let tags = tag_options(&imgs);
    let abis = abi_options(&imgs);
    let mut a_items = vec!["All versions".to_string()];
    a_items.extend(apis.iter().map(|x| x.1.clone()));
    combo_fill(w("avd.i.api"), &a_items, apis.iter().position(|x| x.0 == api).map(|p| p as i32 + 1).unwrap_or(0));
    let mut t_items = vec!["All kinds".to_string()];
    t_items.extend(tags.iter().cloned());
    combo_fill(w("avd.i.tag"), &t_items, tags.iter().position(|x| *x == tag).map(|p| p as i32 + 1).unwrap_or(0));
    let mut b_items = vec!["All ABIs".to_string()];
    b_items.extend(abis.iter().map(|x| if *x == host_abi { format!("{x} (this machine)") } else { x.clone() }));
    combo_fill(w("avd.i.abi"), &b_items, abis.iter().position(|x| *x == abi).map(|p| p as i32 + 1).unwrap_or(0));
    ui::set_text(w("avd.i.note"), &format!("Recommended: {host_abi} images with Google APIs or Google Play (they run fast on this machine). Each image is about 1 GB. Installing accepts the Android SDK licence."));
    let status = w("avd.i.status");
    let text = if loading {
        "Asking sdkmanager for the packages… (the installed ones are listed meanwhile)".to_string()
    } else if let Some(e) = &error {
        e.clone()
    } else if !have_list {
        "Only the installed images are listed: Reload the list to see what can be downloaded.".into()
    } else {
        String::new()
    };
    ui::set_text(status, &text);
    ui::set_attr(status, "Class", if error.is_some() { "bad" } else { "dim" });
    ui::visible(status, !text.is_empty());
    // the rows: recommended first (newest first within each)
    let mut shown: Vec<&SysImage> = imgs
        .iter()
        .filter(|i| (api.is_empty() || i.api == api) && (tag.is_empty() || i.tag_group == tag) && (abi.is_empty() || i.abi == abi) && (!inst_only || i.installed) && (!i.obsolete || i.installed))
        .collect();
    shown.sort_by_key(|i| (!i.installed, !i.recommended));
    ui::set_text(w("avd.i.count"), &format!("{} shown · {} installed", shown.len(), imgs.iter().filter(|i| i.installed).count()));
    let list = w("avd.i.list");
    ui::clear(list);
    if shown.is_empty() {
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(if imgs.is_empty() { "No system image yet." } else { "No image matches these filters." })));
        return;
    }
    const MAX: usize = 120;
    for i in shown.iter().take(MAX) {
        let job = jobs.iter().filter(|j| j.target == i.pkg && j.kind.starts_with("image-")).max_by_key(|j| (!j.done, j.started)).cloned();
        ui::add_xml(list, &image_row(i, job.as_ref(), using.get(&i.pkg)));
    }
    if shown.len() > MAX {
        ui::add_xml(list, &format!(r#"<Label Class="muted" Text="{} more: narrow the filters."/>"#, shown.len() - MAX));
    }
}

fn image_row(i: &SysImage, job: Option<&jobs::JobInfo>, used_by: Option<&Vec<String>>) -> String {
    let pkg = esc(&i.pkg);
    let mut badges = String::new();
    if i.recommended {
        badges.push_str(&format!(r#"<Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Class="good" Text="&#xf005; Recommended" TextSize="10"/></Border>"#));
    }
    if i.installed {
        badges.push_str(&format!(r#"<Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Class="good" Text="&#xf00c; Installed{}" TextSize="10"/></Border>"#, i.size_mb.map(|m| format!(" · {}", gib(m))).unwrap_or_default()));
    }
    let action = match job {
        Some(j) if !j.done => job_xml(j, false),
        _ if i.installed => {
            let used = used_by.map(|v| format!("Used by {}", v.join(", "))).unwrap_or_default();
            format!(r#"<HBox Spacing="6"><Label Class="dim" Text="{}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf1f8; Remove" Style="Flat" Class="danger" OnClicked="avd.i.remove:{pkg}"/></HBox>"#, esc(&used))
        }
        _ => format!(r#"<HBox Spacing="6"><Spacer Slot.Fill="1"/><Button Text="&#xf019; Download" Style="{}" OnClicked="avd.i.install:{pkg}"/></HBox>"#, if i.recommended { "Primary" } else { "Default" }),
    };
    let failed = match job {
        Some(j) if j.done && !j.ok && !j.cancelled => format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(j.error.as_deref().unwrap_or("Failed."))),
        _ => String::new(),
    };
    format!(
        r#"<Border Class="card" Padding="10,8"><VBox Spacing="5">
  <WrapBox Spacing="8"><Label Text="{title}" TextSize="13" Slot.VAlign="Center"/>{badges}</WrapBox>
  <HBox Spacing="6">
    <Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Text="{tag}" Class="dim" TextSize="10"/></Border>
    <Border Class="chip" Padding="7,0" Slot.VAlign="Center"><Label Text="{abi}" Class="dim" TextSize="10"/></Border>
    <Label Class="mono" Text="{pkg}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/>
  </HBox>
  {action}{failed}
</VBox></Border>"#,
        title = esc(&format!("{} · API {}", i.android_name, i.api)),
        tag = esc(&i.tag_label),
        abi = esc(&i.abi),
    )
}

fn show_licence() {
    let sdk = cur_sdk();
    let text = sdk.as_ref().and_then(|s| images::licence_text(s, "android-sdk-license"));
    let accepted = sdk.as_ref().map(images::accepted_licences).unwrap_or_default();
    let body = format!(
        "{}\n\n{}{}",
        images::LICENCE_NOTE,
        if accepted.is_empty() { String::new() } else { format!("Accepted on this machine already: {}.\n\n", accepted.join(", ")) },
        text.unwrap_or_else(|| "The full text appears in sdkmanager's log when an image is installed (it ships with the packages; none installed here carries it yet). It is the Android Software Development Kit License Agreement: https://developer.android.com/studio/terms".into())
    );
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="620" Name="avd.lic.root">
  <VBox Spacing="10">
    <Label Text="Android SDK licence" TextSize="16"/>
    <ScrollBox Name="avd.lic.scroll" Height="420"><Label Class="mono" Wrap="true" Text="{}" Slot.Padding="0,0,8,0"/></ScrollBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Close" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(&body)
    );
    let content = widget_from_xml(&xml);
    super::DIALOG.with(|d| d.set(content));
    super::fit_dialog("avd.lic.root", "avd.lic.scroll", 620.0);
    crate::views::run_dialog_widget(content);
    super::DIALOG.with(|d| d.set(R_INVALID_ID));
}

fn install_image(pkg: &str) {
    let Some(sdk) = cur_sdk() else { return };
    let label = all_images().into_iter().find(|i| i.pkg == pkg).map(|i| image_label(&i)).unwrap_or_else(|| pkg.to_string());
    if !ui::confirm(app::window(), "Download this system image?", &format!("{label}\n{pkg}\n\nAbout 1 GB, with sdkmanager. {}", images::LICENCE_NOTE)) {
        return;
    }
    match jobs::install_image(&sdk, pkg) {
        Ok(id) => {
            st(|s| {
                s.watched.insert(id);
                s.images_sig.clear();
            });
            render_images();
        }
        Err(e) => toast_error(&e),
    }
}

fn remove_image(pkg: &str) {
    let Some(sdk) = cur_sdk() else { return };
    let users: Vec<String> = st(|s| s.avds.iter().filter(|a| a.image_pkg == pkg).map(|a| a.name.clone()).collect());
    let warn = if users.is_empty() { String::new() } else { format!("\n\nThese AVDs boot it and will not start without it: {}.", users.join(", ")) };
    if !ui::confirm(app::window(), "Remove this system image?", &format!("{pkg}{warn}")) {
        return;
    }
    match jobs::uninstall_image(&sdk, pkg) {
        Ok(id) => {
            st(|s| {
                s.watched.insert(id);
                s.images_sig.clear();
            });
            render_images();
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- APKs ----------

fn pick_apk(serial: &str) {
    let start = crate::store::home().join("Downloads");
    let p = unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr("Install an app (.apk)");
        let dir = cstr(&start.to_string_lossy());
        let fname = cstr("Android apps");
        let pats = cstr("*.apk");
        let all_n = cstr("All files");
        let all_p = cstr("*");
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: pats.as_ptr() }, RFileFilter { name: all_n.as_ptr(), patterns: all_p.as_ptr() }];
        desc.parent = app::window();
        desc.title = t.as_ptr();
        if start.nx_is_dir() {
            desc.directory = dir.as_ptr();
        }
        desc.filters = filters.as_ptr();
        desc.filter_count = 2;
        let r = crate::os::dialog::Rfile_dialog_open(&desc);
        if r.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr(r).to_string_lossy().into_owned()
        }
    };
    if !p.is_empty() {
        install_apk_file(serial, &p);
    }
}

fn install_apk_file(serial: &str, path: &str) {
    let Some(sdk) = cur_sdk() else { return };
    if !path.to_lowercase().ends_with(".apk") {
        return toast_error("That is not an .apk file.");
    }
    match jobs::install_apk(&sdk, serial, std::path::Path::new(path), false) {
        Ok(id) => {
            st(|s| s.watched.insert(id));
            toast(&format!("Installing {} on {serial}…", path.rsplit('/').next().unwrap_or(path)));
            render_jobs();
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- the screen ----------

fn render_screen_bar() {
    let r = selected_serial();
    let ok = r.as_ref().is_some_and(usable);
    enable(w("avd.s.shot"), ok);
    let info = st(|s| s.shot_info.clone());
    ui::set_text(
        w("avd.s.info"),
        &match &r {
            None => "Not running".to_string(),
            Some(r) if !usable(r) => format!("adb: {}", r.state),
            Some(r) if !r.booted => format!("{} · booting…", info),
            Some(_) => info,
        },
    );
    unsafe { Rcheckbox_set_checked(w("avd.s.auto"), st(|s| s.shot_auto) as i32) };
}

fn clear_shot() {
    st(|s| {
        if let Some(t) = s.shot_tex.take() {
            unsafe { Rtexture_destroy(t) };
        }
        s.shot_serial.clear();
        s.shot_png.clear();
        s.shot_size = (0, 0);
        s.shot_info.clear();
        s.shot_fit = (0.0, 0.0);
    });
    unsafe { Rimage_set_texture(w("avd.s.img"), R_INVALID_ID) };
    ui::visible(w("avd.s.empty"), true);
}

fn take_shot() {
    let Some(r) = selected_serial().filter(usable) else { return };
    let Some(sdk) = cur_sdk() else { return };
    if st(|s| s.shot_busy) {
        return;
    }
    st(|s| {
        s.shot_busy = true;
        s.shot_at = Some(Instant::now());
    });
    let serial = r.serial.clone();
    spawn(move || {
        let t0 = Instant::now();
        let res = adb::screenshot(&sdk, &serial);
        let ms = t0.elapsed().as_millis();
        rt::post(move || {
            st(|s| s.shot_busy = false);
            match res {
                Ok(png) => show_shot(&serial, png, ms),
                Err(e) => {
                    st(|s| {
                        s.shot_info = e.clone();
                        s.shot_auto = false;
                    });
                    render_screen_bar();
                }
            }
        });
    });
}

fn show_shot(serial: &str, png: Vec<u8>, ms: u128) {
    if root() == R_INVALID_ID || selected_serial().is_none_or(|r| r.serial != serial) {
        return;
    }
    let (mut iw, mut ih) = (0, 0);
    let px = unsafe { Rimage_decode(png.as_ptr() as *const _, png.len(), &mut iw, &mut ih) };
    if px.is_null() {
        st(|s| s.shot_info = "The screenshot cannot be read.".into());
        return render_screen_bar();
    }
    let tex = if iw > 0 && ih > 0 { unsafe { Rtexture_create_from_pixels(px, iw, ih) } } else { R_INVALID_ID };
    unsafe { Rpixels_free(px) };
    if tex == R_INVALID_ID {
        return;
    }
    let old = st(|s| {
        s.shot_serial = serial.to_string();
        s.shot_png = png;
        s.shot_size = (iw, ih);
        s.shot_info = format!("{iw} × {ih} · {ms} ms");
        s.shot_fit = (0.0, 0.0);
        s.shot_tex.replace(tex)
    });
    let img = w("avd.s.img");
    fit_screen();
    unsafe { Rimage_set_texture(img, tex) };
    if let Some(o) = old {
        unsafe { Rtexture_destroy(o) };
    }
    ui::visible(w("avd.s.empty"), false);
    render_screen_bar();
}

/// The picture sized to fit its area (an Image asks for its texture's size otherwise: a phone is 2400 px tall).
fn fit_screen() {
    let (iw, ih) = st(|s| s.shot_size);
    if iw <= 0 || ih <= 0 {
        return;
    }
    let area = w("avd.s.area");
    let (mut x, mut y, mut aw, mut ah) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe { Rwidget_get_rect(area, &mut x, &mut y, &mut aw, &mut ah) };
    if aw < 40.0 || ah < 40.0 {
        aw = 320.0;
        ah = 560.0;
    }
    let s = (aw / iw as f32).min(ah / ih as f32);
    let fit = ((iw as f32 * s).floor().max(20.0), (ih as f32 * s).floor().max(20.0));
    if st(|s| (s.shot_fit.0 - fit.0).abs() < 1.0 && (s.shot_fit.1 - fit.1).abs() < 1.0) {
        return;
    }
    st(|s| s.shot_fit = fit);
    unsafe { Rwidget_set_size(w("avd.s.img"), fit.0, fit.1) };
}

/// A click on the picture taps the device there; the wheel swipes.
fn bind_screen() {
    // (an Image lets the mouse through by default)
    unsafe { Rwidget_set_hit_testable(w("avd.s.img"), 1) };
    lively::on_event(w("avd.s.img"), |e| {
        let tap = e.type_ == R_EVENT_MOUSE_DOWN && e.button == R_MOUSE_LEFT;
        let wheel = e.type_ == R_EVENT_MOUSE_WHEEL;
        if !tap && !wheel {
            return false;
        }
        let (iw, ih) = st(|s| s.shot_size);
        let Some(r) = selected_serial().filter(usable) else { return false };
        if iw <= 0 || r.serial != st(|s| s.shot_serial.clone()) {
            return false;
        }
        let (mut x, mut y, mut ww, mut wh) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        unsafe { Rwidget_get_rect(w("avd.s.img"), &mut x, &mut y, &mut ww, &mut wh) };
        let Some((dx, dy)) = device_point(e.local_x, e.local_y, ww, wh, iw, ih) else { return false };
        let Some(sdk) = cur_sdk() else { return false };
        let serial = r.serial.clone();
        if tap {
            spawn(move || {
                let res = adb::tap(&sdk, &serial, dx, dy);
                rt::post(move || after_input(res));
            });
        } else {
            // wheel down = the content moves up = a finger swiping up
            let (cx, h) = (iw as u32 / 2, ih as u32);
            let (from, to) = if e.wheel_y < 0.0 { ((cx, h * 7 / 10), (cx, h * 3 / 10)) } else { ((cx, h * 3 / 10), (cx, h * 7 / 10)) };
            spawn(move || {
                let res = adb::swipe(&sdk, &serial, from, to, 250);
                rt::post(move || after_input(res));
            });
        }
        true
    });
}

/// Where a point of the picture (its widget is `ww`×`wh`, the image fitted and centred in it) is on a device of
/// `iw`×`ih` pixels; None outside the picture.
pub(crate) fn device_point(lx: f32, ly: f32, ww: f32, wh: f32, iw: i32, ih: i32) -> Option<(u32, u32)> {
    if iw <= 0 || ih <= 0 || ww <= 0.0 || wh <= 0.0 {
        return None;
    }
    let s = (ww / iw as f32).min(wh / ih as f32);
    let (ox, oy) = ((ww - iw as f32 * s) / 2.0, (wh - ih as f32 * s) / 2.0);
    let (x, y) = ((lx - ox) / s, (ly - oy) / s);
    if x < 0.0 || y < 0.0 || x >= iw as f32 || y >= ih as f32 {
        return None;
    }
    Some((x as u32, y as u32))
}

/// After a tap, a key or text: the picture again soon (unless it refreshes every second anyway).
fn after_input(res: Result<(), String>) {
    if let Err(e) = res {
        return toast_error(&e);
    }
    if !st(|s| s.shot_auto) {
        rt::later(0.6, take_shot);
    }
}

fn send_key(k: &str) {
    let code = match k {
        "back" => adb::KEY_BACK,
        "home" => adb::KEY_HOME,
        "recents" => adb::KEY_RECENTS,
        "power" => adb::KEY_POWER,
        _ => return,
    };
    let Some(r) = selected_serial().filter(usable) else { return toast_error("No running device to send the key to.") };
    let Some(sdk) = cur_sdk() else { return };
    spawn(move || {
        let res = adb::key(&sdk, &r.serial, code);
        rt::post(move || after_input(res));
    });
}

fn type_text() {
    let input = w("avd.s.text");
    let t = ui::input_text(input);
    if t.is_empty() {
        return;
    }
    let Some(r) = selected_serial().filter(usable) else { return toast_error("No running device to type on.") };
    let Some(sdk) = cur_sdk() else { return };
    ui::set_input_text(input, "");
    spawn(move || {
        let res = adb::text(&sdk, &r.serial, &t);
        rt::post(move || after_input(res));
    });
}

fn save_shot() {
    let png = st(|s| s.shot_png.clone());
    if png.is_empty() {
        return toast_error("Take a screenshot first.");
    }
    let name = format!("screenshot-{}.png", chrono_stamp());
    let Some(p) = crate::views::devtoys::save_file_dialog("Save the screenshot", &name) else { return };
    match crate::os::fs::write(&p, &png) {
        Ok(_) => toast(&format!("Saved {}", short_path(&p))),
        Err(e) => toast_error(&format!("{p}: {e}")),
    }
}

fn chrono_stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    super::date_text(t as i64).replace([' ', ':'], "-")
}

// ---------- logcat ----------

fn level_color(l: &str) -> &'static str {
    match l {
        "V" => "90",
        "D" => "36",
        "I" => "32",
        "W" => "33",
        "E" => "31",
        "F" | "A" => "1;35",
        _ => "90",
    }
}

/// A line for the terminal view, its level and tag coloured.
fn log_ansi(l: &LogLine) -> String {
    if l.level.is_empty() {
        return format!("\x1b[90m{}\x1b[0m\r\n", l.msg);
    }
    let c = level_color(&l.level);
    format!("\x1b[90m{} {:>5} {:>5}\x1b[0m \x1b[{c}m{} {}\x1b[0m: {}\r\n", l.time, l.pid, l.tid, l.level, l.tag, l.msg)
}

fn log_plain(l: &LogLine) -> String {
    if l.level.is_empty() {
        return format!("{}\n", l.msg);
    }
    format!("{} {:>5} {:>5} {} {}: {}\n", l.time, l.pid, l.tid, l.level, l.tag, l.msg)
}

fn log_session() -> Option<Arc<Session>> {
    let view = st(|s| s.log_view.clone())?;
    if let Some(s) = view.session() {
        return Some(s);
    }
    let s = Session::viewer(160, 40);
    // a view of lines, not a prompt: no cursor
    s.feed(b"\x1b[?25l");
    view.attach(Some(s.clone()));
    Some(s)
}

fn start_logcat() {
    let Some(r) = selected_serial().filter(usable) else {
        log_info();
        return;
    };
    if st(|s| s.log.as_ref().is_some_and(|l| l.serial == r.serial)) {
        return log_info();
    }
    stop_logcat();
    let Some(sdk) = cur_sdk() else { return };
    // another device: its own lines
    if st(|s| s.log_serial != r.serial) {
        st(|s| {
            s.log_lines.clear();
            s.log_serial = r.serial.clone();
        });
        if let Some(sess) = log_session() {
            sess.feed(b"\x1bc\x1b[?25l");
        }
    }
    let run = LogRun { serial: r.serial.clone(), stop: Arc::new(AtomicBool::new(false)), queue: Arc::new(Mutex::new(Vec::new())), ended: Arc::new(Mutex::new(None)) };
    let (stop, queue, ended, serial) = (run.stop.clone(), run.queue.clone(), run.ended.clone(), r.serial.clone());
    let backlog = if st(|s| s.log_lines.is_empty()) { 500 } else { 1 };
    st(|s| {
        s.log = Some(run);
        s.log_note.clear();
    });
    let thread = move || {
        let filter = LogcatFilter { backlog, ..Default::default() };
        match adb::logcat(&sdk, &serial, &filter) {
            Ok(mut stream) => {
                while !stop.load(Ordering::Relaxed) {
                    match stream.recv_timeout(Duration::from_millis(200)) {
                        Some(l) => queue.lock().push(l),
                        None if !stream.alive() => {
                            *ended.lock() = Some("logcat ended (the device went away?)".into());
                            break;
                        }
                        None => {}
                    }
                }
                stream.stop();
            }
            Err(e) => *ended.lock() = Some(e),
        }
    };
    // (not spawn(): in --test it would run here and never end)
    std::thread::Builder::new().name("avd-logcat".into()).spawn(thread).ok();
    log_info();
}

fn stop_logcat() {
    if let Some(l) = st(|s| s.log.take()) {
        l.stop.store(true, Ordering::Relaxed);
    }
}

/// Every half second: new lines into the view (unless paused); logcat stops when its tab or device is left.
fn logcat_tick(shown: bool) {
    let Some((serial, queue, ended)) = st(|s| s.log.as_ref().map(|l| (l.serial.clone(), l.queue.clone(), l.ended.clone()))) else { return };
    let still = shown && active_tab() == TAB_LOGCAT && selected_serial().is_some_and(|r| r.serial == serial);
    let lines: Vec<LogLine> = std::mem::take(&mut *queue.lock());
    if !lines.is_empty() {
        let (paused, filter) = st(|s| {
            for l in &lines {
                s.log_lines.push_back(l.clone());
            }
            while s.log_lines.len() > LOG_KEEP {
                s.log_lines.pop_front();
            }
            (s.log_paused, s.log_filter.clone())
        });
        if !paused {
            let text: String = lines.iter().filter(|l| filter.matches(l)).map(log_ansi).collect();
            if !text.is_empty() {
                if let Some(sess) = log_session() {
                    sess.feed(text.as_bytes());
                }
            }
        }
        log_info();
    }
    if let Some(e) = ended.lock().take() {
        st(|s| {
            s.log = None;
            s.log_note = e;
        });
        log_info();
        return;
    }
    if !still {
        stop_logcat();
    }
}

fn redraw_log() {
    let (lines, filter) = st(|s| (s.log_lines.iter().filter(|l| s.log_filter.matches(l)).cloned().collect::<Vec<_>>(), s.log_filter.clone()));
    let _ = filter;
    if let Some(sess) = log_session() {
        sess.feed(b"\x1bc\x1b[?25l");
        let from = lines.len().saturating_sub(LOG_REDRAW);
        let text: String = lines[from..].iter().map(log_ansi).collect();
        sess.feed(text.as_bytes());
    }
    log_info();
}

fn log_info() {
    if root() == R_INVALID_ID {
        return;
    }
    let r = selected_serial();
    let (n, shown, paused, running, note) = st(|s| (s.log_lines.len(), s.log_lines.iter().filter(|l| s.log_filter.matches(l)).count(), s.log_paused, s.log.is_some(), s.log_note.clone()));
    let text = match &r {
        None => "Not running".to_string(),
        Some(r) if !usable(r) => format!("adb: {}", r.state),
        _ if !note.is_empty() => note,
        _ => format!("{shown} of {n} lines{}{}", if paused { " · paused" } else { "" }, if running { " · live" } else { "" }),
    };
    ui::set_text(w("avd.l.info"), &text);
    ui::visible(w("avd.log.empty"), n == 0);
}

fn clear_log() {
    st(|s| s.log_lines.clear());
    if let Some(sess) = log_session() {
        sess.feed(b"\x1bc\x1b[?25l");
    }
    log_info();
    if let (Some(r), Some(sdk)) = (selected_serial().filter(usable), cur_sdk()) {
        spawn(move || {
            let res = adb::logcat_clear(&sdk, &r.serial);
            rt::post(move || {
                if let Err(e) = res {
                    toast_error(&e)
                }
            });
        });
    }
}

fn save_log() {
    let lines: Vec<String> = st(|s| s.log_lines.iter().filter(|l| s.log_filter.matches(l)).map(log_plain).collect());
    if lines.is_empty() {
        return toast_error("No lines to save.");
    }
    let serial = st(|s| s.log_serial.clone());
    let Some(p) = crate::views::devtoys::save_file_dialog("Save logcat", &format!("logcat-{}-{}.txt", serial.replace(':', "_"), chrono_stamp())) else { return };
    match crate::os::fs::write(&p, lines.concat()) {
        Ok(_) => toast(&format!("Saved {} lines to {}", lines.len(), short_path(&p))),
        Err(e) => toast_error(&format!("{p}: {e}")),
    }
}

// ---------- adb shell ----------

fn show_shell() {
    if root() == R_INVALID_ID {
        return;
    }
    let r = selected_serial();
    let serial = r.as_ref().map(|r| r.serial.clone()).unwrap_or_default();
    let sess = st(|s| s.shells.get(&serial).cloned());
    if let Some(t) = st(|s| s.shell_view.clone()) {
        let same = match (&t.session(), &sess) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            t.attach(sess.clone());
        }
    }
    ui::visible(w("avd.term.empty"), sess.is_none());
    enable(w("avd.t.open"), r.as_ref().is_some_and(usable));
    ui::set_text(
        w("avd.t.info"),
        &match (&r, &sess) {
            (None, _) => "Not running".to_string(),
            (Some(r), _) if !usable(r) => format!("adb: {}", r.state),
            (Some(r), Some(s)) => format!("adb -s {} shell · {}", r.serial, if s.is_live() { "connected" } else { "closed" }),
            (Some(_), None) => String::new(),
        },
    );
}

fn open_shell() {
    let Some(r) = selected_serial().filter(usable) else { return toast_error("No running device for a shell.") };
    let Some(sdk) = cur_sdk() else { return };
    let argv = match adb::shell_command(&sdk, &r.serial) {
        Ok(a) => a,
        Err(e) => return toast_error(&e),
    };
    let Some((program, args)) = argv.split_first() else { return };
    let launch = Launch {
        program: program.clone(),
        args: args.to_vec(),
        cwd: crate::store::home().to_string_lossy().into_owned(),
        env: sdk::tool_env(&sdk),
        banner: format!("adb -s {} shell — exit or Ctrl+D leaves.\r\n", r.serial),
    };
    match Session::spawn(launch, 120, 32) {
        Ok(s) => {
            if let Some(old) = st(|x| x.shells.insert(r.serial.clone(), s)) {
                old.stop();
            }
            if active_tab() != TAB_SHELL {
                set_tab(TAB_SHELL);
            }
            show_shell();
            if let Some(t) = st(|s| s.shell_view.clone()) {
                t.focus();
            }
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- snapshots ----------

fn load_snapshots() {
    let r = selected_serial().filter(|r| usable(r) && r.kind == RunKind::Emulator);
    let Some(r) = r else {
        st(|s| {
            s.snaps.clear();
            s.snaps_for.clear();
            s.snap_note.clear();
        });
        return render_snapshots();
    };
    let Some(sdk) = cur_sdk() else { return };
    let serial = r.serial.clone();
    st(|s| s.snap_note = "Reading…".into());
    render_snapshots();
    spawn(move || {
        let res = adb::snapshot_list(&sdk, &serial);
        rt::post(move || {
            st(|s| {
                s.snaps_for = serial;
                match res {
                    Ok(v) => {
                        s.snaps = v;
                        s.snap_note.clear();
                    }
                    Err(e) => {
                        s.snaps.clear();
                        s.snap_note = e;
                    }
                }
            });
            render_snapshots();
        });
    });
}

fn render_snapshots() {
    if root() == R_INVALID_ID {
        return;
    }
    let r = selected_serial();
    let live = r.as_ref().is_some_and(|r| usable(r) && r.kind == RunKind::Emulator);
    let avd = st(|s| s.selected.clone()).and_then(|k| find_avd(&k));
    let (snaps, note) = st(|s| (s.snaps.clone(), s.snap_note.clone()));
    enable(w("avd.n.save"), live);
    let text = if !note.is_empty() {
        note
    } else if live {
        "Snapshots of the running emulator: Load puts it back to that moment.".into()
    } else if avd.is_some() {
        "The snapshots on disk. Start the emulator to save, load or delete them.".into()
    } else {
        "Snapshots are for emulators (a physical device has none).".into()
    };
    ui::set_text(w("avd.n.note"), &text);
    let rows = w("avd.n.rows");
    ui::clear(rows);
    if live {
        if snaps.is_empty() {
            ui::add_xml(rows, r#"<Label Class="muted" Text="No snapshot yet."/>"#);
        }
        for s in &snaps {
            let n = esc(&s.name);
            ui::add_xml(
                rows,
                &format!(
                    r#"<Border Class="card" Padding="10,6"><HBox Spacing="8"><Label Text="&#xf030;" Class="dim" Slot.VAlign="Center"/><Label Text="{n}" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf01e; Load" Style="Flat" OnClicked="avd.n.op:load|{n}"/><Button Text="&#xf1f8;" Style="Flat" Class="danger" Width="30" Tooltip="Delete" OnClicked="avd.n.op:delete|{n}"/></HBox></Border>"#,
                    esc(&format!("{} · {}", s.size, s.date))
                ),
            );
        }
    } else if let Some(a) = avd {
        if a.snapshots.is_empty() {
            ui::add_xml(rows, r#"<Label Class="muted" Text="No snapshot on disk."/>"#);
        }
        for s in &a.snapshots {
            let tip = if s == "default_boot" { " (quick boot)" } else { "" };
            ui::add_xml(rows, &format!(r#"<Border Class="card" Padding="10,6"><HBox Spacing="8"><Label Text="&#xf030;" Class="dim" Slot.VAlign="Center"/><Label Text="{}" Slot.VAlign="Center"/></HBox></Border>"#, esc(&format!("{s}{tip}"))));
        }
    }
}

fn save_snapshot() {
    let Some(r) = selected_serial().filter(|r| usable(r) && r.kind == RunKind::Emulator) else { return };
    let n = st(|s| s.snaps.len()) + 1;
    let Some(name) = ask_name("Save snapshot", "A name for the snapshot of the running emulator:", &format!("snap{n}")) else { return };
    snapshot_run(r.serial, "save", name);
}

fn snapshot_op(op: &str, name: &str) {
    let Some(r) = selected_serial().filter(|r| usable(r) && r.kind == RunKind::Emulator) else { return };
    let ok = match op {
        "load" => ui::confirm(app::window(), &format!("Load snapshot {name}?"), "The emulator goes back to that moment; what happened since is lost (unless saved in another snapshot)."),
        "delete" => ui::confirm(app::window(), &format!("Delete snapshot {name}?"), "It cannot be brought back."),
        _ => false,
    };
    if ok {
        snapshot_run(r.serial, op, name.to_string());
    }
}

fn snapshot_run(serial: String, op: &str, name: String) {
    let Some(sdk) = cur_sdk() else { return };
    let op = op.to_string();
    st(|s| s.snap_note = format!("{} {name}…", if op == "save" { "Saving" } else if op == "load" { "Loading" } else { "Deleting" }));
    render_snapshots();
    spawn(move || {
        let res = match op.as_str() {
            "save" => adb::snapshot_save(&sdk, &serial, &name),
            "load" => adb::snapshot_load(&sdk, &serial, &name),
            _ => adb::snapshot_delete(&sdk, &serial, &name),
        };
        rt::post(move || {
            st(|s| s.snap_note.clear());
            match res {
                Ok(_) => toast(&format!("Snapshot {name}: {}", if op == "save" { "saved" } else if op == "load" { "loaded" } else { "deleted" })),
                Err(e) => toast_error(&e),
            }
            load_snapshots();
        });
    });
}

// ---------- checks ----------

/// Builds every piece of XML of the tab once with made-up data (NEXIMUS_VMS_XMLCHECK=1 with `--test`), so Raven
/// reports any mistake in them.
pub(super) fn xml_selfcheck(host: Rid) {
    if root() == R_INVALID_ID {
        show(host);
    }
    for f in ["vms_avd_create.xml"] {
        if let Ok(xml) = crate::os::fs::read_to_string(crate::ui_dir().join(f)) {
            let wdg = widget_from_xml(&xml);
            unsafe { Rwidget_destroy(wdg) };
        }
    }
    let a = Avd {
        name: "check".into(),
        display_name: "Check".into(),
        api: "36".into(),
        android_name: "Android 16".into(),
        tag: "google_apis".into(),
        tag_label: "Google APIs".into(),
        abi: "x86_64".into(),
        device_name: "Pixel 9".into(),
        ram_mb: 2048,
        storage_mb: 6144,
        sdcard_mb: 512,
        gpu: "auto".into(),
        keyboard: true,
        frame: true,
        broken: Some("System image not installed: x".into()),
        snapshots: vec!["default_boot".into()],
        ..Default::default()
    };
    let r = Running { serial: "emulator-5554".into(), avd: Some("check".into()), state: "device".into(), model: "sdk_gphone64".into(), booted: true, pid: Some(1), port: Some(5554), headless: Some(true), ..Default::default() };
    let d = Running { serial: "R58M".into(), kind: RunKind::Device, state: "unauthorized".into(), ..Default::default() };
    let list = w("avd.list");
    ui::add_xml(list, &avd_card(&a, Some(&r), true, None));
    ui::add_xml(list, &avd_card(&a, None, false, Some(&"starting…".to_string())));
    ui::add_xml(list, &dev_card(&d, false));
    render_overview(Some(&a), None);
    render_overview(Some(&a), Some(&r));
    render_overview(None, Some(&d));
    render_settings(Some(&a));
    render_settings(None);
    let i = SysImage { pkg: "system-images;android-36;google_apis;x86_64".into(), api: "36".into(), android_name: "Android 16".into(), tag_label: "Google APIs".into(), abi: "x86_64".into(), recommended: true, installed: true, size_mb: Some(1200), ..Default::default() };
    let j = jobs::JobInfo { id: "j".into(), title: "Download x".into(), target: i.pkg.clone(), percent: Some(40), text: "Downloading".into(), ..Default::default() };
    ui::add_xml(w("avd.i.list"), &image_row(&i, None, Some(&vec!["check".into()])));
    ui::add_xml(w("avd.i.list"), &image_row(&i, Some(&j), None));
    ui::add_xml(w("avd.jobs"), &job_xml(&j, true));
    st(|s| {
        s.snaps = vec![Snapshot { name: "s1".into(), size: "264M".into(), date: "2026".into() }];
    });
    render_snapshots();
    eprintln!("vms: avd xml self-check done");
}

#[cfg(test)]
mod tests {
    use super::device_point;

    #[test]
    fn taps_map_to_device_pixels() {
        // a 1080×2400 screen fitted in a 300×600 widget: 0.25 scale, 15 px bars left and right
        assert_eq!(device_point(15.0, 0.0, 300.0, 600.0, 1080, 2400), Some((0, 0)));
        assert_eq!(device_point(150.0, 300.0, 300.0, 600.0, 1080, 2400), Some((540, 1200)));
        assert_eq!(device_point(10.0, 300.0, 300.0, 600.0, 1080, 2400), None);
        // the widget sized to the picture: plain scaling
        assert_eq!(device_point(135.0, 300.0, 270.0, 600.0, 1080, 2400), Some((540, 1200)));
    }
}
