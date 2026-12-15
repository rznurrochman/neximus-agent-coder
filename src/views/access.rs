//! The Remote Access menu: make a PC without a public IP reachable, and connect to it. Tabs: PCs (a setup wizard
//! per target PC: one script + a numbered tutorial in a ready-to-send package, shared by QR code or a one-time link,
//! then a connection check), Cloudflare Tunnel (API token, tunnels with live status, ingress, rotate, delete, a
//! manual config), OpenVPN (a server deployed over SSH with a PKI made here, clients, CRL, status, Connect VPN) and
//! VNC / RDP (the built-in VNC viewer in tabs, FreeRDP in its own window, saved connections). New in the native app.
//! The logic without widgets is in src/access/.
use crate::os::posix::libc;
#[path = "../access/mod.rs"]
pub mod core;

use self::core::{b, s, CF_ACCOUNT, CF_TOKEN, CF_ZONE, CONNS, PCS, TUNNELS, VPNS};
use self::core::{cf, check, nm, ovpn, pki, qr, rdp, routes, share, target, vnc, Tools};
use crate::app;
use crate::remote::lively::{self, CardHooks};
use crate::remote::server;
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use crate::views::bulk::{self, Action, List};
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TAB_PCS: i32 = 0;
const TAB_CF: i32 = 1;
const TAB_VPN: i32 = 2;
const TAB_RV: i32 = 3;

struct VncTab {
    id: String,
    content: Rid,
    conn: Option<vnc::Conn>,
    view: Rc<vnc::View>,
    /// the route of the screen, and the one of the SFTP panel (both close with the tab)
    guard: Option<routes::Guard>,
    files_guard: Option<routes::Guard>,
    title: String,
    /// the SFTP panel: (the server JSON, the folder shown)
    files: Option<(Value, String)>,
}

struct RdpRun {
    id: String,
    child: crate::os::process::Child,
    _guard: routes::Guard,
    started: Instant,
}

/// What the wizard generated, kept in memory only (it holds secrets).
struct Generated {
    pc_id: String,
    spec: target::Spec,
    pkg: target::Package,
}

#[derive(Default)]
struct St {
    narrow: Option<bool>,
    tools: Option<Tools>,
    tools_busy: bool,
    accounts: Vec<cf::Named>,
    zones: Vec<cf::Named>,
    tunnels: Vec<cf::TunnelInfo>,
    cf_busy: bool,
    filling: bool,
    wiz_edit: Option<String>,
    wiz_vpn_ids: Vec<String>,
    generated: Option<Generated>,
    link: Option<Arc<share::Link>>,
    link_public: bool,
    qr: Option<qr::Qr>,
    qr_text: String,
    deploy: Option<(String, Vec<ovpn::Step>)>,
    deploying: bool,
    vpn_status: HashMap<String, Result<Vec<ovpn::Connected>, String>>,
    vpn_term: Option<Arc<Session>>,
    term_view: Option<Rc<TermView>>,
    vnc: Vec<VncTab>,
    rdp: Vec<RdpRun>,
    checking: bool,
    ticks: u64,
    sig: String,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
    static MANUAL_SCRIPT: RefCell<String> = const { RefCell::new(String::new()) };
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

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

fn headless() -> bool {
    crate::views::settings::local::env::headless()
}

// ---------- small widget helpers ----------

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

fn combo(c: Rid) -> i32 {
    unsafe { Rcombo_box_get_selected(c) }
}

fn checked_in(scope: Rid, name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(find(scope, name)) != 0 }
}

fn set_checked(c: Rid, on: bool) {
    unsafe { Rcheckbox_set_checked(c, on as c_int) };
}

fn input(scope: Rid, name: &str) -> String {
    ui::input_text(find(scope, name)).trim().to_string()
}

fn set_editor(editor: Rid, text: &str) {
    unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) };
}

fn items_attr(items: &[String]) -> String {
    esc(&items.iter().map(|i| i.replace('|', "/")).collect::<Vec<_>>().join("|"))
}

fn save_dialog(title: &str, name: &str) -> Option<String> {
    if headless() {
        return None;
    }
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let n = cstr(name);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.file_name = n.as_ptr();
        let r = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!r.is_empty()).then_some(r)
    }
}

fn open_dialog(title: &str) -> Option<String> {
    if headless() {
        return None;
    }
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        let r = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!r.is_empty()).then_some(r)
    }
}

fn write_private(path: &str, data: &[u8], mode: u32) -> Result<(), String> {
    use std::io::Write;
    use crate::os::posix::fs::OpenOptionsExt;
    let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(path).map_err(|e| format!("{path}: {e}"))?;
    f.write_all(data).map_err(|e| format!("{path}: {e}"))
}

fn protect(t: &str) -> String {
    if t.is_empty() {
        return String::new();
    }
    crate::secrets::protect(t).unwrap_or_default()
}

fn unprotect(t: &str) -> String {
    if t.is_empty() {
        return String::new();
    }
    crate::secrets::unprotect(t).unwrap_or_default()
}

/// Runs `work` on a thread; `done` gets the result on the UI thread while the menu exists.
fn bg<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + Send + 'static) {
    std::thread::spawn(move || {
        let r = work();
        rt::post(move || {
            if root() != R_INVALID_ID {
                done(r)
            }
        });
    });
}

fn items(c: &str) -> Vec<Value> {
    app::with(|a| a.store.items(c))
}

fn item(c: &str, id: &str) -> Option<Value> {
    items(c).into_iter().find(|v| s(v, "id") == id)
}

fn put(c: &str, v: &Value) {
    app::with(|a| a.store.put(c, s(v, "id"), v));
}

fn del(c: &str, id: &str) {
    app::with(|a| a.store.delete(c, id));
}

fn setting(k: &str) -> String {
    app::with(|a| a.setting_str(k, ""))
}

fn set_setting(k: &str, v: &str) {
    app::with(|a| a.store.set_setting(k, &json!(v)));
}

fn s_owned(v: &Value, k: &str) -> String {
    s(v, k).to_string()
}

/// A dialog frame: title, body XML, the OK label.
fn dialog_xml(title: &str, body: &str, ok: &str) -> String {
    format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="640">
  <ScrollBox MaxHeight="640"><VBox Spacing="10" Slot.Padding="0,0,8,0">
    <Label Text="{}" TextSize="16"/>
    {body}
    <WrapBox Spacing="8"><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="{}" Style="Primary" OnClicked="dialog.ok"/></WrapBox>
  </VBox></ScrollBox>
</Border>"#,
        esc(title),
        esc(ok)
    )
}

fn field(label: &str, name: &str, value: &str, extra: &str) -> String {
    format!(r#"<VBox Spacing="3" Width="260"><Label Class="dim" Text="{}"/><TextInput Name="{name}" Text="{}" {extra}/></VBox>"#, esc(label), esc(value))
}

fn combo_field(label: &str, name: &str, items: &[String], sel: usize) -> String {
    format!(r#"<VBox Spacing="3" Width="260"><Label Class="dim" Text="{}"/><ComboBox Name="{name}" Items="{}" Selected="{sel}"/></VBox>"#, esc(label), items_attr(items))
}

fn check_field(label: &str, name: &str, on: bool) -> String {
    format!(r#"<Checkbox Name="{name}" Text="{}" Checked="{on}"/>"#, esc(label))
}

// ---------- the menu ----------

fn real_host(host: Rid) -> Rid {
    let views = find(app::window(), "views");
    if views != R_INVALID_ID {
        let n = unsafe { Rwidget_get_child_count(views) };
        for i in 0..n {
            let c = unsafe { Rwidget_get_child(views, i) };
            if unsafe { text(Rwidget_get_name(c)) } == "view.access" {
                return c;
            }
        }
    }
    host
}

pub fn show(host: Rid) {
    let host = real_host(host);
    if host == R_INVALID_ID {
        return;
    }
    let built = root() != R_INVALID_ID && unsafe { Rwidget_get_parent(root()) } == host;
    if built {
        refresh_all();
        return;
    }
    let file = crate::ui_dir().join("access.xml");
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
    if headless() {
        self_test();
    }
}

unsafe extern "C" fn root_destroyed(wd: Rid, _data: *mut c_void) {
    ROOT.with(|r| {
        if r.get() == wd {
            r.set(R_INVALID_ID);
        }
    });
}

/// "+ New tunnel" of the top bar: the Cloudflare tab and its New tunnel dialog.
pub fn action() {
    if root() == R_INVALID_ID {
        return;
    }
    unsafe { Rtab_view_set_active(w("access.tabs"), TAB_CF) };
    rt::later(0.0, new_tunnel);
}

fn build() {
    crate::remote::lively::test_actions();
    register_tunnel_bulk();
    // (on the tab's box, which holds the bar and the list)
    bulk::keys(TUNNEL_BULK, unsafe { Rwidget_get_parent(w("access.cf.list")) });
    // the QR code is drawn by hand
    unsafe { Rcustom_set_paint_callback(w("access.res.qr"), Some(qr_paint), std::ptr::null_mut()) };
    st(|s| s.term_view = Some(TermView::new(w("access.vpn.term"))));
    unsafe { Rtab_view_set_documents(w("access.rv.tabs"), 1) };
    ui::on_tab_close(w("access.rv.tabs"), |_, content| {
        let id = st(|s| s.vnc.iter().find(|t| t.content == content).map(|t| t.id.clone()));
        if let Some(id) = id {
            close_vnc(&id, false);
        }
        true
    });
    ui::on_tab_changed(w("access.tabs"), |i| {
        if i == TAB_CF && st(|s| s.accounts.is_empty()) {
            load_cf();
        } else {
            render();
        }
    });
    crate::views::responsive::tab_picker(w("access.tabpick"), w("access.tabs"), &["PCs", "Cloudflare Tunnel", "OpenVPN", "VNC / RDP"], crate::views::responsive::PHONE);
    crate::views::responsive::fit_label(w("access.pcs.hint"), 60.0);
    build_sorts();
    on_combo(w("access.wiz.os"), |_| wiz_update());
    on_combo(w("access.wiz.desktop"), |_| wiz_update());
    on_combo(w("access.wiz.vpnserver"), |_| wiz_update());
    on_combo(w("access.wiz.zone"), |_| wiz_update());
    for c in ["access.wiz.cf", "access.wiz.vpn", "access.wiz.lan"] {
        ui::on_check(w(c), |_| wiz_update());
    }
    on_combo(w("access.cf.account"), |i| {
        if st(|s| s.filling) {
            return;
        }
        if let Some((id, _)) = st(|s| s.accounts.get(i as usize).cloned()) {
            set_setting(CF_ACCOUNT, &id);
            load_cf();
        }
    });
    on_combo(w("access.cf.zone"), |i| {
        if st(|s| s.filling) {
            return;
        }
        if let Some((id, _)) = st(|s| s.zones.get(i as usize).cloned()) {
            set_setting(CF_ZONE, &id);
        }
    });
    let perms = w("access.cf.perms");
    for (scope, perm, why) in cf::PERMISSIONS {
        ui::add_xml(perms, &format!(r#"<Label Class="mono" Wrap="true" Text="{}"/>"#, esc(&format!("• {scope} › {perm} — {why}"))));
    }
    ui::set_text(w("access.cf.warp"), cf::WARP_NOTE);
    bind_actions();
    detect_tools();
    refresh_all();
    if !BOUND.with(|b| b.replace(true)) {
        rt::every(0.5, tick);
    }
}

fn refresh_all() {
    render();
    if !setting(CF_TOKEN).is_empty() && st(|s| s.accounts.is_empty() && !s.cf_busy) && !headless() {
        load_cf();
    }
}

fn detect_tools() {
    if st(|s| std::mem::replace(&mut s.tools_busy, true)) {
        return;
    }
    bg(core::detect_tools, |t| {
        st(|s| {
            s.tools = Some(t);
            s.tools_busy = false;
        });
        render_summary();
        render_conns();
        render_vpns();
    });
}

fn tick() -> bool {
    if root() == R_INVALID_ID {
        return true;
    }
    let ticks = st(|s| {
        s.ticks += 1;
        s.ticks
    });
    let visible = app::with(|a| a.view == "access");
    if visible {
        let narrow = crate::remote::dialogs::window_width() < 820.0;
        if st(|s| s.narrow != Some(narrow)) {
            st(|s| s.narrow = Some(narrow));
            ui::set_attr(w("access.rv.split"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
        }
    }
    link_tick();
    // RDP windows that ended
    let ended: Vec<String> = st(|s| {
        let mut out = Vec::new();
        s.rdp.retain_mut(|r| match r.child.try_wait() {
            Ok(Some(status)) => {
                let mut err = String::new();
                if let Some(mut e) = r.child.stderr.take() {
                    use std::io::Read;
                    let _ = e.read_to_string(&mut err);
                }
                if !status.success() && r.started.elapsed() < Duration::from_secs(20) {
                    let last = err.lines().rev().find(|l| l.contains("ERROR") || l.contains("rror")).unwrap_or("it stopped at once").trim().to_string();
                    out.push(last);
                } else {
                    out.push(String::new());
                }
                false
            }
            _ => true,
        });
        out
    });
    if !ended.is_empty() {
        for e in ended.iter().filter(|e| !e.is_empty()) {
            toast_error(&format!("FreeRDP: {e}"));
        }
        render_conns();
    }
    if visible && ticks % 2 == 0 {
        let rows: Vec<(Rid, String)> = st(|s| s.vnc.iter().map(|t| (t.content, latency_text(t))).collect());
        for (content, text) in rows {
            ui::set_text(find(content, "rv.lat"), &text);
        }
    }
    if visible && ticks % 6 == 0 && signature() != st(|s| s.sig.clone()) && !lively::editing() {
        render();
    }
    true
}

fn link_tick() {
    let Some(l) = st(|s| s.link.clone()) else { return };
    let public = st(|s| s.link_public);
    let url = if public { l.public_url() } else { core::lan_ip().map(|ip| l.url(&ip)) };
    let left = l.expires.saturating_duration_since(Instant::now()).as_secs();
    let state = if l.downloaded.load(std::sync::atomic::Ordering::SeqCst) {
        format!("Downloaded by {} — the link is used up.", l.by.lock().map(|b| b.clone()).unwrap_or_default())
    } else if l.done() || left == 0 {
        "The link has expired.".to_string()
    } else if public && url.is_none() {
        "Starting the Cloudflare quick tunnel…".to_string()
    } else {
        format!("Waiting for the download · expires in {} min", left.div_ceil(60))
    };
    ui::set_text(w("access.res.linkstate"), &state);
    if let Some(u) = url {
        if st(|s| s.qr_text != u) {
            ui::set_text(w("access.res.link"), &u);
            set_qr(&u);
        }
    }
    if l.done() {
        st(|s| s.link = None);
        ui::visible(w("access.res.stop"), false);
    }
}

fn latency_text(t: &VncTab) -> String {
    let Some(c) = &t.conn else { return "connecting…".into() };
    match c.state() {
        vnc::State::Connecting => "connecting…".into(),
        vnc::State::Closed(why) => format!("closed: {why}"),
        vnc::State::Connected => {
            let (wd, h, _) = c.size();
            match t.view.latency_ms() {
                Some(ms) => format!("● {ms} ms · {wd}×{h}"),
                None => format!("● {wd}×{h}"),
            }
        }
    }
}

fn signature() -> String {
    let count = |c: &str| items(c).iter().map(|v| v.to_string().len()).sum::<usize>();
    format!("{}|{}|{}|{}|{}", count(PCS), count(TUNNELS), count(CONNS), count(VPNS), st(|s| s.rdp.len() + s.vnc.len()))
}

fn render() {
    if root() == R_INVALID_ID {
        return;
    }
    let sig = signature();
    st(|s| s.sig = sig);
    render_summary();
    render_pcs();
    render_cf();
    render_vpns();
    render_conns();
}

fn chip(text: &str, class: &str, action: &str) -> String {
    let inner = if action.is_empty() {
        format!(r#"<Label Text="{}" Class="{class}"/>"#, esc(text))
    } else {
        format!(r#"<Button Text="{}" Style="Flat" Tooltip="How to install it" OnClicked="{}"/>"#, esc(text), esc(action))
    };
    format!(r#"<Border Class="chip" Padding="8,3">{inner}</Border>"#)
}

fn render_summary() {
    let host = w("access.summary");
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    let pcs = items(PCS);
    let ok_pcs = pcs.iter().filter(|p| s(p, "checked") == "ok").count();
    let (tunnels, healthy) = st(|s| (s.tunnels.len(), s.tunnels.iter().filter(|t| t.status == "healthy").count()));
    let vpns = items(VPNS).len();
    let online: usize = st(|s| s.vpn_status.values().map(|r| r.as_ref().map(|l| l.len()).unwrap_or(0)).sum());
    ui::add_xml(host, &chip(&format!("\u{f108} {} PCs · {ok_pcs} checked", pcs.len()), "dim", ""));
    ui::add_xml(host, &chip(&format!("\u{f0c2} {healthy}/{tunnels} tunnels healthy"), if tunnels > 0 && healthy == tunnels { "good" } else { "dim" }, ""));
    ui::add_xml(host, &chip(&format!("\u{f023} {vpns} VPN servers · {online} clients online"), "dim", ""));
    ui::add_xml(host, &chip(&format!("\u{f26c} {} connections · {} open", items(CONNS).len(), st(|s| s.vnc.len() + s.rdp.len())), "dim", ""));
    match st(|s| s.tools.clone()) {
        None => {
            ui::add_xml(host, &chip("checking the tools…", "muted", ""));
        }
        Some(t) => {
            for (label, ok, dep) in [("cloudflared", t.cloudflared.is_some(), "cloudflared"), ("openvpn", t.openvpn.is_some(), "openvpn"), ("FreeRDP", t.freerdp.is_some(), "freerdp"), ("NM-OpenVPN", t.nm_openvpn, "networkmanager-openvpn")] {
                let text = format!("{} {label}", if ok { "✓" } else { "✗" });
                let action = if ok { String::new() } else { format!("access.dep:{dep}") };
                ui::add_xml(host, &chip(&text, if ok { "good" } else { "bad" }, &action));
            }
        }
    }
}

// ---------- sorting of the saved lists (src/views/sort.rs) ----------

const SORT_PCS: &str = "access.pcs";
const SORT_TUNNELS: &str = "access.tunnels";
const SORT_VPNS: &str = "access.vpns";
const SORT_CONNS: &str = "access.conns";
const PCS_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind];
const TUNNEL_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Status];
const VPN_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Status];
const CONN_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind];

/// The sort dropdowns of the four lists, in their toolbars.
fn build_sorts() {
    sort::add_to_with(w("access.pcs.sort"), SORT_PCS, &PCS_MODES, &[(Mode::LastUsed, "Last opened"), (Mode::Status, "Check status"), (Mode::Kind, "System")], render_pcs);
    sort::add_to(w("access.cf.sort"), SORT_TUNNELS, &TUNNEL_MODES, render_cf);
    sort::add_to_with(w("access.vpn.sort"), SORT_VPNS, &VPN_MODES, &[(Mode::Status, "Clients online")], render_vpns);
    sort::add_to_with(w("access.conn.sort"), SORT_CONNS, &CONN_MODES, &[(Mode::LastUsed, "Last opened"), (Mode::Status, "Open first"), (Mode::Kind, "VNC / RDP")], render_conns);
}

// ---------- 1. PCs ----------

fn render_pcs() {
    let list = w("access.pcs.list");
    if list == R_INVALID_ID {
        return;
    }
    ui::clear(list);
    let mut pcs = items(PCS);
    let keys = sort::Keys::json("name")
        .status(|p: &Value| match s(p, "checked") {
            "ok" => "0".to_string(),
            "bad" => "2".to_string(),
            _ => "1".to_string(),
        })
        .kind(|p: &Value| target::spec_of(p).os().label().to_string());
    sort::apply(&mut pcs, sort::mode(SORT_PCS, &PCS_MODES), &keys);
    if pcs.is_empty() {
        ui::add_xml(list, r#"<Border Class="card" Padding="16"><VBox Spacing="6"><Label Text="No target PC yet" TextSize="15"/><Label Class="muted" Wrap="true" Text="New PC asks for its system, how it is reached (Cloudflare Tunnel, OpenVPN, the LAN) and its services, then writes one setup script with a tutorial. Send it to the PC, run it there, then press Check connection."/></VBox></Border>"#);
        return;
    }
    for p in &pcs {
        let id = s(p, "id");
        let spec = target::spec_of(p);
        let mut svc = Vec::new();
        if spec.ssh {
            svc.push("SSH".to_string());
        }
        if spec.desktop() != target::Desktop::None {
            svc.push(spec.desktop().key().to_uppercase());
        }
        for wp in &spec.web {
            svc.push(format!("web :{wp}"));
        }
        if !spec.lan_subnet.is_empty() {
            svc.push(format!("LAN {}", spec.lan_subnet));
        }
        let badges = [spec.os().label().to_string(), target::path_label(&spec), svc.join(" · ")];
        let (state, class) = match s(p, "checked") {
            "ok" => (format!("✓ checked {}", s(p, "checkedAt")), "good"),
            "bad" => (format!("✗ last check failed {}", s(p, "checkedAt")), "bad"),
            _ => ("not checked yet".to_string(), "muted"),
        };
        let hosts: Vec<String> = spec.cf_rules.iter().map(|r| r.hostname.clone()).collect();
        let host_line = if !hosts.is_empty() {
            hosts.join("  ")
        } else if spec.openvpn && !spec.vpn_ip.is_empty() {
            format!("VPN {}", spec.vpn_ip)
        } else {
            s_owned(p, "host")
        };
        let xml = format!(
            r#"<Border Class="card" Padding="12" Tooltip="Double-click the name to rename · right-click for more"><VBox Spacing="6">
  <WrapBox Spacing="8"><HBox><Label Name="access.pcname:{id}" Text="{name}" TextSize="15" Slot.VAlign="Center"/></HBox><Label Class="{class}" Text="{state}" Slot.VAlign="Center"/></WrapBox>
  <Label Class="dim" Wrap="true" Text="{badges}"/>
  <Label Class="mono" Wrap="true" Text="{hosts}"/>
  <WrapBox Spacing="6">
    <Button Text="&#xf120; Open SSH" Enabled="{ssh}" OnClicked="access.pc.ssh:{id}"/>
    <Button Text="&#xf108; Open VNC/RDP" Enabled="{desk}" OnClicked="access.pc.view:{id}"/>
    <Button Text="&#xf0ac; Open web" Enabled="{web}" OnClicked="access.pc.web:{id}"/>
    <Button Name="access.pc.check-btn:{id}" Text="&#xf00c; Check connection" OnClicked="access.pc.check:{id}"/>
    <Button Text="&#xf1c6; Package" Style="Flat" Tooltip="Generate the script and the package again" OnClicked="access.pc.pkg:{id}"/>
    <Button Text="&#xf040;" Style="Flat" Tooltip="Edit" OnClicked="access.pc.edit:{id}"/>
    <Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Forget this PC (Undo puts it back). Its tunnel, VPN client and SSH server stay." OnClicked="access.pc.del:{id}"/>
  </WrapBox>
</VBox></Border>"#,
            name = esc(s(p, "name")),
            state = esc(&state),
            badges = esc(&badges.join("  ·  ")),
            hosts = esc(&host_line),
            ssh = spec.ssh,
            desk = spec.desktop() != target::Desktop::None,
            web = !spec.web.is_empty(),
            id = esc(id)
        );
        let card = ui::add_xml(list, &xml);
        let (i1, i2) = (id.to_string(), id.to_string());
        let (ssh, desk, web) = (spec.ssh, spec.desktop() != target::Desktop::None, !spec.web.is_empty());
        lively::card(
            card,
            CardHooks::new()
                .menu(move |x, y| {
                    let e = esc(&i1);
                    let on = |ok: bool, a: &str| if ok { format!("{a}:{e}") } else { String::new() };
                    let items: Vec<(&str, String)> = vec![
                        ("Open SSH", on(ssh, "access.pc.ssh")),
                        ("Open VNC / RDP", on(desk, "access.pc.view")),
                        ("Open web", on(web, "access.pc.web")),
                        ("Check connection", format!("access.pc.check:{e}")),
                        ("-", String::new()),
                        ("Rename", format!("access.pc.rename:{e}")),
                        ("Edit…", format!("access.pc.edit:{e}")),
                        ("Package (script and tutorial) again", format!("access.pc.pkg:{e}")),
                        ("-", String::new()),
                        ("Delete", format!("access.pc.del:{e}")),
                    ];
                    ui::context_menu(app::window(), x, y, &items);
                })
                .double(move |_| rename_inline(PCS, &i2)),
        );
    }
    lively::apply_busy();
}

/// Renames a saved PC, VPN server or connection in place (its name label becomes a text input).
fn rename_inline(collection: &'static str, id: &str) {
    let label = w(&format!("{}:{id}", match collection {
        PCS => "access.pcname",
        VPNS => "access.vpnname",
        _ => "access.connname",
    }));
    let Some(v) = item(collection, id) else { return };
    let id = id.to_string();
    lively::rename_label(label, s(&v, "name"), move |name| {
        if let Some(mut v) = item(collection, &id) {
            v["name"] = json!(name);
            put(collection, &v);
            crate::views::motion::toast_ok(&format!("Renamed to {name}"));
        }
        render();
    });
}

fn pcs_page(i: i32) {
    unsafe {
        Rtab_view_set_active(w("access.tabs"), TAB_PCS);
        Rswitcher_set_index(w("access.pcs.sw"), i);
    }
}

fn vpn_profiles() -> Vec<ovpn::Profile> {
    items(VPNS).iter().map(ovpn::Profile::from_json).collect()
}

/// Opens the wizard, empty or with a saved PC.
fn wizard(edit: Option<Value>) {
    st(|s| s.wiz_edit = edit.as_ref().map(|v| s_owned(v, "id")));
    ui::set_text(w("access.wiz.title"), if edit.is_some() { "Edit PC" } else { "New PC" });
    let spec = edit.as_ref().map(target::spec_of).unwrap_or_else(|| target::Spec { ssh: true, cloudflare: true, desktop: Some(target::Desktop::Vnc), ..Default::default() });
    ui::set_input_text(w("access.wiz.name"), &spec.name);
    ui::set_input_text(w("access.wiz.user"), &spec.user);
    ui::set_input_text(w("access.wiz.host"), edit.as_ref().map(|v| s(v, "host")).unwrap_or(""));
    unsafe { Rcombo_box_set_selected(w("access.wiz.os"), target::Os::ALL.iter().position(|o| *o == spec.os()).unwrap_or(0) as c_int) };
    set_checked(w("access.wiz.cf"), spec.cloudflare);
    set_checked(w("access.wiz.vpn"), spec.openvpn);
    set_checked(w("access.wiz.lan"), spec.lan);
    set_checked(w("access.wiz.ssh"), spec.ssh);
    unsafe {
        Rcombo_box_set_selected(
            w("access.wiz.desktop"),
            match spec.desktop() {
                target::Desktop::None => 0,
                target::Desktop::Vnc => 1,
                target::Desktop::Rdp => 2,
            },
        )
    };
    ui::set_input_text(w("access.wiz.deskpw"), "");
    ui::set_input_text(w("access.wiz.vpnpass"), "");
    ui::set_input_text(w("access.wiz.web"), &spec.web.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", "));
    ui::set_input_text(w("access.wiz.subnet"), &spec.lan_subnet);
    let v = edit.clone().unwrap_or_else(|| json!({}));
    ui::set_input_text(w("access.wiz.domain"), s(&v, "domain"));
    ui::set_input_text(w("access.wiz.vpnuser"), s(&v, "vpnUser"));
    unsafe { Rcombo_box_set_selected(w("access.wiz.naming"), if s(&v, "naming") == "flat" { 1 } else { 0 }) };
    let a = cf::Allow::from_json(&v["access"]);
    ui::set_input_text(w("access.wiz.emails"), &a.emails.join(", "));
    ui::set_input_text(w("access.wiz.emaildomain"), &a.email_domain);
    set_checked(w("access.wiz.otp"), a.one_time_pin);
    // the zones of the API token, and the VPN servers
    let zones = st(|s| s.zones.clone());
    let mut zl: Vec<String> = zones.iter().map(|z| z.1.clone()).collect();
    zl.push("Manual (no API token): type the domain".into());
    let want = if s(&v, "zoneId").is_empty() { setting(CF_ZONE) } else { s_owned(&v, "zoneId") };
    let zsel = if setting(CF_TOKEN).is_empty() || s(&v, "cfMode") == "manual" { zl.len() - 1 } else { zones.iter().position(|z| z.0 == want).unwrap_or(0) };
    combo_fill(w("access.wiz.zone"), &zl, zsel as i32);
    let vpns = vpn_profiles();
    let mut vl: Vec<String> = vpns.iter().map(|p| format!("{} ({}:{} {})", p.name, p.host, p.port, p.proto)).collect();
    if vl.is_empty() {
        vl.push("No VPN server yet: make one in the OpenVPN tab".into());
    }
    let vsel = vpns.iter().position(|p| p.id == s(&v, "vpnId")).unwrap_or(0) as i32;
    st(|s| s.wiz_vpn_ids = vpns.iter().map(|p| p.id.clone()).collect());
    combo_fill(w("access.wiz.vpnserver"), &vl, vsel);
    ui::set_text(w("access.wiz.status"), if edit.is_some() { "Leave the passwords empty to keep the saved ones." } else { "" });
    wiz_update();
    pcs_page(1);
}

fn wiz_os() -> target::Os {
    target::Os::ALL.get(combo(w("access.wiz.os")).max(0) as usize).copied().unwrap_or(target::Os::Linux)
}

fn wiz_desktop() -> target::Desktop {
    match combo(w("access.wiz.desktop")) {
        1 => target::Desktop::Vnc,
        2 => target::Desktop::Rdp,
        _ => target::Desktop::None,
    }
}

fn wiz_api() -> bool {
    !setting(CF_TOKEN).is_empty() && (combo(w("access.wiz.zone")).max(0) as usize) < st(|s| s.zones.len())
}

/// Shows the parts of the wizard that apply, with their hints.
fn wiz_update() {
    let r = root();
    ui::visible(w("access.wiz.cfbox"), checked_in(r, "access.wiz.cf"));
    ui::visible(w("access.wiz.vpnbox"), checked_in(r, "access.wiz.vpn"));
    let os = wiz_os();
    ui::set_text(
        w("access.wiz.os.hint"),
        match os {
            target::Os::Linux => "Linux: the script finds the desktop itself (GNOME, KDE Plasma 6, Hyprland / Sway, X11, or none) and uses apt, dnf, pacman or zypper.",
            target::Os::Windows => "Windows: run as Administrator. Remote Desktop (RDP) needs Windows Pro / Enterprise; on Windows Home pick VNC (TightVNC as a service).",
            target::Os::Mac => "macOS: Remote Login (SSH) and Screen Sharing (VNC). A few switches in System Settings must be clicked by hand: the tutorial lists them.",
            target::Os::Docker => "Docker: a docker-compose.yml with cloudflared and / or an OpenVPN client container (network_mode: host), for services that already run on that host.",
        },
    );
    let api = wiz_api();
    ui::visible(w("access.wiz.domain"), !api);
    ui::set_text(
        w("access.wiz.cf.hint"),
        &format!(
            "{} Nested names (ssh.office.example.com) are not covered by the free Universal SSL certificate (one level only): use Flat names, or an Advanced Certificate / Total TLS.",
            if api { "API mode: Neximus creates the tunnel, its hostnames (DNS) and the optional Access login now, and puts the tunnel token in the script." } else { "Manual mode: the package gets cloudflare-tunnel.sh (cloudflared tunnel login / create / route / run) and config.yml; Access logins are then set in the Zero Trust dashboard." }
        ),
    );
    let vpns = vpn_profiles();
    let vhint = match vpns.get(combo(w("access.wiz.vpnserver")).max(0) as usize) {
        Some(p) => format!("The PC gets a client certificate of {} with the fixed address {}{}.", p.name, p.next_ip().unwrap_or_default(), if p.userpass { "; this VPN also asks for a username and password" } else { "" }),
        None => "Make a VPN server in the OpenVPN tab first.".into(),
    };
    ui::set_text(w("access.wiz.vpn.hint"), &vhint);
    let dh = match (os, wiz_desktop()) {
        (_, target::Desktop::None) => "",
        (target::Os::Docker, _) => "Docker forwards to the desktop server that already runs on the host.",
        (target::Os::Linux, target::Desktop::Vnc) => "VNC: x11vnc / TigerVNC on X11, wayvnc on Hyprland / Sway (no VNC password there: it listens on localhost and is reached through SSH or the tunnel), a virtual XFCE desktop when nobody is logged in. VNC uses only the first 8 characters of the password.",
        (target::Os::Linux, target::Desktop::Rdp) => "RDP: GNOME Remote Desktop (with the password above), KRDP on KDE Plasma 6 (finish in System Settings), xrdp on other X11 desktops. Opened with FreeRDP.",
        (target::Os::Windows, target::Desktop::Rdp) => "RDP with Network Level Authentication: you log in with the Windows account (no password needed here).",
        (target::Os::Windows, target::Desktop::Vnc) => "TightVNC as a service, with the password above (8 characters at most).",
        (target::Os::Mac, target::Desktop::Rdp) => "macOS has no RDP server: pick VNC (Screen Sharing).",
        (target::Os::Mac, target::Desktop::Vnc) => "Screen Sharing with a VNC password (the password above).",
    };
    ui::set_text(w("access.wiz.desk.hint"), dh);
}

/// The spec typed in the wizard (without the tunnel token and the VPN key yet), and the extra fields of the PC.
fn wiz_spec() -> Result<(target::Spec, Value), String> {
    let r = root();
    let name = input(r, "access.wiz.name");
    let subnet = input(r, "access.wiz.subnet");
    let mut spec = target::Spec {
        slug: core::slug(&name),
        name,
        os: Some(wiz_os()),
        cloudflare: checked_in(r, "access.wiz.cf"),
        openvpn: checked_in(r, "access.wiz.vpn"),
        lan: checked_in(r, "access.wiz.lan"),
        ssh: checked_in(r, "access.wiz.ssh"),
        desktop: Some(wiz_desktop()),
        web: core::port_list(&input(r, "access.wiz.web"))?,
        lan_subnet: if subnet.is_empty() { String::new() } else { core::norm_cidr(&subnet).ok_or("The whole LAN must look like 192.168.1.0/24.")? },
        user: input(r, "access.wiz.user"),
        vnc_password: ui::input_text(w("access.wiz.deskpw")),
        ..Default::default()
    };
    let edit = st(|s| s.wiz_edit.clone()).and_then(|id| item(PCS, &id));
    if spec.vnc_password.is_empty() {
        if let Some(e) = &edit {
            spec.vnc_password = unprotect(s(e, "deskPwEnc"));
        }
    }
    let mut extra = json!({ "host": input(r, "access.wiz.host") });
    if spec.cloudflare {
        let zones = st(|s| s.zones.clone());
        let zi = combo(w("access.wiz.zone")).max(0) as usize;
        let api = wiz_api();
        let domain = if api { zones[zi].1.clone() } else { input(r, "access.wiz.domain").trim_matches('.').to_lowercase() };
        if !core::valid_hostname(&domain) || !domain.contains('.') {
            return Err("Type the domain of the hostnames (a zone of your Cloudflare account, such as example.com).".into());
        }
        let naming = if combo(w("access.wiz.naming")) == 1 { cf::Naming::Flat } else { cf::Naming::Nested };
        spec.cf_rules = cf::pc_rules(naming, &spec.slug, &domain, spec.ssh, spec.desktop().kind(), 0, &spec.web);
        spec.cf_tunnel_name = format!("neximus-{}", spec.slug);
        let emails: Vec<String> = input(r, "access.wiz.emails").split(|c: char| c == ',' || c.is_whitespace()).filter(|e| e.contains('@')).map(String::from).collect();
        let allow = cf::Allow { emails, email_domain: input(r, "access.wiz.emaildomain"), one_time_pin: checked_in(r, "access.wiz.otp") };
        extra["domain"] = json!(domain);
        extra["naming"] = json!(if naming == cf::Naming::Flat { "flat" } else { "nested" });
        extra["access"] = allow.to_json();
        extra["cfMode"] = json!(if api { "api" } else { "manual" });
        if api {
            extra["zoneId"] = json!(zones[zi].0);
        }
    }
    if spec.openvpn {
        let ids = st(|s| s.wiz_vpn_ids.clone());
        let vid = ids.get(combo(w("access.wiz.vpnserver")).max(0) as usize).cloned().ok_or("Make a VPN server in the OpenVPN tab first.")?;
        spec.ovpn_user = input(r, "access.wiz.vpnuser");
        spec.ovpn_password = ui::input_text(w("access.wiz.vpnpass"));
        if spec.ovpn_password.is_empty() {
            if let Some(e) = &edit {
                spec.ovpn_password = unprotect(s(e, "vpnPassEnc"));
            }
        }
        extra["vpnId"] = json!(vid);
        extra["vpnUser"] = json!(spec.ovpn_user);
        extra["vpnPassEnc"] = json!(protect(&spec.ovpn_password));
    }
    Ok((spec, extra))
}

fn wiz_generate() {
    let (mut spec, extra) = match wiz_spec() {
        Ok(x) => x,
        Err(e) => return ui::set_text(w("access.wiz.status"), &e),
    };
    // checked before anything is made at Cloudflare or in the PKI
    if let Err(e) = spec.check() {
        return ui::set_text(w("access.wiz.status"), &e);
    }
    let pc_id = st(|s| s.wiz_edit.clone()).unwrap_or_else(core::uuid);
    let old = item(PCS, &pc_id);
    let mut pc = target::pc_json(&pc_id, &spec, extra.clone());
    pc["deskPwEnc"] = json!(protect(&spec.vnc_password));
    pc["createdAt"] = json!(old.as_ref().map(|o| s_owned(o, "createdAt")).filter(|c| !c.is_empty()).unwrap_or_else(core::iso_now));
    for k in ["checked", "checkedAt", "serverId", "tunnelId", "lastUsed"] {
        if let Some(o) = &old {
            if !o[k].is_null() {
                pc[k] = o[k].clone();
            }
        }
    }
    if spec.openvpn {
        match vpn_client_for_pc(s(&extra, "vpnId"), &pc_id, &spec) {
            Ok((text, ip, subnet, cn)) => {
                spec.ovpn = text;
                spec.vpn_ip = ip.clone();
                spec.vpn_subnet = subnet;
                pc["vpnIp"] = json!(ip);
                pc["vpnCn"] = json!(cn);
            }
            Err(e) => return ui::set_text(w("access.wiz.status"), &e),
        }
    }
    let api = s(&extra, "cfMode") == "api";
    let existing_tunnel = old.as_ref().map(|o| s_owned(o, "tunnelId")).filter(|t| !t.is_empty()).and_then(|t| item(TUNNELS, &t)).filter(|t| (s(t, "mode") == "api") == api);
    if spec.cloudflare && api {
        let Some(t) = live() else { return ui::set_text(w("access.wiz.status"), "Set the API token in the Cloudflare Tunnel tab first.") };
        let account = setting(CF_ACCOUNT);
        let zone = s_owned(&extra, "zoneId");
        let rules = spec.cf_rules.clone();
        let networks: Vec<String> = if spec.lan_subnet.is_empty() { Vec::new() } else { vec![spec.lan_subnet.clone()] };
        let allow = cf::Allow::from_json(&extra["access"]);
        let name = spec.cf_tunnel_name.clone();
        ui::set_text(w("access.wiz.status"), "Talking to Cloudflare: tunnel, ingress, DNS, Access, routes…");
        ui::set_attr(w("access.wiz.go"), "Enabled", "false");
        bg(
            move || -> Result<(cf::Made, Value), String> {
                let api = cf::Api { t: &t };
                match existing_tunnel {
                    // the PC has a tunnel already: same tunnel, new ingress
                    Some(rec) => {
                        let made = api.edit_ingress(&account, &zone, cf::Made::from_json(&rec["made"]), &rules, !networks.is_empty())?;
                        let mut made = made;
                        made.token = api.token(&account, &made.tunnel_id)?;
                        Ok((made, rec))
                    }
                    None => {
                        let plan = cf::Plan { account: account.clone(), zone: zone.clone(), name: name.clone(), rules: rules.clone(), networks: networks.clone(), access: (!allow.is_empty()).then_some(allow) };
                        let made = api.provision(&plan, &|_| {})?;
                        let rec = json!({ "id": made.tunnel_id, "name": name, "mode": "api", "accountId": account, "zoneId": zone, "networks": networks, "createdAt": core::iso_now() });
                        Ok((made, rec))
                    }
                }
            },
            move |r| {
                ui::set_attr(w("access.wiz.go"), "Enabled", "true");
                match r {
                    Err(e) => ui::set_text(w("access.wiz.status"), &format!("Cloudflare: {e}")),
                    Ok((made, mut rec)) => {
                        rec["made"] = made.to_json();
                        rec["tokenEnc"] = json!(protect(&made.token));
                        rec["pcId"] = pc["id"].clone();
                        rec["rules"] = json!(spec.cf_rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>());
                        put(TUNNELS, &rec);
                        pc["tunnelId"] = json!(made.tunnel_id);
                        if !made.warnings.is_empty() {
                            toast_error(&made.warnings.join("; "));
                        }
                        spec.cf_token = made.token;
                        finish_generate(spec, pc);
                        load_cf();
                    }
                }
            },
        );
        return;
    }
    if spec.cloudflare {
        // manual mode: Neximus keeps the plan; the tunnel itself is made on the PC by cloudflare-tunnel.sh
        let rec = json!({ "id": format!("manual-{}", spec.slug), "name": spec.cf_tunnel_name, "mode": "manual", "rules": spec.cf_rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>(), "networks": if spec.lan_subnet.is_empty() { json!([]) } else { json!([spec.lan_subnet]) }, "pcId": pc_id, "createdAt": core::iso_now() });
        put(TUNNELS, &rec);
        pc["tunnelId"] = rec["id"].clone();
    }
    finish_generate(spec, pc);
}

fn finish_generate(spec: target::Spec, pc: Value) {
    match target::build(&spec, "") {
        Err(e) => ui::set_text(w("access.wiz.status"), &e),
        Ok(pkg) => {
            put(PCS, &pc);
            add_connections(&pc, &spec);
            st(|s| {
                s.generated = Some(Generated { pc_id: s_owned(&pc, "id"), spec, pkg });
                s.wiz_edit = None;
            });
            show_result();
            render();
        }
    }
}

/// The client of a PC on a VPN server (made the first time): (.ovpn, its address, the VPN network, its CN).
fn vpn_client_for_pc(vpn_id: &str, pc_id: &str, spec: &target::Spec) -> Result<(String, String, String, String), String> {
    let mut p = vpn_profiles().into_iter().find(|p| p.id == vpn_id).ok_or("That VPN server no longer exists.")?;
    let lan: Vec<String> = if spec.lan_subnet.is_empty() { Vec::new() } else { vec![spec.lan_subnet.clone()] };
    let i = match p.clients.iter().position(|c| c.pc_id == pc_id && !c.revoked) {
        Some(i) => {
            if p.clients[i].lan != lan {
                p.clients[i].lan = lan;
                toast("The LAN behind this PC changed: deploy the VPN server again so it routes it.");
            }
            i
        }
        None => {
            let mut cn = spec.slug.clone();
            let mut k = 2;
            while p.clients.iter().any(|c| c.cn == cn) {
                cn = format!("{}-{k}", spec.slug);
                k += 1;
            }
            let ip = p.next_ip().ok_or("The VPN network is full.")?;
            let c = issue_client(&p, &cn, "pc", &ip, lan, pc_id)?;
            toast(if !c.lan.is_empty() || p.deployed_at.is_empty() { "Deploy the VPN server (again) so it knows this PC's address and LAN." } else { "Push the clients of the VPN server (OpenVPN tab) so it gives this PC its fixed address." });
            p.clients.push(c);
            p.clients.len() - 1
        }
    };
    put(VPNS, &p.to_json());
    let c = &p.clients[i];
    let sec = ovpn::ClientSecrets { key: unprotect(&c.key_enc), tls_crypt: unprotect(&p.tls_crypt_enc) };
    if sec.key.is_empty() || sec.tls_crypt.is_empty() {
        return Err("The keys of this VPN cannot be decrypted on this machine.".into());
    }
    Ok((ovpn::client_ovpn(&p, c, &sec), c.fixed_ip.clone(), core::norm_cidr(&p.subnet).unwrap_or_default(), c.cn.clone()))
}

fn issue_client(p: &ovpn::Profile, cn: &str, kind: &str, ip: &str, lan: Vec<String>, pc_id: &str) -> Result<ovpn::Client, String> {
    let ca_key = unprotect(&p.ca_key_enc);
    if ca_key.is_empty() {
        return Err("The CA key of this VPN cannot be decrypted on this machine.".into());
    }
    let issued = pki::issue(&p.ca_cert, &ca_key, cn, pki::Role::Client, pki::KeyKind::from_key(&p.key_kind), p.days.max(1))?;
    Ok(ovpn::Client { cn: cn.into(), kind: kind.into(), pc_id: pc_id.into(), serial: issued.serial, cert: issued.cert, key_enc: protect(&issued.key), fixed_ip: ip.into(), lan, created_at: core::iso_now(), not_after: issued.not_after, ..Default::default() })
}

/// The VNC / RDP connection of a PC in the saved list.
fn add_connections(pc: &Value, spec: &target::Spec) {
    let d = spec.desktop();
    let Some(kind) = d.kind() else { return };
    let pc_id = s(pc, "id");
    let existing = items(CONNS).into_iter().find(|c| s(c, "pcId") == pc_id);
    let (route, host) = if let Some(r) = spec.cf_rules.iter().find(|r| r.kind == kind) {
        (routes::Route::Cloudflared { hostname: r.hostname.clone() }, String::new())
    } else if spec.openvpn && !spec.vpn_ip.is_empty() {
        (routes::Route::Vpn, spec.vpn_ip.clone())
    } else {
        (routes::Route::Direct, s_owned(pc, "host"))
    };
    let mut c = json!({
        "id": existing.as_ref().map(|c| s_owned(c, "id")).unwrap_or_else(core::uuid),
        "name": spec.name,
        "kind": if kind == cf::Kind::Rdp { "rdp" } else { "vnc" },
        "host": host,
        "port": d.port(),
        "user": spec.user,
        "domain": "",
        "passwordEnc": if kind == cf::Kind::Vnc || spec.os() == target::Os::Linux { s_owned(pc, "deskPwEnc") } else { String::new() },
        "route": route.to_json(),
        "pcId": pc_id,
        "sshServerId": s(pc, "serverId"),
        "quality": "broadband",
        "createdAt": core::iso_now(),
        "viewOnly": false,
        "dynamic": true,
        "clipboard": true,
        "drive": "",
        "gfx": "auto",
    });
    if let Some(e) = existing {
        for k in ["quality", "viewOnly", "drive", "gfx", "domain", "lastUsed", "createdAt"] {
            if !e[k].is_null() {
                c[k] = e[k].clone();
            }
        }
    }
    put(CONNS, &c);
}

fn show_result() {
    let Some((title, secrets, tutorial, script, script_name)) = st(|s| s.generated.as_ref().map(|g| (g.spec.name.clone(), g.pkg.secrets.clone(), g.pkg.tutorial.clone(), g.pkg.script.clone(), g.pkg.script_name.clone()))) else { return };
    ui::set_text(w("access.res.title"), &format!("{title}: ready"));
    ui::set_text(w("access.res.secrets"), &if secrets.is_empty() { String::new() } else { format!("\u{f071} The package holds {}: anyone who opens it can reach this PC. Send it privately, protect it with a passphrase, and delete it after the setup.", secrets.join(", ")) });
    ui::set_text(w("access.res.tutorial"), &tutorial);
    ui::set_text(w("access.res.scriptname"), &format!("Script: {script_name}"));
    set_editor(w("access.res.scripttext"), &script);
    ui::clear(w("access.res.checks"));
    ui::set_text(w("access.res.link"), "");
    ui::set_text(w("access.res.linkstate"), "");
    st(|s| {
        s.qr = None;
        s.qr_text.clear();
    });
    unsafe { Rwidget_invalidate(w("access.res.qr")) };
    pcs_page(2);
}

/// The package bytes and the file name (encrypted when the passphrase is on).
fn package_bytes() -> Result<(Vec<u8>, String), String> {
    let protect_on = checked_in(root(), "access.res.protect");
    let pass = ui::input_text(w("access.res.pass"));
    if protect_on && pass.chars().count() < 8 {
        return Err("Type a passphrase of 8 characters or more.".into());
    }
    let spec = st(|s| s.generated.as_ref().map(|g| g.spec.clone())).ok_or("Generate the package first.")?;
    let slug = spec.slug.clone();
    let enc_name = format!("neximus-{slug}.zip.enc");
    let note = if protect_on { format!("This package was protected with a passphrase. Open it with: `{}` (the passphrase is asked).", core::zip::decrypt_command(&enc_name, &format!("neximus-{slug}.zip"))) } else { String::new() };
    let pkg = target::build(&spec, &note)?;
    let data = target::zip(&pkg, core::now_ms() / 1000);
    if protect_on {
        Ok((core::zip::encrypt(&data, &pass)?, enc_name))
    } else {
        Ok((data, format!("neximus-{slug}.zip")))
    }
}

fn save_script() {
    let Some((name, script)) = st(|s| s.generated.as_ref().map(|g| (g.pkg.script_name.clone(), g.pkg.script.clone()))) else { return };
    if let Some(path) = save_dialog("Save the setup script", &name) {
        match write_private(&path, script.as_bytes(), if name.ends_with(".sh") { 0o700 } else { 0o600 }) {
            Ok(()) => toast(&format!("Saved {path}")),
            Err(e) => toast_error(&e),
        }
    }
}

fn save_zip() {
    match package_bytes() {
        Err(e) => toast_error(&e),
        Ok((data, name)) => {
            if let Some(path) = save_dialog("Save the package", &name) {
                match write_private(&path, &data, 0o600) {
                    Ok(()) if name.ends_with(".enc") => toast(&format!("Saved {path}. Open it with: {}", core::zip::decrypt_command(&name, &name.replace(".enc", "")))),
                    Ok(()) => toast(&format!("Saved {path}")),
                    Err(e) => toast_error(&e),
                }
            }
        }
    }
}

fn start_link(public: bool) {
    let (data, name) = match package_bytes() {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    if public && core::which("cloudflared").is_none() {
        return toast_error("cloudflared is not installed on this machine: the public link needs it.");
    }
    let ttl = match combo(w("access.res.ttl")) {
        0 => 600,
        2 => 86400,
        _ => 3600,
    };
    stop_link();
    let link = match share::serve(data, &name, !public, Duration::from_secs(ttl)) {
        Ok(l) => l,
        Err(e) => return toast_error(&e),
    };
    if public {
        if let Err(e) = share::quick_tunnel(&link) {
            link.stop();
            return toast_error(&e);
        }
        ui::set_text(w("access.res.link"), "");
    } else {
        match core::lan_ip() {
            Some(ip) => {
                let u = link.url(&ip);
                ui::set_text(w("access.res.link"), &u);
                set_qr(&u);
            }
            None => toast_error("This machine has no LAN address."),
        }
    }
    ui::visible(w("access.res.stop"), true);
    st(|s| {
        s.link = Some(link);
        s.link_public = public;
    });
}

fn stop_link() {
    if let Some(l) = st(|s| s.link.take()) {
        l.stop();
    }
    ui::visible(w("access.res.stop"), false);
}

fn set_qr(text: &str) {
    let q = qr::encode(text).ok();
    st(|s| {
        s.qr = q;
        s.qr_text = text.to_string();
    });
    unsafe { Rwidget_invalidate(w("access.res.qr")) };
}

unsafe extern "C" fn qr_paint(_w: Rid, painter: *mut RPainter, width: f32, height: f32, _d: *mut c_void) {
    ST.with(|s| {
        let s = s.borrow();
        let side = width.min(height);
        // a QR code is black on white in both themes (scanners need the contrast)
        Rdraw_rect(painter, 0.0, 0.0, side, side, 8.0, 1.0, 1.0, 1.0, 1.0);
        let Some(q) = &s.qr else {
            let msg = cstr("Start a link: its QR code shows here");
            Rdraw_text(painter, R_INVALID_ID, 0.0, 10.0, side / 2.0 - 8.0, msg.as_ptr(), 0.28, 0.33, 0.41, 1.0);
            return;
        };
        let m = (side / (q.size as f32 + 8.0)).floor().max(1.0);
        let off = ((side - m * q.size as f32) / 2.0).floor();
        for y in 0..q.size {
            for x in 0..q.size {
                if q.dark(x, y) {
                    Rdraw_rect(painter, off + x as f32 * m, off + y as f32 * m, m, m, 0.0, 0.0, 0.0, 0.0, 1.0);
                }
            }
        }
    });
}

fn save_qr() {
    let t = st(|s| s.qr_text.clone());
    if t.is_empty() {
        return toast_error("Start a one-time link first: the QR code holds its address.");
    }
    if let Some(path) = save_dialog("Save the QR code", "neximus-link-qr.png") {
        match qr::png(&t, 8).and_then(|p| crate::os::fs::write(&path, p).map_err(|e| e.to_string())) {
            Ok(()) => toast(&format!("Saved {path}")),
            Err(e) => toast_error(&e),
        }
    }
}

/// Generates the package of a saved PC again (its secrets read back: token, VPN key, passwords).
fn regenerate(id: &str) {
    let Some(pc) = item(PCS, id) else { return };
    let mut spec = target::spec_of(&pc);
    spec.vnc_password = unprotect(s(&pc, "deskPwEnc"));
    spec.ovpn_user = s_owned(&pc, "vpnUser");
    spec.ovpn_password = unprotect(s(&pc, "vpnPassEnc"));
    if spec.cloudflare {
        if let Some(t) = item(TUNNELS, s(&pc, "tunnelId")) {
            spec.cf_token = unprotect(s(&t, "tokenEnc"));
            spec.cf_tunnel_name = s_owned(&t, "name");
        }
    }
    if spec.openvpn {
        match vpn_client_for_pc(s(&pc, "vpnId"), id, &spec) {
            Ok((o, ip, net, _)) => {
                spec.ovpn = o;
                spec.vpn_ip = ip;
                spec.vpn_subnet = net;
            }
            Err(e) => return toast_error(&e),
        }
    }
    match target::build(&spec, "") {
        Err(e) => toast_error(&e),
        Ok(pkg) => {
            st(|s| s.generated = Some(Generated { pc_id: id.to_string(), spec, pkg }));
            show_result();
        }
    }
}

// ---------- the connection check ----------

fn check_pc(id: &str) {
    if st(|s| std::mem::replace(&mut s.checking, true)) {
        return toast("A check is already running.");
    }
    let Some(pc) = item(PCS, id) else {
        st(|s| s.checking = false);
        return;
    };
    let spec = target::spec_of(&pc);
    let mut plan = check::Plan { name: spec.name.clone(), ..Default::default() };
    if spec.cloudflare {
        plan.via_cloudflare = true;
        plan.services = spec.cf_rules.iter().map(|r| check::Service { kind: r.kind, hostname: r.hostname.clone(), port: r.port() }).collect();
        if let (Some(t), Some(rec)) = (live(), item(TUNNELS, s(&pc, "tunnelId"))) {
            if s(&rec, "mode") == "api" {
                plan.tunnel = Some((Box::new(t), s_owned(&rec, "accountId"), s_owned(&rec, "id")));
            }
        }
    } else {
        plan.host = if spec.openvpn && !spec.vpn_ip.is_empty() { spec.vpn_ip.clone() } else { s_owned(&pc, "host") };
        if spec.ssh {
            plan.services.push(check::Service { kind: cf::Kind::Ssh, hostname: String::new(), port: 22 });
        }
        if let Some(k) = spec.desktop().kind() {
            plan.services.push(check::Service { kind: k, hostname: String::new(), port: spec.desktop().port() });
        }
        for p in &spec.web {
            plan.services.push(check::Service { kind: cf::Kind::Http, hostname: String::new(), port: *p });
        }
    }
    if spec.openvpn {
        if let Some(p) = vpn_profiles().into_iter().find(|p| p.id == s(&pc, "vpnId")) {
            if let Some(srv) = crate::remote::find_server(&p.server_id) {
                let pw = if server::has_password(&srv) { server::reveal_password(&srv).unwrap_or_default() } else { String::new() };
                plan.vpn = Some((srv, pw, s_owned(&pc, "vpnCn")));
            }
        }
    }
    if spec.ssh && !spec.user.is_empty() {
        plan.ssh_login = Some((spec.user.clone(), String::new(), String::new()));
    }
    pcs_page(2);
    if st(|s| s.generated.as_ref().map(|g| g.pc_id != id).unwrap_or(true)) {
        ui::set_text(w("access.res.title"), &format!("{}: connection check", spec.name));
        ui::set_text(w("access.res.secrets"), "");
    }
    let list = w("access.res.checks");
    ui::clear(list);
    ui::add_xml(list, r#"<Label Name="access.res.checking" Class="dim" Text="Checking…"/>"#);
    ui::set_attr(w("access.res.check"), "Enabled", "false");
    lively::busy_named(&format!("access.pc.check-btn:{id}"), "Checking…", render_pcs);
    lively::busy_named("access.res.check", "Checking…", || {});
    let pc_id = id.to_string();
    std::thread::spawn(move || {
        let results: Arc<parking_lot::Mutex<Vec<check::Step>>> = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let r2 = results.clone();
        check::run(plan, &move |step: check::Step| {
            r2.lock().push(step.clone());
            rt::post(move || {
                if root() == R_INVALID_ID {
                    return;
                }
                let xml = format!(
                    r#"<VBox Spacing="1"><Label Class="{}" Wrap="true" Text="{}"/>{}</VBox>"#,
                    if step.ok { "good" } else { "bad" },
                    esc(&format!("{} {} — {}", if step.ok { "✓" } else { "✗" }, step.label, step.detail)),
                    if step.hint.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("   {}", step.hint))) }
                );
                ui::add_xml(w("access.res.checks"), &xml);
            });
        });
        let steps = results.lock().clone();
        rt::post(move || check_done(&pc_id, &steps));
    });
}

fn check_done(pc_id: &str, steps: &[check::Step]) {
    st(|s| s.checking = false);
    if root() == R_INVALID_ID {
        return;
    }
    ui::set_attr(w("access.res.check"), "Enabled", "true");
    ui::visible(w("access.res.checking"), false);
    let ok = !steps.is_empty() && steps.iter().all(|s| s.ok);
    lively::busy_done(&format!("access.pc.check-btn:{pc_id}"), ok);
    lively::busy_done("access.res.check", ok);
    let Some(mut pc) = item(PCS, pc_id) else { return };
    pc["checked"] = json!(if ok { "ok" } else { "bad" });
    pc["checkedAt"] = json!(time_short());
    if ok {
        add_to_ssh(&mut pc);
        add_connections(&pc, &target::spec_of(&pc));
        toast("✓ The PC answers: it is in the SSH menu and in VNC / RDP.");
    } else {
        toast_error("Some checks failed: see the hints.");
    }
    put(PCS, &pc);
    render();
}

fn time_short() -> String {
    unsafe {
        let t = (core::now_ms() / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    }
}

/// The PC as a server of the SSH menu (Cloudflare: through `cloudflared access ssh`).
fn add_to_ssh(pc: &mut Value) {
    let spec = target::spec_of(pc);
    if !spec.ssh {
        return;
    }
    let (host, args) = match spec.cf_rules.iter().find(|r| r.kind == cf::Kind::Ssh) {
        Some(r) => (r.hostname.clone(), cf::ssh_proxy_args()),
        None if spec.openvpn && !spec.vpn_ip.is_empty() => (spec.vpn_ip.clone(), String::new()),
        None => (s_owned(pc, "host"), String::new()),
    };
    if host.is_empty() {
        return;
    }
    let existing = crate::remote::find_server(s(pc, "serverId"));
    let input = json!({ "name": spec.name, "protocol": "ssh", "host": host, "port": "", "username": spec.user, "args": args, "color": "#22d3ee" });
    match server::normalize(&input, existing.as_ref()) {
        Ok(v) => {
            app::with(|a| a.store.put("servers", s(&v, "id"), &v));
            pc["serverId"] = v["id"].clone();
            if let Some(mut c) = items(CONNS).into_iter().find(|c| s(c, "pcId") == s(pc, "id")) {
                c["sshServerId"] = v["id"].clone();
                put(CONNS, &c);
            }
        }
        Err(e) => toast_error(&format!("SSH menu: {e}")),
    }
}

fn open_ssh(id: &str) {
    let Some(mut pc) = item(PCS, id) else { return };
    if crate::remote::find_server(s(&pc, "serverId")).is_none() {
        add_to_ssh(&mut pc);
        put(PCS, &pc);
    }
    let sid = s_owned(&pc, "serverId");
    if sid.is_empty() {
        return toast_error("Type the LAN address of the PC (Edit), or reach it through Cloudflare / OpenVPN.");
    }
    crate::show_view("ssh");
    crate::views::ssh::connect(&sid);
}

fn open_web(id: &str) {
    let Some(pc) = item(PCS, id) else { return };
    let spec = target::spec_of(&pc);
    let url = match spec.cf_rules.iter().find(|r| r.kind == cf::Kind::Http) {
        Some(r) => format!("https://{}", r.hostname),
        None => {
            let host = if spec.openvpn && !spec.vpn_ip.is_empty() { spec.vpn_ip.clone() } else { s_owned(&pc, "host") };
            format!("http://{host}:{}", spec.web.first().copied().unwrap_or(80))
        }
    };
    if let Err(e) = crate::desktop::open_external(&url) {
        toast_error(&e);
    }
}

fn open_pc_desktop(id: &str) {
    match items(CONNS).into_iter().find(|c| s(c, "pcId") == id) {
        Some(c) => open_conn(s(&c, "id")),
        None => toast_error("This PC has no remote desktop: Edit it and pick VNC or RDP."),
    }
}

/// Forgets a PC and its saved VNC / RDP connections at once; Undo puts them back. The tunnel, the VPN client and the
/// SSH server stay (they are deleted in their own tab / menu).
fn delete_pc(id: &str) {
    let Some(pc) = item(PCS, id) else { return };
    let conns: Vec<Value> = items(CONNS).into_iter().filter(|c| s(c, "pcId") == id).collect();
    for c in &conns {
        close_vnc(s(c, "id"), true);
        del(CONNS, s(c, "id"));
    }
    del(PCS, id);
    render();
    let name = s_owned(&pc, "name");
    crate::views::motion::toast_undo(&format!("{name} forgotten"), move || {
        put(PCS, &pc);
        for c in &conns {
            put(CONNS, c);
        }
        render();
        crate::views::motion::toast_ok(&format!("{} is back", s(&pc, "name")));
    });
}

// ---------- 2. Cloudflare Tunnel ----------

fn live() -> Option<cf::Live> {
    let t = unprotect(&setting(CF_TOKEN));
    (!t.is_empty()).then_some(cf::Live { token: t })
}

fn load_cf() {
    let Some(t) = live() else {
        st(|s| {
            s.accounts.clear();
            s.zones.clear();
            s.tunnels.clear();
        });
        render_cf();
        return;
    };
    if st(|s| std::mem::replace(&mut s.cf_busy, true)) {
        return;
    }
    ui::set_text(w("access.cf.status"), "Reading your Cloudflare account…");
    lively::busy_named("access.cf.refresh", "Reading…", render_cf);
    render_cf();
    let want = setting(CF_ACCOUNT);
    bg(
        move || -> Result<(Vec<cf::Named>, String, Vec<cf::Named>, Vec<cf::TunnelInfo>, Option<String>), String> {
            let api = cf::Api { t: &t };
            let accounts = api.usable_accounts()?;
            let account = accounts.iter().find(|a| a.0 == want).or(accounts.first()).map(|a| a.0.clone()).ok_or(cf::NO_ACCOUNT)?;
            let (zones, why) = api.zones_or_why(&account);
            let tunnels = api.tunnels(&account)?;
            Ok((accounts, account, zones, tunnels, why))
        },
        |r| {
            st(|s| s.cf_busy = false);
            lively::busy_done("access.cf.refresh", r.is_ok());
            match r {
                Err(e) => {
                    ui::set_text(w("access.cf.status"), &format!("Cloudflare: {e}"));
                    render_cf();
                }
                Ok((accounts, account, zones, tunnels, why)) => {
                    set_setting(CF_ACCOUNT, &account);
                    if setting(CF_ZONE).is_empty() {
                        if let Some(z) = zones.first() {
                            set_setting(CF_ZONE, &z.0);
                        }
                    }
                    st(|s| {
                        s.accounts = accounts;
                        s.zones = zones;
                        s.tunnels = tunnels;
                    });
                    // (no domain: the token cannot list them, say why instead of an empty list)
                    ui::set_text(w("access.cf.status"), &why.unwrap_or_default());
                    render_cf();
                    render_summary();
                }
            }
        },
    );
}

fn rule_lines(rec: &Value) -> Vec<String> {
    rec["rules"].as_array().cloned().unwrap_or_default().iter().map(|x| format!("{} → {}", s(x, "hostname"), s(x, "service"))).collect()
}

fn render_cf() {
    let list = w("access.cf.list");
    if list == R_INVALID_ID {
        return;
    }
    let has = !setting(CF_TOKEN).is_empty();
    ui::set_text(w("access.cf.tokenstate"), if has { "saved ✓ (encrypted)" } else { "not set" });
    ui::visible(w("access.cf.tokenremove"), has);
    let (accounts, zones, tunnels) = st(|s| (s.accounts.clone(), s.zones.clone(), s.tunnels.clone()));
    let acc = setting(CF_ACCOUNT);
    combo_fill(w("access.cf.account"), &accounts.iter().map(|a| a.1.clone()).collect::<Vec<_>>(), accounts.iter().position(|a| a.0 == acc).unwrap_or(0) as i32);
    let zone = setting(CF_ZONE);
    combo_fill(w("access.cf.zone"), &zones.iter().map(|z| z.1.clone()).collect::<Vec<_>>(), zones.iter().position(|z| z.0 == zone).unwrap_or(0) as i32);
    ui::clear(list);
    let saved = items(TUNNELS);
    let mut shown = 0;
    // the tunnels of the account and the saved ones Cloudflare does not list, in one sorted list
    enum Row<'a> {
        Api(&'a cf::TunnelInfo),
        Saved(&'a Value),
    }
    let mut rows: Vec<Row> = tunnels.iter().map(Row::Api).collect();
    for r in &saved {
        let manual = s(r, "mode") == "manual";
        if tunnels.iter().any(|t| t.id == s(r, "id")) || (!manual && !has) {
            continue;
        }
        rows.push(Row::Saved(r));
    }
    let rec_of = |id: &str| saved.iter().find(|r| s(r, "id") == id);
    let keys = sort::Keys::new(|r: &Row| match r {
        Row::Api(t) => t.name.clone(),
        Row::Saved(v) => s_owned(v, "name"),
    })
    .created(|r: &Row| match r {
        Row::Api(t) => sort::time_of(&json!(t.created)).or_else(|| rec_of(&t.id).and_then(|v| sort::time_field(v, sort::CREATED_FIELDS))),
        Row::Saved(v) => sort::time_field(v, sort::CREATED_FIELDS),
    })
    .status(|r: &Row| match r {
        Row::Api(t) => match t.status.as_str() {
            "healthy" => "0",
            "degraded" => "1",
            _ => "2",
        }
        .to_string(),
        Row::Saved(_) => "3".to_string(),
    });
    sort::apply(&mut rows, sort::mode(SORT_TUNNELS, &TUNNEL_MODES), &keys);
    // the bulk bar: every tunnel listed (this list has no search, so all are shown)
    let rows_ids: Vec<(String, String)> = rows
        .iter()
        .map(|r| match r {
            Row::Api(t) => (t.id.clone(), t.name.clone()),
            Row::Saved(v) => (s_owned(v, "id"), s_owned(v, "name")),
        })
        .collect();
    let mode_of: std::collections::HashMap<String, &'static str> = rows
        .iter()
        .map(|r| match r {
            Row::Api(t) => (t.id.clone(), if rec_of(&t.id).is_some() { "api" } else { "foreign" }),
            Row::Saved(v) => (s_owned(v, "id"), if s(v, "mode") == "manual" { "manual" } else { "missing" }),
        })
        .collect();
    CF_ROWS.with(|c| *c.borrow_mut() = mode_of);
    bulk::update(TUNNEL_BULK, rows_ids.clone(), rows_ids.into_iter().map(|r| r.0).collect());
    bulk::draw_bar(TUNNEL_BULK, w("access.cf.bulk"));
    for row in &rows {
        let t = match row {
            Row::Api(t) => *t,
            Row::Saved(r) => {
                let manual = s(r, "mode") == "manual";
                let (status, line) = if manual { ("made by hand", "config.yml + cloudflare-tunnel.sh: see its status on the PC with cloudflared tunnel info") } else { ("not found at Cloudflare", "deleted outside Neximus, or in another account?") };
                let card = ui::add_xml(list, &tunnel_card(s(r, "name"), status, "muted", line, &rule_lines(r), s(r, "id"), false, true));
                hook_tunnel(card, s(r, "id"), false);
                shown += 1;
                continue;
            }
        };
        let rec = saved.iter().find(|r| s(r, "id") == t.id);
        let class = match t.status.as_str() {
            "healthy" => "good",
            "degraded" => "dim",
            _ => "bad",
        };
        let line = format!(
            "{} connection(s){}{} · created {}",
            t.connections,
            if t.colos.is_empty() { String::new() } else { format!(" · {}", t.colos.join(", ")) },
            if t.versions.is_empty() { String::new() } else { format!(" · cloudflared {}", t.versions.join(", ")) },
            t.created.split('T').next().unwrap_or("")
        );
        let status = if t.status.is_empty() { "inactive".to_string() } else { t.status.clone() };
        let card = ui::add_xml(list, &tunnel_card(&t.name, &status, class, &line, &rec.map(rule_lines).unwrap_or_default(), &t.id, true, rec.is_some()));
        hook_tunnel(card, &t.id, true);
        shown += 1;
    }
    if shown == 0 && has && st(|s| s.cf_busy) {
        ui::add_xml(list, &crate::views::motion::skeleton_xml(2));
        return;
    }
    if shown == 0 {
        let t = if has { "No tunnel in this account yet: New tunnel, or New PC in the PCs tab." } else { "Set an API token to list and manage tunnels, or use Manual config." };
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(t)));
    }
}

/// The menu of a tunnel card: the same actions as its buttons.
fn hook_tunnel(card: Rid, id: &str, api: bool) {
    let id = id.to_string();
    lively::card(
        card,
        CardHooks::new().click(bulk::card_click(TUNNEL_BULK, &id)).menu(move |x, y| {
            let e = esc(&id);
            let on = |a: &str| if api { format!("{a}:{e}") } else { String::new() };
            let items: Vec<(&str, String)> = vec![
                ("Edit ingress…", on("access.cf.edit")),
                ("Rotate token…", on("access.cf.rotate")),
                ("Copy install command", on("access.cf.install")),
                ("Copy tunnel id", format!("access.copy:{e}")),
                ("-", String::new()),
                ("Delete…", format!("access.cf.delete:{e}")),
            ];
            ui::context_menu(app::window(), x, y, &items);
        }),
    );
}

#[allow(clippy::too_many_arguments)]
fn tunnel_card(name: &str, status: &str, class: &str, line: &str, rules: &[String], id: &str, api: bool, saved: bool) -> String {
    let rules_xml: String = rules.iter().map(|r| format!(r#"<Label Class="mono" Wrap="true" Text="{}"/>"#, esc(r))).collect();
    let raw_id = id.to_string();
    let id = esc(id);
    let api_buttons = if api {
        format!(r#"<Button Text="&#xf040; Edit ingress" OnClicked="access.cf.edit:{id}"/><Button Text="&#xf021; Rotate token" OnClicked="access.cf.rotate:{id}"/><Button Text="&#xf0c5; Copy install command" OnClicked="access.cf.install:{id}"/>"#)
    } else {
        String::new()
    };
    format!(
        r#"<Border Class="{cls}" Padding="12"><VBox Spacing="5">
  <WrapBox Spacing="8">{check}<Label Text="{}" TextSize="15" Slot.VAlign="Center"/><Label Class="{class}" Text="{}" Slot.VAlign="Center"/>{}</WrapBox>
  <Label Class="dim" Wrap="true" Text="{}"/>
  {rules_xml}
  <WrapBox Spacing="6">{api_buttons}<Button Text="&#xf1f8; Delete" Style="Flat" Class="danger" OnClicked="access.cf.delete:{id}"/></WrapBox>
</VBox></Border>"#,
        esc(name),
        esc(&format!("● {status}")),
        if saved { "" } else { r#"<Label Class="muted" Text="(not made by Neximus)" Slot.VAlign="Center"/>"# },
        esc(line),
        cls = bulk::card_class(TUNNEL_BULK, &raw_id),
        check = bulk::check_xml(TUNNEL_BULK, &raw_id),
    )
}

// ---------- bulk: Delete the selected tunnels ----------

const TUNNEL_BULK: &str = "access.tunnels";

thread_local! {
    /// what each tunnel row is: "api" (Neximus made it at Cloudflare), "foreign" (in the account, not made by
    /// Neximus), "manual" (made by hand: only forgotten), "missing" (saved, Cloudflare does not list it)
    static CF_ROWS: RefCell<std::collections::HashMap<String, &'static str>> = RefCell::new(std::collections::HashMap::new());
}

fn row_mode(id: &str) -> Option<&'static str> {
    CF_ROWS.with(|c| c.borrow().get(id).copied())
}

fn register_tunnel_bulk() {
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Tunnels made with the API are deleted at Cloudflare with the DNS records, Access apps and WARP routes Neximus made for them; hand-made ones are only forgotten here.")
        .applies(|id, _| match row_mode(id) {
            None => Err("gone".into()),
            Some("api" | "foreign") if live().is_none() => Err("no API token: set it first".into()),
            Some(_) => Ok(()),
        })
        .detail(|id, _| row_mode(id).map(|m| match m {
            "manual" => "forgotten here (made by hand)".to_string(),
            "missing" => "forgotten here (Cloudflare does not list it)".to_string(),
            "foreign" => "deleted at Cloudflare (not made by Neximus)".to_string(),
            _ => "deleted at Cloudflare".to_string(),
        }))
        .warn(|id, _| {
            let pcs: Vec<String> = items(PCS).into_iter().filter(|p| s(p, "tunnelId") == id).map(|p| s_owned(&p, "name")).collect();
            (!pcs.is_empty()).then(|| format!("PCs using it lose their access: {}", pcs.join(", ")))
        })
        .run(|_| {
            let t = live();
            Ok(Box::new(move |id: &str, _: &bulk::Opts| {
                let id = id.to_string();
                let i2 = id.clone();
                // the record and the mode are read on the UI thread (the store lives there)
                let (rec, mode, account) = bulk::on_ui(move || {
                    let rec = tunnel_rec(&i2);
                    let account = rec_account(&rec);
                    (rec, row_mode(&i2).unwrap_or("missing"), account)
                })?;
                if mode == "api" || mode == "foreign" {
                    let t = t.as_ref().ok_or("no API token")?;
                    let made = cf::Made::from_json(&rec["made"]);
                    let warnings = cf::Api { t }.remove(&account, &s_owned(&rec, "zoneId"), &made)?;
                    let i3 = id.clone();
                    bulk::on_ui(move || del(TUNNELS, &i3))?;
                    return Ok(warnings.join("; "));
                }
                bulk::on_ui(move || del(TUNNELS, &id))?;
                Ok("forgotten".into())
            }) as bulk::Worker)
        });
    bulk::register(TUNNEL_BULK, List::new("tunnel", "tunnels").action(delete).redraw(render_cf).done(|_| load_cf()));
}

fn set_token() {
    let Some(t) = crate::views::prompt_password("Cloudflare API token", "Paste the token. It is checked, then saved encrypted. The permissions it needs are listed in the Cloudflare Tunnel tab.") else { return };
    let t = t.trim().to_string();
    if t.is_empty() {
        return;
    }
    ui::set_text(w("access.cf.status"), "Checking the token…");
    let tok = t.clone();
    bg(
        move || cf::Api { t: &cf::Live { token: tok } }.verify(),
        move |r| match r {
            Ok(status) if status == "active" => {
                set_setting(CF_TOKEN, &protect(&t));
                st(|s| s.accounts.clear());
                toast("✓ Token saved");
                load_cf();
            }
            Ok(status) => ui::set_text(w("access.cf.status"), &format!("The token is {status}.")),
            Err(e) => ui::set_text(w("access.cf.status"), &format!("The token was refused: {e}")),
        },
    );
}

fn remove_token() {
    if !headless() && !ui::confirm(app::window(), "Remove the token", "Forget the Cloudflare API token? The tunnels keep running.") {
        return;
    }
    set_setting(CF_TOKEN, "");
    st(|s| {
        s.accounts.clear();
        s.zones.clear();
        s.tunnels.clear();
    });
    render_cf();
}

fn rules_text(rules: &[cf::Rule]) -> String {
    rules.iter().map(|r| format!("{} {}", r.hostname, r.service)).collect::<Vec<_>>().join("\n")
}

/// "hostname service" lines.
fn parse_rules(t: &str) -> Result<Vec<cf::Rule>, String> {
    let mut out = Vec::new();
    for line in t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut parts = line.split_whitespace();
        let host = parts.next().unwrap_or("").to_lowercase();
        let service = parts.next().ok_or_else(|| format!("\"{line}\": write a hostname, a space, then the service (ssh://localhost:22)."))?.to_string();
        let kind = cf::rules_of_config(&json!({ "config": { "ingress": [{ "hostname": host, "service": service }] } })).first().map(|r| r.kind).unwrap_or(cf::Kind::Http);
        let r = cf::Rule { kind, hostname: host, service };
        r.check()?;
        out.push(r);
    }
    if out.is_empty() {
        return Err("Write at least one hostname and its service.".into());
    }
    Ok(out)
}

fn emails_of(t: &str) -> Vec<String> {
    t.split(|x: char| x == ',' || x.is_whitespace()).filter(|e| e.contains('@')).map(String::from).collect()
}

fn tunnel_dialog_xml(name: &str, rules: &str, routes: &str, with_access: bool) -> String {
    let zone = st(|s| s.zones.iter().find(|z| z.0 == setting(CF_ZONE)).map(|z| z.1.clone())).unwrap_or_else(|| "example.com".into());
    let access = if with_access { format!(r#"<WrapBox Spacing="10">{}{}{}</WrapBox>"#, field("Access login: allowed e-mails (optional)", "cfd.emails", "", ""), field("or an e-mail domain", "cfd.domain", "", ""), check_field("One-time PIN by e-mail", "cfd.otp", false)) } else { String::new() };
    let z = esc(&zone);
    dialog_xml(
        "Tunnel",
        &format!(
            r#"{}
    <Label Class="dim" Wrap="true" Text="Hostnames: one per line, the hostname then the service on the target"/>
    <TextEditor Name="cfd.rules" Height="150" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}" Placeholder="ssh.office.{z} ssh://localhost:22&#10;rdp.office.{z} rdp://localhost:3389&#10;vnc.office.{z} tcp://localhost:5900&#10;app.office.{z} http://localhost:3000"/>
    <Label Class="muted" Wrap="true" Text="The hostnames are in the zone picked in this tab ({z}). A catch-all 404 is added last."/>
    {}
    {access}"#,
            field("Name", "cfd.name", name, ""),
            esc(rules),
            field("WARP routes: whole LANs (optional)", "cfd.routes", routes, r#"Placeholder="192.168.1.0/24""#),
        ),
        "Save",
    )
}

fn new_tunnel() {
    let Some(t) = live() else {
        return toast_error("Set the API token first (Cloudflare Tunnel tab), or use Manual config.");
    };
    let zone = setting(CF_ZONE);
    if zone.is_empty() {
        return toast_error("Pick a zone in the Cloudflare Tunnel tab first.");
    }
    let (r, c) = crate::views::run_dialog(&tunnel_dialog_xml("", "", "", true));
    if r != 1 {
        return;
    }
    let name = input(c, "cfd.name");
    if name.is_empty() {
        return toast_error("Give the tunnel a name.");
    }
    let rules = match parse_rules(&ui::editor_text(find(c, "cfd.rules"))) {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    let networks = match core::cidr_list(&input(c, "cfd.routes")) {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    let allow = cf::Allow { emails: emails_of(&input(c, "cfd.emails")), email_domain: input(c, "cfd.domain"), one_time_pin: checked_in(c, "cfd.otp") };
    let account = setting(CF_ACCOUNT);
    ui::set_text(w("access.cf.status"), "Creating the tunnel…");
    bg(
        move || {
            let plan = cf::Plan { account: account.clone(), zone: zone.clone(), name: name.clone(), rules: rules.clone(), networks: networks.clone(), access: (!allow.is_empty()).then_some(allow) };
            cf::Api { t: &t }.provision(&plan, &|_| {}).map(|m| (m, account, zone, name, rules, networks))
        },
        |r| match r {
            Err(e) => ui::set_text(w("access.cf.status"), &format!("Cloudflare: {e}")),
            Ok((made, account, zone, name, rules, networks)) => {
                let rec = json!({ "id": made.tunnel_id, "name": name, "mode": "api", "accountId": account, "zoneId": zone, "rules": rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>(), "networks": networks, "made": made.to_json(), "tokenEnc": protect(&made.token), "createdAt": core::iso_now() });
                put(TUNNELS, &rec);
                ui::set_text(w("access.cf.status"), "");
                if !made.warnings.is_empty() {
                    toast_error(&made.warnings.join("; "));
                }
                show_install(&name, &made.token);
                load_cf();
            }
        },
    );
}

fn install_lines(token: &str) -> String {
    format!(
        "Linux:    sudo cloudflared service install {token}\nWindows:  cloudflared.exe service install {token}   (PowerShell as Administrator)\nmacOS:    sudo cloudflared service install {token}\nDocker:   docker run -d --restart unless-stopped --network host cloudflare/cloudflared:latest tunnel --no-autoupdate run --token {token}\n"
    )
}

fn show_install(name: &str, token: &str) {
    if headless() {
        return;
    }
    let xml = dialog_xml(
        &format!("Run {name} on the target"),
        &format!(
            r#"<Label Class="bad" Wrap="true" Text="The token lets anyone run this tunnel: send it privately."/>
    <TextEditor ReadOnly="true" Height="140" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}"/>
    <Button Text="&#xf0c5; Copy the Linux command" OnClicked="copy:{}"/>"#,
            esc(&install_lines(token)),
            esc(&format!("sudo cloudflared service install {token}"))
        ),
        "Close",
    );
    crate::views::run_dialog(&xml);
}

fn tunnel_rec(id: &str) -> Value {
    item(TUNNELS, id).unwrap_or_else(|| json!({ "id": id, "accountId": setting(CF_ACCOUNT), "zoneId": setting(CF_ZONE), "made": { "tunnelId": id } }))
}

fn rec_account(rec: &Value) -> String {
    if s(rec, "accountId").is_empty() { setting(CF_ACCOUNT) } else { s_owned(rec, "accountId") }
}

fn edit_ingress(id: &str) {
    let Some(t) = live() else { return };
    let mut rec = tunnel_rec(id);
    let account = rec_account(&rec);
    ui::set_text(w("access.cf.status"), "Reading the ingress rules…");
    let acc = account.clone();
    let tid = id.to_string();
    bg(
        move || cf::Api { t: &t }.config(&acc, &tid),
        move |r| {
            ui::set_text(w("access.cf.status"), "");
            let current = match r {
                Ok(x) => x,
                Err(e) => return toast_error(&e),
            };
            let routes = rec["networks"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let (res, c) = crate::views::run_dialog(&tunnel_dialog_xml(s(&rec, "name"), &rules_text(&current), &routes, false));
            if res != 1 {
                return;
            }
            let rules = match parse_rules(&ui::editor_text(find(c, "cfd.rules"))) {
                Ok(x) => x,
                Err(e) => return toast_error(&e),
            };
            let Some(t) = live() else { return };
            let zone = if s(&rec, "zoneId").is_empty() { setting(CF_ZONE) } else { s_owned(&rec, "zoneId") };
            let made = cf::Made::from_json(&rec["made"]);
            let warp = rec["networks"].as_array().is_some_and(|a| !a.is_empty());
            let r2 = rules.clone();
            bg(
                move || cf::Api { t: &t }.edit_ingress(&account, &zone, made, &r2, warp),
                move |r| match r {
                    Err(e) => toast_error(&e),
                    Ok(made) => {
                        rec["made"] = made.to_json();
                        rec["rules"] = json!(rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>());
                        if !s(&rec, "name").is_empty() {
                            put(TUNNELS, &rec);
                        }
                        if made.warnings.is_empty() {
                            toast("✓ Ingress saved: cloudflared picks it up by itself");
                        } else {
                            toast_error(&made.warnings.join("; "));
                        }
                        load_cf();
                    }
                },
            );
        },
    );
}

fn rotate(id: &str) {
    let Some(t) = live() else { return };
    if !headless() && !ui::confirm(app::window(), "Rotate the token", "Give the tunnel a new secret? The old token stops working: every PC running this tunnel needs the new install command (or a new package).") {
        return;
    }
    let mut rec = tunnel_rec(id);
    let account = rec_account(&rec);
    let tid = id.to_string();
    bg(
        move || cf::Api { t: &t }.rotate(&account, &tid),
        move |r| match r {
            Err(e) => toast_error(&e),
            Ok(token) => {
                if !s(&rec, "name").is_empty() {
                    rec["tokenEnc"] = json!(protect(&token));
                    put(TUNNELS, &rec);
                }
                show_install(s(&rec, "name"), &token);
            }
        },
    );
}

fn copy_install(id: &str) {
    let Some(t) = live() else { return };
    let account = rec_account(&tunnel_rec(id));
    let tid = id.to_string();
    bg(
        move || cf::Api { t: &t }.token(&account, &tid),
        |r| match r {
            Ok(token) => {
                ui::clipboard_set(&format!("sudo cloudflared service install {token}"));
                toast("Copied: sudo cloudflared service install <token>");
            }
            Err(e) => toast_error(&e),
        },
    );
}

fn delete_tunnel(id: &str) {
    let rec = tunnel_rec(id);
    let manual = s(&rec, "mode") == "manual";
    let what = if manual { "Forget this hand-made tunnel in Neximus? (Delete it on the PC with: cloudflared tunnel delete <name>.)" } else { "Delete the tunnel at Cloudflare, with the DNS records, Access apps and WARP routes Neximus made for it? PCs using it lose their access." };
    if !headless() && !ui::confirm(app::window(), "Delete the tunnel", what) {
        return;
    }
    if manual {
        del(TUNNELS, id);
        return render_cf();
    }
    let Some(t) = live() else { return };
    let account = rec_account(&rec);
    let zone = s_owned(&rec, "zoneId");
    let made = cf::Made::from_json(&rec["made"]);
    let tid = id.to_string();
    bg(
        move || cf::Api { t: &t }.remove(&account, &zone, &made),
        move |r| match r {
            Err(e) => toast_error(&e),
            Ok(warnings) => {
                del(TUNNELS, &tid);
                if warnings.is_empty() {
                    toast("Tunnel deleted");
                } else {
                    toast_error(&warnings.join("; "));
                }
                load_cf();
            }
        },
    );
}

fn manual_config() {
    let (r, c) = crate::views::run_dialog(&tunnel_dialog_xml("office", "", "", false));
    if r != 1 {
        return;
    }
    let name = input(c, "cfd.name");
    let rules = match parse_rules(&ui::editor_text(find(c, "cfd.rules"))) {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    let networks = match core::cidr_list(&input(c, "cfd.routes")) {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    let name = if name.is_empty() { "neximus".to_string() } else { core::slug(&name) };
    let script = cf::manual_script(&name, &rules, &networks);
    let yml = cf::config_yml("<TUNNEL-ID>", "/home/<you>/.cloudflared/<TUNNEL-ID>.json", &rules, !networks.is_empty());
    put(TUNNELS, &json!({ "id": format!("manual-{name}"), "name": name, "mode": "manual", "rules": rules.iter().map(cf::Rule::to_json).collect::<Vec<_>>(), "networks": networks, "createdAt": core::iso_now() }));
    render_cf();
    let xml = manual_dialog_xml(&yml, &script);
    MANUAL_SCRIPT.with(|m| *m.borrow_mut() = script);
    crate::views::run_dialog(&xml);
}

fn manual_dialog_xml(yml: &str, script: &str) -> String {
    dialog_xml(
        "Manual tunnel",
        &format!(
            r#"<Label Class="dim" Wrap="true" Text="Run cloudflare-tunnel.sh on the target PC (Linux or macOS). It logs in, creates the tunnel, routes the hostnames, writes this config and installs the service."/>
    <Label Text="config.yml"/>
    <TextEditor ReadOnly="true" Height="150" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}"/>
    <Label Text="cloudflare-tunnel.sh"/>
    <TextEditor ReadOnly="true" Height="220" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}"/>
    <Label Class="muted" Wrap="true" Text="{}"/>
    <WrapBox Spacing="8"><Button Text="&#xf0c7; Save the script…" OnClicked="access.cf.savemanual"/></WrapBox>"#,
            esc(yml),
            esc(script),
            esc(cf::CREDENTIALS_NOTE)
        ),
        "Close",
    )
}

// ---------- 3. OpenVPN ----------

fn ssh_servers() -> Vec<Value> {
    crate::remote::servers().into_iter().filter(server::is_ssh).collect()
}

fn render_vpns() {
    let list = w("access.vpn.list");
    if list == R_INVALID_ID {
        return;
    }
    let tools = st(|s| s.tools.clone()).unwrap_or_default();
    ui::set_text(
        w("access.vpn.local"),
        &format!(
            "This machine: {} · NetworkManager {}",
            tools.openvpn.as_deref().map(|v| v.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).unwrap_or_else(|| "openvpn missing".into()),
            if tools.nm_openvpn { "with the OpenVPN plugin ✓" } else if tools.nmcli { "without the OpenVPN plugin (Connect VPN uses a terminal)" } else { "missing (Connect VPN uses a terminal)" }
        ),
    );
    ui::clear(list);
    let mut profiles = vpn_profiles();
    let status = st(|s| s.vpn_status.clone());
    {
        let keys = sort::Keys::new(|p: &ovpn::Profile| p.name.clone())
            .created(|p: &ovpn::Profile| sort::time_of(&json!(p.created_at)))
            .status(|p: &ovpn::Profile| match status.get(&p.id) {
                Some(Ok(online)) if !online.is_empty() => "0".to_string(),
                Some(Err(_)) => "2".to_string(),
                _ => "1".to_string(),
            });
        sort::apply(&mut profiles, sort::mode(SORT_VPNS, &VPN_MODES), &keys);
    }
    if profiles.is_empty() {
        ui::add_xml(list, r#"<Border Class="card" Padding="16"><VBox Spacing="6"><Label Text="No VPN server yet" TextSize="15"/><Label Class="muted" Wrap="true" Text="A VPS with a public IP (saved in the SSH menu) becomes the meeting point: Neximus makes the certificates here, deploys OpenVPN over SSH, and gives each PC and each of your devices a .ovpn file."/></VBox></Border>"#);
    }
    for p in &profiles {
        let srv = crate::remote::find_server(&p.server_id).map(|v| server::name(&v)).unwrap_or_else(|| "(server deleted)".into());
        let online: Vec<ovpn::Connected> = status.get(&p.id).and_then(|r| r.as_ref().ok()).cloned().unwrap_or_default();
        let mut rows = String::new();
        for c in &p.clients {
            let (state, class) = if c.revoked {
                ("revoked".to_string(), "muted")
            } else if let Some(o) = online.iter().find(|o| o.cn == c.cn) {
                (format!("● online {} · from {} · ↓{} ↑{} · since {}", o.virt, o.real, ovpn::bytes(o.tx), ovpn::bytes(o.rx), o.since), "good")
            } else {
                (format!("{} · {}", if c.fixed_ip.is_empty() { "pool address".to_string() } else { c.fixed_ip.clone() }, pki::days_left(&c.cert).map(|d| format!("{d} days left")).unwrap_or_default()), "dim")
            };
            let k = esc(&format!("{}|{}", p.id, c.cn));
            let buttons = if c.revoked {
                String::new()
            } else {
                let mut b = format!(r#"<Button Text="&#xf019; Save .ovpn…" Style="Flat" OnClicked="access.vpn.ovpn:{k}"/><Button Text="Re-issue" Style="Flat" OnClicked="access.vpn.reissue:{k}"/><Button Text="Revoke" Style="Flat" Class="danger" OnClicked="access.vpn.revoke:{k}"/>"#);
                if c.kind == "device" {
                    b.push_str(&format!(r#"<Button Text="&#xf0c1; Connect VPN" OnClicked="access.vpn.up:{k}"/><Button Text="Disconnect" Style="Flat" OnClicked="access.vpn.down:{k}"/>"#));
                }
                b
            };
            rows.push_str(&format!(
                r#"<WrapBox Spacing="6"><Label Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/><Label Class="{class}" Wrap="true" Text="{}" Slot.VAlign="Center"/>{buttons}</WrapBox>"#,
                esc(&c.cn),
                if c.kind == "pc" { "PC" } else { "my device" },
                esc(&state)
            ));
        }
        let err = status.get(&p.id).and_then(|r| r.as_ref().err()).map(|e| format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&format!("Status: {e}")))).unwrap_or_default();
        let line = format!(
            "on {srv} · {}:{} {} · {} {} · {}{}{} · CA valid {} days",
            p.host,
            p.port,
            p.proto.to_uppercase(),
            p.subnet,
            if p.full() { "full tunnel" } else { "split tunnel" },
            if p.key_kind == "rsa" { "RSA-3072" } else { "EC P-256" },
            if p.client_to_client { " · client-to-client" } else { "" },
            if p.userpass { " · username/password" } else { "" },
            pki::days_left(&p.ca_cert).unwrap_or(0)
        );
        let deployed = if p.deployed_at.is_empty() { "not deployed".to_string() } else { format!("deployed {}", p.deployed_at.split('T').next().unwrap_or("")) };
        let xml = format!(
            r#"<Border Class="card" Padding="12" Tooltip="Double-click the name to rename · right-click for more"><VBox Spacing="6">
  <WrapBox Spacing="8"><HBox><Label Name="access.vpnname:{id}" Text="{name}" TextSize="15" Slot.VAlign="Center"/></HBox><Label Class="{dc}" Text="{deployed}" Slot.VAlign="Center"/></WrapBox>
  <Label Class="dim" Wrap="true" Text="{line}"/>
  <WrapBox Spacing="6">
    <Button Text="&#xf04b; Deploy…" Style="Primary" OnClicked="access.vpn.deploy:{id}"/>
    <Button Name="access.vpn.push-btn:{id}" Text="&#xf093; Push clients" Tooltip="Writes the CRL, the fixed addresses and the users on the server (no restart)" OnClicked="access.vpn.push:{id}"/>
    <Button Text="&#xf0c7; Export install script" Style="Flat" OnClicked="access.vpn.export:{id}"/>
    <Button Name="access.vpn.status-btn:{id}" Text="&#xf080; Status" Style="Flat" OnClicked="access.vpn.status:{id}"/>
    <Button Text="&#xf067; Client" OnClicked="access.vpn.client:{id}"/>
    <Button Text="&#xf007; Users" Style="Flat" Enabled="{userpass}" OnClicked="access.vpn.users:{id}"/>
    <Button Text="&#xf040;" Style="Flat" Tooltip="Edit" OnClicked="access.vpn.edit:{id}"/>
    <Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Forget this VPN server and its certificates (Undo puts them back). The server keeps running there." OnClicked="access.vpn.delete:{id}"/>
  </WrapBox>
  {err}
  <VBox Spacing="3">{rows}</VBox>
</VBox></Border>"#,
            name = esc(&p.name),
            dc = if p.deployed_at.is_empty() { "muted" } else { "good" },
            deployed = esc(&deployed),
            line = esc(&line),
            id = esc(&p.id),
            userpass = p.userpass,
        );
        let card = ui::add_xml(list, &xml);
        let (i1, i2, userpass) = (p.id.clone(), p.id.clone(), p.userpass);
        lively::card(
            card,
            CardHooks::new()
                .menu(move |x, y| {
                    let e = esc(&i1);
                    let items: Vec<(&str, String)> = vec![
                        ("Deploy…", format!("access.vpn.deploy:{e}")),
                        ("Push clients", format!("access.vpn.push:{e}")),
                        ("Status", format!("access.vpn.status:{e}")),
                        ("Export install script…", format!("access.vpn.export:{e}")),
                        ("-", String::new()),
                        ("New client…", format!("access.vpn.client:{e}")),
                        ("Users…", if userpass { format!("access.vpn.users:{e}") } else { String::new() }),
                        ("-", String::new()),
                        ("Rename", format!("access.vpn.rename:{e}")),
                        ("Edit…", format!("access.vpn.edit:{e}")),
                        ("Delete", format!("access.vpn.delete:{e}")),
                    ];
                    ui::context_menu(app::window(), x, y, &items);
                })
                .double(move |t| {
                    if lively::named_ancestor(t, "access.vpnname:", card).is_some() {
                        rename_inline(VPNS, &i2);
                    }
                }),
        );
    }
    lively::apply_busy();
}

fn vpn_dialog_xml(d: &ovpn::Profile, names: &[String], sel: usize, edit: bool) -> String {
    let body = format!(
        r#"<WrapBox Spacing="10">{}{}{}{}{}{}{}</WrapBox>
    <WrapBox Spacing="10">{}{}{}{}</WrapBox>
    <WrapBox Spacing="14">{}{}</WrapBox>
    <Label Class="muted" Wrap="true" Text="Neximus makes the CA, the server certificate and the tls-crypt key here. The CA key stays encrypted on this machine and never goes to the server. The key type and the validity apply to new certificates."/>"#,
        field("Name", "vd.name", &d.name, r#"Placeholder="Home VPN""#),
        combo_field("SSH server (from the SSH menu)", "vd.server", names, sel),
        field("Public address (empty: the server's host)", "vd.host", &d.host, ""),
        combo_field("Protocol", "vd.proto", &["UDP (1194)".into(), "TCP (443)".into()], if d.tcp() { 1 } else { 0 }),
        field("Port", "vd.port", &d.port.to_string(), ""),
        field("VPN network", "vd.subnet", &d.subnet, ""),
        combo_field("Traffic", "vd.mode", &["Split tunnel: only the VPN and the chosen LANs".into(), "Full tunnel: all traffic and DNS".into()], if d.full() { 1 } else { 0 }),
        field("Pushed LAN routes (split)", "vd.routes", &d.routes.join(", "), r#"Placeholder="192.168.50.0/24""#),
        field("DNS servers (full)", "vd.dns", &d.dns.join(", "), ""),
        combo_field("Key type", "vd.key", &["EC P-256".into(), "RSA-3072".into()], if d.key_kind == "rsa" { 1 } else { 0 }),
        field("Validity (days)", "vd.days", &d.days.to_string(), ""),
        check_field("Client-to-client", "vd.c2c", d.client_to_client),
        check_field("Username/password as a second factor", "vd.userpass", d.userpass),
    );
    dialog_xml(if edit { "Edit VPN server" } else { "New VPN server" }, &body, "Save")
}

fn vpn_dialog(existing: Option<&ovpn::Profile>) {
    let servers = ssh_servers();
    if servers.is_empty() {
        return toast_error("Save the VPS in the SSH menu first (a server with a public IP, and root or sudo).");
    }
    let d = existing.cloned().unwrap_or_default();
    let names: Vec<String> = servers.iter().map(|v| format!("{} ({})", server::name(v), server::target(v))).collect();
    let sel = servers.iter().position(|v| server::id(v) == d.server_id).unwrap_or(0);
    let (r, c) = crate::views::run_dialog(&vpn_dialog_xml(&d, &names, sel, existing.is_some()));
    if r != 1 {
        return;
    }
    let srv = &servers[(combo(find(c, "vd.server")).max(0) as usize).min(servers.len() - 1)];
    let mut p = d.clone();
    p.name = input(c, "vd.name");
    p.server_id = server::id(srv);
    p.host = {
        let h = input(c, "vd.host");
        if h.is_empty() { server::s(srv, "host").to_string() } else { h }
    };
    let tcp = combo(find(c, "vd.proto")) == 1;
    p.proto = if tcp { "tcp".into() } else { "udp".into() };
    let typed: u16 = input(c, "vd.port").parse().unwrap_or(0);
    // switching UDP 1194 ↔ TCP 443 takes the usual port of the other unless another one was typed
    p.port = if typed == 0 || (typed == d.port && d.tcp() != tcp && (typed == 1194 || typed == 443)) { if tcp { 443 } else { 1194 } } else { typed };
    p.subnet = core::norm_cidr(&input(c, "vd.subnet")).unwrap_or_default();
    p.mode = if combo(find(c, "vd.mode")) == 1 { "full".into() } else { "split".into() };
    p.routes = match core::cidr_list(&input(c, "vd.routes")) {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    p.dns = input(c, "vd.dns").split(|x: char| x == ',' || x.is_whitespace()).filter(|x| x.parse::<std::net::IpAddr>().is_ok()).map(String::from).collect();
    p.key_kind = if combo(find(c, "vd.key")) == 1 { "rsa".into() } else { "ec".into() };
    p.client_to_client = checked_in(c, "vd.c2c");
    p.userpass = checked_in(c, "vd.userpass");
    p.days = input(c, "vd.days").parse().unwrap_or(825).clamp(1, 7300);
    if let Err(e) = p.check() {
        return toast_error(&e);
    }
    if existing.is_some() {
        put(VPNS, &p.to_json());
        toast("Saved: deploy again to apply it on the server");
        return render_vpns();
    }
    p.id = core::uuid();
    p.created_at = core::iso_now();
    toast("Making the certificates…");
    bg(
        move || -> Result<ovpn::Profile, String> {
            let kind = pki::KeyKind::from_key(&p.key_kind);
            let ca = pki::new_ca(&format!("{} CA", p.name), kind, 3650)?;
            let srv = pki::issue(&ca.cert, &ca.key, &p.server_cn, pki::Role::Server, kind, p.days)?;
            p.ca_cert = ca.cert.clone();
            p.ca_key_enc = crate::secrets::protect(&ca.key)?;
            p.server_cert = srv.cert;
            p.server_key_enc = crate::secrets::protect(&srv.key)?;
            p.tls_crypt_enc = crate::secrets::protect(&pki::tls_crypt_key())?;
            p.crl_number = 0;
            ovpn::make_crl(&mut p, &ca.key)?;
            Ok(p)
        },
        |r| match r {
            Err(e) => toast_error(&e),
            Ok(p) => {
                put(VPNS, &p.to_json());
                toast(&format!("✓ {} is ready: Deploy it to the server", p.name));
                render();
            }
        },
    );
}

fn profile(id: &str) -> Option<ovpn::Profile> {
    vpn_profiles().into_iter().find(|p| p.id == id)
}

fn server_files_of(p: &ovpn::Profile) -> Result<Vec<ovpn::File>, String> {
    let sec = ovpn::ServerSecrets { server_key: unprotect(&p.server_key_enc), tls_crypt: unprotect(&p.tls_crypt_enc) };
    if sec.server_key.is_empty() || sec.tls_crypt.is_empty() {
        return Err("The keys of this VPN cannot be decrypted on this machine.".into());
    }
    Ok(ovpn::server_files(p, &sec))
}

fn elevate_of(srv: &Value) -> ovpn::Elevate {
    let user = server::target_of(srv).map(|t| t.username).unwrap_or_default();
    if user == "root" {
        ovpn::Elevate::Root
    } else if server::has_password(srv) {
        ovpn::Elevate::SudoPassword
    } else {
        ovpn::Elevate::SudoNoPassword
    }
}

/// The dry run: every step and every file, before anything runs.
fn deploy_preview(id: &str) {
    let Some(p) = profile(id) else { return };
    let files = match server_files_of(&p) {
        Ok(f) => f,
        Err(e) => return toast_error(&e),
    };
    let Some(srv) = crate::remote::find_server(&p.server_id) else { return toast_error("The SSH server of this VPN no longer exists.") };
    let steps = ovpn::steps(&p, &files);
    let how = elevate_of(&srv);
    ui::visible(w("access.vpn.logbox"), true);
    ui::set_text(w("access.vpn.logtitle"), &format!("Deploy {} to {} — dry run", p.name, server::name(&srv)));
    ui::set_attr(w("access.vpn.run"), "Enabled", "true");
    let list = w("access.vpn.steps");
    ui::clear(list);
    for (i, s) in steps.iter().enumerate() {
        ui::add_xml(list, &format!(r#"<Label Name="access.vpn.step{i}" Class="dim" Text="{}"/>"#, esc(&format!("○ {}. {}", i + 1, s.title))));
    }
    let mut preview = format!(
        "# Dry run: nothing has run yet. Each step runs as root on {} ({}).\n# Files written to {}: {}\n\n",
        server::target(&srv),
        match how {
            ovpn::Elevate::Root => "logged in as root",
            ovpn::Elevate::SudoPassword => "sudo with the saved password",
            ovpn::Elevate::SudoNoPassword => "sudo -n: the account needs passwordless sudo",
        },
        ovpn::CONF_DIR,
        files.iter().map(|f| f.0.trim_start_matches(ovpn::CONF_DIR).trim_start_matches('/').to_string()).collect::<Vec<_>>().join(", ")
    );
    for (i, s) in steps.iter().enumerate() {
        let shown = if s.title.starts_with("Write") {
            let mut t = String::new();
            for f in &files {
                if f.0.ends_with(".key") {
                    t.push_str(&format!("# {} ({:o}): a private key, not shown\n", f.0, f.2));
                } else {
                    t.push_str(&format!("# {} ({:o})\n{}\n", f.0, f.2, f.1.trim_end()));
                }
            }
            t
        } else {
            s.script.clone()
        };
        preview.push_str(&format!("## {}. {}\n{}\n\n", i + 1, s.title, shown));
    }
    set_editor(w("access.vpn.log"), &preview);
    st(|s| s.deploy = Some((id.to_string(), steps)));
}

/// Runs root scripts on a server, one by one (uploaded by SFTP to a private temp folder): `on` gets each result.
fn run_root_steps(srv: Value, steps: Vec<(String, String)>, on: impl Fn(usize, Result<String, String>) + Send + Sync + 'static) -> Result<(), String> {
    let password = if server::has_password(&srv) { server::reveal_password(&srv)? } else { String::new() };
    let login = crate::remote::ssh::Login { password: password.clone(), trust: None, key_only: None };
    let conn = crate::remote::ssh::connect(&srv, &login).map_err(|e| match e {
        crate::remote::ssh::ConnectError::HostKey(_) => format!("{}: confirm its host key once in the SSH menu (Test).", server::name(&srv)),
        e => e.to_string(),
    })?;
    let how = elevate_of(&srv);
    let dir = format!("/tmp/neximus-ovpn-{}", core::token(10));
    let out = conn.exec(&format!("mkdir -m 700 {dir}"), Duration::from_secs(20))?;
    if out.code != 0 {
        return Err(out.stderr);
    }
    let sftp = conn.sftp()?;
    let mut result = Ok(());
    for (i, (_, script)) in steps.iter().enumerate() {
        let path = format!("{dir}/step{i}.sh");
        let written = (|| -> Result<(), String> {
            use std::io::Write;
            let mut f = sftp.open_mode(std::path::Path::new(&path), ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::TRUNCATE, 0o600, ssh2::OpenType::File).map_err(|e| e.message().to_string())?;
            f.write_all(format!("set -e\n{script}\n").as_bytes()).map_err(|e| e.to_string())
        })();
        if let Err(e) = written {
            on(i, Err(e.clone()));
            result = Err(e);
            break;
        }
        let stdin = (how == ovpn::Elevate::SudoPassword).then(|| format!("{password}\n"));
        match conn.exec_input(&format!("{} 2>&1", ovpn::root_command(how, &path)), stdin.as_deref().map(str::as_bytes), Duration::from_secs(600)) {
            Ok(o) if o.code == 0 => on(i, Ok(o.stdout)),
            Ok(o) => {
                on(i, Err(format!("{}{}(exit {})", o.stdout, o.stderr, o.code)));
                result = Err(format!("Step {} failed.", i + 1));
                break;
            }
            Err(e) => {
                on(i, Err(e.clone()));
                result = Err(e);
                break;
            }
        }
    }
    let _ = conn.exec(&format!("rm -rf {dir}"), Duration::from_secs(20));
    result
}

fn deploy_run() {
    let Some((id, steps)) = st(|s| s.deploy.clone()) else { return };
    let Some(p) = profile(&id) else { return };
    let Some(srv) = crate::remote::find_server(&p.server_id) else { return };
    if st(|s| std::mem::replace(&mut s.deploying, true)) {
        return;
    }
    ui::set_attr(w("access.vpn.run"), "Enabled", "false");
    ui::set_text(w("access.vpn.logtitle"), &format!("Deploying {} to {}…", p.name, server::name(&srv)));
    set_editor(w("access.vpn.log"), "");
    let pairs: Vec<(String, String)> = steps.iter().map(|s| (s.title.clone(), s.script.clone())).collect();
    let titles: Vec<String> = pairs.iter().map(|p| p.0.clone()).collect();
    ui::set_text(w("access.vpn.step0"), &format!("◐ 1. {}", titles[0]));
    bg(
        move || {
            run_root_steps(srv, pairs, move |i, r| {
                let t = titles.clone();
                rt::post(move || {
                    if root() == R_INVALID_ID {
                        return;
                    }
                    let (mark, class, out) = match &r {
                        Ok(o) => ("✓", "good", o.clone()),
                        Err(o) => ("✗", "bad", o.clone()),
                    };
                    let lw = w(&format!("access.vpn.step{i}"));
                    ui::set_text(lw, &format!("{mark} {}. {}", i + 1, t[i]));
                    ui::set_attr(lw, "Class", class);
                    if r.is_ok() && i + 1 < t.len() {
                        ui::set_text(w(&format!("access.vpn.step{}", i + 1)), &format!("◐ {}. {}", i + 2, t[i + 1]));
                    }
                    let log = w("access.vpn.log");
                    let old = ui::editor_text(log);
                    set_editor(log, &format!("{old}## {}. {}\n{}\n\n", i + 1, t[i], out.trim_end()));
                });
            })
        },
        move |r| {
            st(|s| s.deploying = false);
            ui::set_attr(w("access.vpn.run"), "Enabled", "true");
            match r {
                Ok(()) => {
                    if let Some(mut p) = profile(&id) {
                        p.deployed_at = core::iso_now();
                        put(VPNS, &p.to_json());
                    }
                    ui::set_text(w("access.vpn.logtitle"), "✓ Deployed: the VPN server runs");
                    toast("✓ The VPN server runs");
                    render_vpns();
                }
                Err(e) => {
                    ui::set_text(w("access.vpn.logtitle"), &format!("✗ {e}"));
                    toast_error(&e);
                }
            }
        },
    );
}

fn push_clients(id: &str) {
    let Some(p) = profile(id) else { return };
    let Some(srv) = crate::remote::find_server(&p.server_id) else { return toast_error("The SSH server of this VPN no longer exists.") };
    let mut script = ovpn::push_crl_script(&p);
    if p.userpass {
        script.push_str(&ovpn::write_files_script(&[(format!("{}/users.txt", ovpn::CONF_DIR), ovpn::users_file(&p), 0o600)]));
    }
    let btn = format!("access.vpn.push-btn:{id}");
    if lively::is_busy(&btn) {
        return;
    }
    lively::busy_named(&btn, "Pushing…", render_vpns);
    bg(move || run_root_steps(srv, vec![("push".into(), script)], |_, _| {}), move |r| {
        lively::busy_done(&btn, r.is_ok());
        match r {
            Ok(()) => crate::views::motion::toast_ok("The CRL, the fixed addresses and the users are on the server"),
            Err(e) => toast_error(&e),
        }
    });
}

fn export_script(id: &str) {
    let Some(p) = profile(id) else { return };
    let files = match server_files_of(&p) {
        Ok(f) => f,
        Err(e) => return toast_error(&e),
    };
    let script = ovpn::install_script(&p, &files);
    if let Some(path) = save_dialog("Save the server install script (it holds the server key)", "openvpn-server-install.sh") {
        match write_private(&path, script.as_bytes(), 0o700) {
            Ok(()) => toast(&format!("Saved {path}: run it as root on the server, then delete it")),
            Err(e) => toast_error(&e),
        }
    }
}

fn vpn_status(id: &str) {
    let Some(p) = profile(id) else { return };
    let Some(srv) = crate::remote::find_server(&p.server_id) else { return };
    let pid = id.to_string();
    let btn = format!("access.vpn.status-btn:{id}");
    if lively::is_busy(&btn) {
        return;
    }
    lively::busy_named(&btn, "Reading…", render_vpns);
    bg(
        move || -> Result<Vec<ovpn::Connected>, String> {
            let password = if server::has_password(&srv) { server::reveal_password(&srv)? } else { String::new() };
            let conn = crate::remote::ssh::connect(&srv, &crate::remote::ssh::Login { password: password.clone(), trust: None, key_only: None }).map_err(|e| e.to_string())?;
            let file = ovpn::STATUS_FILE;
            let out = conn.exec(&format!("cat {file} 2>/dev/null"), Duration::from_secs(15))?;
            if out.code == 0 && !out.stdout.is_empty() {
                return Ok(ovpn::parse_status(&out.stdout));
            }
            let how = elevate_of(&srv);
            let cmd = if how == ovpn::Elevate::SudoPassword { format!("sudo -S -p '' cat {file}") } else { format!("sudo -n cat {file}") };
            let stdin = (how == ovpn::Elevate::SudoPassword).then(|| format!("{password}\n"));
            let o = conn.exec_input(&cmd, stdin.as_deref().map(str::as_bytes), Duration::from_secs(15))?;
            if o.code != 0 {
                return Err(format!("{file} cannot be read (is the server deployed and running?)"));
            }
            Ok(ovpn::parse_status(&o.stdout))
        },
        move |r| {
            lively::busy_done(&format!("access.vpn.status-btn:{pid}"), r.is_ok());
            if let Ok(l) = &r {
                crate::views::motion::toast_ok(&format!("{} client(s) connected", l.len()));
            }
            st(|s| s.vpn_status.insert(pid, r));
            render_vpns();
            render_summary();
        },
    );
}

fn client_dialog_xml(next_ip: &str) -> String {
    let body = format!(
        r#"<WrapBox Spacing="10">{}{}{}{}</WrapBox>
    <Label Class="muted" Wrap="true" Text="My device: a .ovpn for one of your own machines (Connect VPN works for it). For a target PC, use New PC in the PCs tab: it makes the PC's client by itself."/>"#,
        field("Name (certificate CN)", "vc.cn", "", r#"Placeholder="laptop""#),
        combo_field("For", "vc.kind", &["My device".into(), "This PC".into()], 0),
        field("Fixed IP", "vc.ip", next_ip, ""),
        field("LAN behind this client (iroute)", "vc.lan", "", r#"Placeholder="192.168.1.0/24""#)
    );
    dialog_xml("New VPN client", &body, "OK")
}

fn client_dialog(id: &str) {
    let Some(mut p) = profile(id) else { return };
    let (r, c) = crate::views::run_dialog(&client_dialog_xml(&p.next_ip().unwrap_or_default()));
    if r != 1 {
        return;
    }
    let cn = input(c, "vc.cn");
    if !ovpn::valid_cn(&cn) || p.clients.iter().any(|x| x.cn == cn && !x.revoked) {
        return toast_error("The name is letters, digits, . _ or -, not used yet by this VPN.");
    }
    let ip = input(c, "vc.ip");
    if !ip.is_empty() && p.clients.iter().any(|x| !x.revoked && x.fixed_ip == ip) {
        return toast_error("That address is used by another client.");
    }
    let lan = match core::cidr_list(&input(c, "vc.lan")) {
        Ok(x) => x,
        Err(e) => return toast_error(&e),
    };
    let kind = if combo(find(c, "vc.kind")) == 1 { "pc" } else { "device" };
    match issue_client(&p, &cn, kind, &ip, lan, "") {
        Ok(cl) => {
            let lan_change = !cl.lan.is_empty();
            p.clients.push(cl);
            put(VPNS, &p.to_json());
            toast(if lan_change { "Made: deploy the server again so it routes the LAN behind it" } else { "Made: Push clients so the server knows its fixed address" });
            render_vpns();
        }
        Err(e) => toast_error(&e),
    }
}

fn split_key(arg: &str) -> Option<(ovpn::Profile, usize)> {
    let (pid, cn) = arg.split_once('|')?;
    let p = profile(pid)?;
    let i = p.clients.iter().position(|c| c.cn == cn && !c.revoked)?;
    Some((p, i))
}

fn client_ovpn_text(p: &ovpn::Profile, i: usize) -> Result<String, String> {
    let c = &p.clients[i];
    let sec = ovpn::ClientSecrets { key: unprotect(&c.key_enc), tls_crypt: unprotect(&p.tls_crypt_enc) };
    if sec.key.is_empty() || sec.tls_crypt.is_empty() {
        return Err("The keys of this client cannot be decrypted on this machine.".into());
    }
    Ok(ovpn::client_ovpn(p, c, &sec))
}

fn save_ovpn(arg: &str) {
    let Some((p, i)) = split_key(arg) else { return };
    match client_ovpn_text(&p, i) {
        Err(e) => toast_error(&e),
        Ok(text) => {
            if let Some(path) = save_dialog("Save the .ovpn (it holds a private key)", &format!("{}.ovpn", p.clients[i].cn)) {
                match write_private(&path, text.as_bytes(), 0o600) {
                    Ok(()) => toast(&format!("Saved {path}")),
                    Err(e) => toast_error(&e),
                }
            }
        }
    }
}

/// Revokes a client: the CRL is made again and pushed to the server. `reissue`: a new certificate, same name.
fn revoke(arg: &str, reissue: bool) {
    let Some((mut p, i)) = split_key(arg) else { return };
    let cn = p.clients[i].cn.clone();
    let q = if reissue { format!("Give {cn} a new certificate? The old .ovpn stops working; send the new one (or generate the PC's package again).") } else { format!("Revoke {cn}? It cannot connect any more.") };
    if !headless() && !ui::confirm(app::window(), if reissue { "Re-issue" } else { "Revoke" }, &q) {
        return;
    }
    let ca_key = unprotect(&p.ca_key_enc);
    if ca_key.is_empty() {
        return toast_error("The CA key cannot be decrypted on this machine.");
    }
    p.clients[i].revoked = true;
    p.clients[i].revoked_at = core::now_ms() / 1000;
    if reissue {
        let old = p.clients[i].clone();
        match issue_client(&p, &old.cn, &old.kind, &old.fixed_ip, old.lan.clone(), &old.pc_id) {
            Ok(n) => p.clients.push(n),
            Err(e) => return toast_error(&e),
        }
    }
    if let Err(e) = ovpn::make_crl(&mut p, &ca_key) {
        return toast_error(&e);
    }
    put(VPNS, &p.to_json());
    render_vpns();
    if !p.deployed_at.is_empty() {
        push_clients(&p.id);
    }
}

fn users_dialog_xml(list: &str) -> String {
    let body = format!(
        r#"<Label Class="dim" Wrap="true" Text="{}"/>
    <WrapBox Spacing="10">{}{}</WrapBox>
    <Label Class="muted" Wrap="true" Text="The server keeps a salted SHA-256 of each password (users.txt, readable by root only). Type an existing name to change its password; an empty password removes the user."/>"#,
        esc(&format!("Users: {}", if list.is_empty() { "none yet" } else { list })),
        field("Username", "vu.name", "", ""),
        field("Password", "vu.pass", "", r#"Password="true""#)
    );
    dialog_xml("VPN users", &body, "Save")
}

fn users_dialog(id: &str) {
    let Some(mut p) = profile(id) else { return };
    let list = p.users.iter().map(|u| u.name.clone()).collect::<Vec<_>>().join(", ");
    let (r, c) = crate::views::run_dialog(&users_dialog_xml(&list));
    if r != 1 {
        return;
    }
    let name = input(c, "vu.name");
    let pass = ui::input_text(find(c, "vu.pass"));
    p.users.retain(|u| u.name != name);
    if !pass.is_empty() {
        match ovpn::user_entry(&name, &pass) {
            Ok(u) => p.users.push(u),
            Err(e) => return toast_error(&e),
        }
    }
    put(VPNS, &p.to_json());
    render_vpns();
    if !p.deployed_at.is_empty() {
        push_clients(&p.id);
    }
}

/// Forgets a VPN server and its certificates at once (Undo puts them back); the server itself keeps running until it
/// is stopped there.
fn delete_vpn(id: &str) {
    let Some(p) = profile(id) else { return };
    let Some(saved) = item(VPNS, id) else { return };
    del(VPNS, id);
    render();
    crate::views::motion::toast_undo(&format!("{} forgotten", p.name), move || {
        put(VPNS, &saved);
        render();
        crate::views::motion::toast_ok("VPN server restored");
    });
}

/// Connect VPN on this machine: NetworkManager with the OpenVPN plugin, else `sudo openvpn` in a terminal here.
fn vpn_up(arg: &str) {
    let Some((p, i)) = split_key(arg) else { return };
    let text = match client_ovpn_text(&p, i) {
        Ok(t) => t,
        Err(e) => return toast_error(&e),
    };
    let dir = crate::store::data_dir().join("access");
    let _ = crate::os::fs::create_dir_all(&dir);
    let path = dir.join(format!("{}.ovpn", core::file_name(&p.clients[i].cn))).to_string_lossy().into_owned();
    if let Err(e) = write_private(&path, text.as_bytes(), 0o600) {
        return toast_error(&e);
    }
    let tools = st(|s| s.tools.clone()).unwrap_or_default();
    if !(tools.nmcli && tools.nm_openvpn) {
        // the fallback: a terminal where the user types the sudo password (and the VPN one)
        let launch = Launch { program: "sudo".into(), args: nm::sudo_args(&path), cwd: dir.to_string_lossy().into_owned(), env: Vec::new(), banner: "sudo openvpn: type your password. Stop ends the VPN.\r\n".into() };
        match Session::spawn(launch, 120, 24) {
            Ok(sess) => {
                if let Some(v) = st(|s| s.term_view.clone()) {
                    v.attach(Some(sess.clone()));
                    v.focus();
                }
                st(|s| s.vpn_term = Some(sess));
                ui::visible(w("access.vpn.termbox"), true);
                ui::set_text(w("access.vpn.termtitle"), &format!("sudo openvpn {}", p.clients[i].cn));
            }
            Err(e) => toast_error(&e),
        }
        return;
    }
    let (user, pass) = if p.userpass {
        let Some(u) = crate::views::prompt("VPN username", "The username of the second factor", "") else { return };
        let Some(pw) = crate::views::prompt_password("VPN password", "It reaches NetworkManager through a temporary file only you can read, never a command line.") else { return };
        (u, pw)
    } else {
        (String::new(), String::new())
    };
    let name = nm::connection_name(&path);
    toast("Connecting through NetworkManager…");
    bg(
        move || -> Result<(), String> {
            let run = |args: Vec<String>| -> Result<String, String> {
                let o = crate::os::process::Command::new("nmcli").args(&args).output().map_err(|e| e.to_string())?;
                if o.status.success() {
                    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
                } else {
                    Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
                }
            };
            let list = run(vec!["-t".into(), "-f".into(), "NAME".into(), "connection".into(), "show".into()])?;
            if !list.lines().any(|l| l.trim() == name) {
                run(nm::import_args(&path))?;
            }
            if !user.is_empty() {
                run(nm::user_args(&name, &user))?;
            }
            let pwfile = if pass.is_empty() { None } else { Some(nm::write_passwd_file(&crate::store::data_dir().join("access"), &pass)?) };
            let r = run(nm::up_args(&name, pwfile.as_ref().and_then(|p| p.to_str())));
            if let Some(f) = pwfile {
                let _ = crate::os::fs::remove_file(f);
            }
            r.map(|_| ())
        },
        |r| match r {
            Ok(()) => toast("✓ VPN connected"),
            Err(e) => toast_error(&format!("nmcli: {e}")),
        },
    );
}

fn vpn_down(arg: &str) {
    let Some((p, i)) = split_key(arg) else { return };
    if let Some(s) = st(|s| s.vpn_term.take()) {
        s.stop();
        ui::visible(w("access.vpn.termbox"), false);
        return toast("VPN stopped");
    }
    let name = core::file_name(&p.clients[i].cn);
    bg(
        move || crate::os::process::Command::new("nmcli").args(nm::down_args(&name)).output().map_err(|e| e.to_string()).and_then(|o| if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }),
        |r| match r {
            Ok(()) => toast("VPN disconnected"),
            Err(e) => toast_error(&format!("nmcli: {e}")),
        },
    );
}

// ---------- 4. VNC / RDP ----------

fn render_conns() {
    let list = w("access.conn.list");
    if list == R_INVALID_ID {
        return;
    }
    ui::clear(list);
    let tools = st(|s| s.tools.clone());
    ui::set_text(
        w("access.rdp.state"),
        &match tools.as_ref().and_then(|t| t.freerdp.as_ref()) {
            Some(f) => format!("RDP: {} ({}.x)", f.program, f.major),
            None if tools.is_some() => "RDP needs FreeRDP (not installed)".into(),
            None => String::new(),
        },
    );
    if tools.as_ref().is_some_and(|t| t.freerdp.is_none()) {
        let cmds: String = rdp::INSTALL.iter().map(|(d, c)| format!(r#"<Label Class="mono" Wrap="true" Text="{}"/>"#, esc(&format!("{d}: {c}")))).collect();
        ui::add_xml(list, &format!(r#"<Border Class="card" Padding="10"><VBox Spacing="3"><Label Class="bad" Wrap="true" Text="FreeRDP is missing: install it to open RDP connections"/>{cmds}<Button Text="Help › Dependencies" Style="Flat" OnClicked="access.dep:freerdp"/></VBox></Border>"#));
    }
    let mut conns = items(CONNS);
    let open: Vec<String> = st(|s| s.vnc.iter().map(|t| t.id.clone()).chain(s.rdp.iter().map(|r| r.id.clone())).collect());
    {
        let keys = sort::Keys::json("name").status(|c: &Value| if open.iter().any(|o| o == s(c, "id")) { "0".to_string() } else { "1".to_string() }).kind(|c: &Value| s_owned(c, "kind"));
        sort::apply(&mut conns, sort::mode(SORT_CONNS, &CONN_MODES), &keys);
    }
    if conns.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Wrap="true" Text="No saved connection yet: New connection, or a PC of the PCs tab with a remote desktop."/>"#);
    }
    for c in &conns {
        let id = s(c, "id");
        let route = routes::Route::from_json(&c["route"]);
        let rdp = s(c, "kind") == "rdp";
        let target = match &route {
            routes::Route::Cloudflared { hostname } => hostname.clone(),
            _ => format!("{}:{}", s(c, "host"), core::n(c, "port")),
        };
        let is_open = open.iter().any(|o| o == id);
        let card = ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card{sel}" Padding="10" Tooltip="Double-click the name to rename · right-click for more"><VBox Spacing="4">
  <WrapBox Spacing="6"><Border Class="chip" Padding="6,1"><Label Text="{badge}" Class="{bc}"/></Border><HBox><Label Name="access.connname:{id}" Text="{name}" Slot.VAlign="Center"/></HBox>{state}</WrapBox>
  <Label Class="mono" Wrap="true" Text="{target}"/>
  <Label Class="muted" Wrap="true" Text="{route}"/>
  <WrapBox Spacing="6"><Button Text="&#xf04b; Open" Style="Primary" OnClicked="access.conn.open:{id}"/><Button Text="&#xf040;" Style="Flat" Tooltip="Edit" OnClicked="access.conn.edit:{id}"/><Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Delete (Undo puts it back)" OnClicked="access.conn.del:{id}"/></WrapBox>
</VBox></Border>"#,
                sel = if is_open { " selected" } else { "" },
                badge = if rdp { "RDP" } else { "VNC" },
                bc = if rdp { "dim" } else { "good" },
                name = esc(s(c, "name")),
                state = if is_open { r#"<Label Class="good" Text="● open" Slot.VAlign="Center"/>"# } else { "" },
                target = esc(&target),
                route = esc(&route.label()),
                id = esc(id)
            ),
        );
        let (i1, i2) = (id.to_string(), id.to_string());
        lively::card(
            card,
            CardHooks::new()
                .menu(move |x, y| {
                    let e = esc(&i1);
                    let items: Vec<(&str, String)> = vec![
                        ("Open", format!("access.conn.open:{e}")),
                        ("-", String::new()),
                        ("Rename", format!("access.conn.rename:{e}")),
                        ("Edit…", format!("access.conn.edit:{e}")),
                        ("Delete", format!("access.conn.del:{e}")),
                    ];
                    ui::context_menu(app::window(), x, y, &items);
                })
                .double(move |t| {
                    if lively::named_ancestor(t, "access.connname:", card).is_some() {
                        rename_inline(CONNS, &i2);
                    } else {
                        open_conn(&i2);
                    }
                }),
        );
    }
    ui::visible(w("access.rv.empty"), st(|s| s.vnc.is_empty()));
}

const GFX: [&str; 4] = ["auto", "avc444", "rfx", "off"];

fn conn_dialog_xml(c: &Value, servers: &[Value], edit: bool) -> String {
    let mut snames: Vec<String> = vec!["(no SSH server)".into()];
    snames.extend(servers.iter().map(|v| format!("{} ({})", server::name(v), server::target(v))));
    let route = routes::Route::from_json(&c["route"]);
    let (ri, sid, hostname) = match &route {
        routes::Route::Direct => (0, s_owned(c, "sshServerId"), String::new()),
        routes::Route::Vpn => (1, s_owned(c, "sshServerId"), String::new()),
        routes::Route::Ssh { server_id } => (2, server_id.clone(), String::new()),
        routes::Route::Cloudflared { hostname } => (3, s_owned(c, "sshServerId"), hostname.clone()),
    };
    let ssel = servers.iter().position(|v| server::id(v) == sid).map(|i| i + 1).unwrap_or(0);
    let qual: Vec<String> = vnc::Quality::ALL.iter().map(|q| q.label().to_string()).collect();
    let qsel = vnc::Quality::ALL.iter().position(|q| q.key() == s(c, "quality")).unwrap_or(1);
    let gsel = GFX.iter().position(|g| *g == s(c, "gfx")).unwrap_or(0);
    let body = format!(
        r#"<WrapBox Spacing="10">{}{}{}{}</WrapBox>
    <WrapBox Spacing="10">{}{}{}</WrapBox>
    <Label Text="Route" TextSize="14"/>
    <WrapBox Spacing="10">{}{}{}</WrapBox>
    <Label Class="muted" Wrap="true" Text="Direct / LAN and OpenVPN connect to the host as typed. SSH tunnel: the host and port as the SSH server sees them (127.0.0.1 for the server itself). Cloudflare: Neximus starts cloudflared access tcp / rdp for the hostname on a free local port, and stops it at the end. The SSH server also gives the Files panel beside a VNC screen."/>
    <Label Text="VNC" TextSize="14"/>
    <WrapBox Spacing="14">{}{}</WrapBox>
    <Label Text="RDP (FreeRDP)" TextSize="14"/>
    <WrapBox Spacing="14">{}{}{}{}</WrapBox>"#,
        field("Name", "cd.name", s(c, "name"), ""),
        combo_field("Kind", "cd.kind", &["VNC (in Neximus)".into(), "RDP (FreeRDP window)".into()], if s(c, "kind") == "rdp" { 1 } else { 0 }),
        field("Host", "cd.host", s(c, "host"), r#"Placeholder="192.168.1.20""#),
        field("Port", "cd.port", &core::n(c, "port").to_string(), ""),
        field("User (RDP, macOS VNC)", "cd.user", s(c, "user"), ""),
        field("Domain (RDP)", "cd.domain", s(c, "domain"), ""),
        field(if edit { "Password (empty: keep)" } else { "Password" }, "cd.pass", "", r#"Password="true""#),
        combo_field("Route", "cd.route", &["Direct / LAN".into(), "OpenVPN address".into(), "SSH tunnel".into(), "Cloudflare (cloudflared access)".into()], ri),
        combo_field("SSH server (tunnel, Files panel)", "cd.ssh", &snames, ssel),
        field("Cloudflare hostname", "cd.cfhost", &hostname, r#"Placeholder="vnc.office.example.com""#),
        combo_field("Quality", "cd.quality", &qual, qsel),
        check_field("View only", "cd.viewonly", b(c, "viewOnly")),
        check_field("Dynamic resolution", "cd.dynamic", b(c, "dynamic")),
        check_field("Clipboard", "cd.clipboard", b(c, "clipboard")),
        field("Share a folder as drive", "cd.drive", s(c, "drive"), r#"Placeholder="/home/me/Public""#),
        combo_field("Graphics", "cd.gfx", &["Auto (/gfx)".into(), "AVC444".into(), "RemoteFX".into(), "Off".into()], gsel),
    );
    dialog_xml(if edit { "Edit connection" } else { "New connection" }, &body, "Save")
}

fn conn_dialog(existing: Option<Value>) {
    let c = existing.clone().unwrap_or_else(|| json!({ "kind": "vnc", "port": 5900, "quality": "broadband", "dynamic": true, "clipboard": true, "gfx": "auto", "route": { "type": "direct" } }));
    let servers = ssh_servers();
    let (r, d) = crate::views::run_dialog(&conn_dialog_xml(&c, &servers, existing.is_some()));
    if r != 1 {
        return;
    }
    let mut v = c.clone();
    if existing.is_none() {
        v["createdAt"] = json!(core::iso_now());
    }
    let rdp = combo(find(d, "cd.kind")) == 1;
    v["id"] = json!(existing.as_ref().map(|e| s_owned(e, "id")).unwrap_or_else(core::uuid));
    v["kind"] = json!(if rdp { "rdp" } else { "vnc" });
    v["host"] = json!(input(d, "cd.host"));
    let port: u16 = input(d, "cd.port").parse().unwrap_or(0);
    v["port"] = json!(if port == 0 || (existing.is_none() && rdp && port == 5900) { if rdp { 3389 } else { 5900 } } else { port });
    v["user"] = json!(input(d, "cd.user"));
    v["domain"] = json!(input(d, "cd.domain"));
    let pw = ui::input_text(find(d, "cd.pass"));
    if !pw.is_empty() {
        v["passwordEnc"] = json!(protect(&pw));
    }
    let si = combo(find(d, "cd.ssh")).max(0) as usize;
    let ssh_id = if si == 0 { String::new() } else { servers.get(si - 1).map(server::id).unwrap_or_default() };
    let route = match combo(find(d, "cd.route")) {
        1 => routes::Route::Vpn,
        2 if ssh_id.is_empty() => return toast_error("Pick the SSH server of the tunnel."),
        2 => routes::Route::Ssh { server_id: ssh_id.clone() },
        3 => {
            let h = input(d, "cd.cfhost").to_lowercase();
            if !core::valid_hostname(&h) || !h.contains('.') {
                return toast_error("Type the Cloudflare hostname of the service.");
            }
            routes::Route::Cloudflared { hostname: h }
        }
        _ => routes::Route::Direct,
    };
    if matches!(route, routes::Route::Direct | routes::Route::Vpn) && input(d, "cd.host").is_empty() {
        return toast_error("Type the host.");
    }
    v["route"] = route.to_json();
    v["sshServerId"] = json!(ssh_id);
    v["quality"] = json!(vnc::Quality::ALL[combo(find(d, "cd.quality")).clamp(0, 2) as usize].key());
    v["viewOnly"] = json!(checked_in(d, "cd.viewonly"));
    v["dynamic"] = json!(checked_in(d, "cd.dynamic"));
    v["clipboard"] = json!(checked_in(d, "cd.clipboard"));
    v["drive"] = json!(input(d, "cd.drive"));
    v["gfx"] = json!(GFX[combo(find(d, "cd.gfx")).clamp(0, 3) as usize]);
    let name = input(d, "cd.name");
    v["name"] = json!(if !name.is_empty() {
        name
    } else if !input(d, "cd.host").is_empty() {
        input(d, "cd.host")
    } else {
        input(d, "cd.cfhost")
    });
    put(CONNS, &v);
    render_conns();
}

/// Forgets a saved connection at once; Undo puts it back.
fn delete_conn(id: &str) {
    let Some(saved) = item(CONNS, id) else { return };
    close_vnc(id, true);
    del(CONNS, id);
    render_conns();
    crate::views::motion::toast_undo(&format!("{} deleted", s(&saved, "name")), move || {
        put(CONNS, &saved);
        render_conns();
        crate::views::motion::toast_ok("Connection restored");
    });
}

fn ssh_with_password(id: &str) -> Option<(Value, String)> {
    let v = crate::remote::find_server(id)?;
    let pw = if server::has_password(&v) { server::reveal_password(&v).unwrap_or_default() } else { String::new() };
    Some((v, pw))
}

fn open_conn(id: &str) {
    let Some(c) = item(CONNS, id) else { return };
    sort::touch(CONNS, id);
    unsafe { Rtab_view_set_active(w("access.tabs"), TAB_RV) };
    if let Some(content) = st(|s| s.vnc.iter().find(|t| t.id == id).map(|t| t.content)) {
        unsafe { Rtab_view_show_tab(w("access.rv.tabs"), content) };
        return;
    }
    let route = routes::Route::from_json(&c["route"]);
    let rdp = s(&c, "kind") == "rdp";
    let kind = if rdp { cf::Kind::Rdp } else { cf::Kind::Vnc };
    let host = s_owned(&c, "host");
    let port = core::n(&c, "port") as u16;
    let server = match &route {
        routes::Route::Ssh { server_id } => ssh_with_password(server_id),
        _ => None,
    };
    let password = unprotect(s(&c, "passwordEnc"));
    if rdp {
        let Some(f) = st(|s| s.tools.as_ref().and_then(|t| t.freerdp.clone())) else {
            return toast_error("FreeRDP is not installed: the list shows the command for your distro.");
        };
        if st(|s| s.rdp.iter().any(|r| r.id == id)) {
            return toast("This RDP window is already open.");
        }
        // (the Android app: FreeRDP runs on the server in a screen of its own, shown here as VNC)
        if crate::os::remote() {
            let base = rdp::Options { host: String::new(), port: 0, user: s_owned(&c, "user"), domain: s_owned(&c, "domain"), dynamic_resolution: false, clipboard: b(&c, "clipboard"), drive: String::new(), gfx: s_owned(&c, "gfx"), fullscreen: false, title: s_owned(&c, "name") };
            return open_rdp_on_server(id, &s_owned(&c, "name"), f, base, route, kind, host, port, server, password);
        }
        let cid = id.to_string();
        let name = s_owned(&c, "name");
        let base = rdp::Options { host: String::new(), port: 0, user: s_owned(&c, "user"), domain: s_owned(&c, "domain"), dynamic_resolution: b(&c, "dynamic"), clipboard: b(&c, "clipboard"), drive: s_owned(&c, "drive"), gfx: s_owned(&c, "gfx"), fullscreen: false, title: name.clone() };
        toast(&format!("Opening {name} with {}…", f.program));
        bg(
            move || -> Result<(crate::os::process::Child, routes::Guard), String> {
                let mut o = routes::open(&route, kind, &host, port, server)?;
                let opts = rdp::Options { host: o.host.clone(), port: o.port, ..base };
                let child = rdp::launch(&f, &opts, Some(&password))?;
                Ok((child, std::mem::replace(&mut o.guard, routes::Guard::None)))
            },
            move |r| match r {
                Err(e) => toast_error(&e),
                Ok((child, guard)) => {
                    st(|s| s.rdp.push(RdpRun { id: cid, child, _guard: guard, started: Instant::now() }));
                    render_conns();
                }
            },
        );
        return;
    }
    // VNC, in a tab
    let settings = vnc::Settings { quality: vnc::Quality::from_key(s(&c, "quality")), view_only: b(&c, "viewOnly"), fit: true, username: Some(s_owned(&c, "user")), password: Some(password), clipboard: b(&c, "clipboard") || c["clipboard"].is_null() };
    let title = s_owned(&c, "name");
    let content = vnc_tab_widget(id, &title, &settings);
    let view = Rc::new(vnc::View::new(find(content, "rv.screen"), &settings));
    view.set_message(&format!("Opening the route ({})…", route.label()));
    view.on_state(|_| render_conns());
    let has_files = !s(&c, "sshServerId").is_empty() || matches!(route, routes::Route::Ssh { .. });
    ui::set_attr(find(content, "rv.files.btn"), "Enabled", if has_files { "true" } else { "false" });
    unsafe {
        Rtab_view_add_tab(w("access.rv.tabs"), cstr(&title).as_ptr(), content);
        Rtab_view_show_tab(w("access.rv.tabs"), content);
    }
    st(|s| s.vnc.push(VncTab { id: id.to_string(), content, conn: None, view, guard: None, files_guard: None, title, files: None }));
    render_conns();
    let cid = id.to_string();
    bg(
        move || -> Result<(vnc::Conn, routes::Guard), String> {
            let mut o = routes::open(&route, kind, &host, port, server)?;
            let conn = vnc::Conn::dial(&o.host, o.port, &settings)?;
            Ok((conn, std::mem::replace(&mut o.guard, routes::Guard::None)))
        },
        move |r| {
            // a tab closed while connecting: the connection is dropped (and closed) with the result
            // the view is shown after the state is let go: attaching a screen tells its listeners at once, and the
            // one of this tab (render_conns) reads the state again
            let Some(view) = with_tab(&cid, |t| t.view.clone()) else { return };
            match r {
                Err(e) => view.set_message(&format!("Could not connect: {e}")),
                Ok((conn, guard)) => {
                    let shown = conn.clone();
                    if with_tab(&cid, |t| {
                        t.conn = Some(conn);
                        t.guard = Some(guard);
                    })
                    .is_some()
                    {
                        view.show(Some(&shown));
                        view.focus();
                    }
                }
            }
        },
    );
}

thread_local! {
    /// RDP sessions the server runs for the phone (Xvfb + FreeRDP + x11vnc), by connection id
    static RDP_ON_SERVER: std::cell::RefCell<std::collections::HashMap<String, crate::os::process::Child>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The Android app's RDP: the server starts a virtual screen (Xvfb), FreeRDP in it and x11vnc on its localhost; the
/// phone shows that screen in a VNC tab (through a bridge). Needs Xvfb and x11vnc on the server.
#[allow(clippy::too_many_arguments)]
fn open_rdp_on_server(id: &str, name: &str, f: rdp::FreeRdp, base: rdp::Options, route: routes::Route, kind: cf::Kind, host: String, port: u16, server: Option<(Value, String)>, password: String) {
    let settings = vnc::Settings { quality: vnc::Quality::from_key(""), view_only: false, fit: true, username: None, password: None, clipboard: base.clipboard };
    let content = vnc_tab_widget(id, name, &settings);
    let view = Rc::new(vnc::View::new(find(content, "rv.screen"), &settings));
    view.set_message("Starting the RDP session on the server…");
    view.on_state(|_| render_conns());
    unsafe {
        Rtab_view_add_tab(w("access.rv.tabs"), cstr(name).as_ptr(), content);
        Rtab_view_show_tab(w("access.rv.tabs"), content);
    }
    st(|s| s.vnc.push(VncTab { id: id.to_string(), content, conn: None, view, guard: None, files_guard: None, title: name.to_string(), files: None }));
    render_conns();
    let cid = id.to_string();
    let rid = id.to_string();
    bg(
        move || -> Result<(vnc::Conn, routes::Guard, crate::os::process::Child), String> {
            let mut o = routes::open(&route, kind, &host, port, server)?;
            let opts = rdp::Options { host: o.host.clone(), port: o.port, ..base };
            let n = 40 + (std::process::id() % 40) + (crate::history::now_ms_for_ids() % 50) as u32;
            let vport = 5900 + n as u16;
            let script = format!(
                r#"for p in Xvfb x11vnc; do command -v $p >/dev/null || {{ echo "$p is not installed on the server (Help > Dependencies)" >&2; exit 3; }}; done
Xvfb :{n} -screen 0 1600x900x24 -nolisten tcp >/dev/null 2>&1 & XP=$!
sleep 0.6
x11vnc -display :{n} -localhost -rfbport {vport} -nopw -forever -shared -quiet >/dev/null 2>&1 & VP=$!
trap 'kill $XP $VP 2>/dev/null' EXIT INT TERM
DISPLAY=:{n} "$@""#
            );
            let mut cmd = crate::os::process::Command::new("sh");
            cmd.arg("-c").arg(script).arg("sh").arg(&f.path).args(rdp::args(&f, &opts, true));
            cmd.stdin(crate::os::process::Stdio::piped()).stdout(crate::os::process::Stdio::null()).stderr(crate::os::process::Stdio::piped());
            let mut child = cmd.spawn().map_err(|e| format!("sh: {e}"))?;
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = writeln!(stdin, "{password}");
            }
            // the screen answers once x11vnc listens
            let mut conn = Err("the RDP screen did not start".to_string());
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if let Ok(Some(st)) = child.try_wait() {
                    let mut why = String::new();
                    if let Some(mut e) = child.stderr.take() {
                        use std::io::Read;
                        let _ = e.read_to_string(&mut why);
                    }
                    return Err(format!("the RDP session ended ({st}): {}", why.trim()));
                }
                conn = vnc::Conn::dial("127.0.0.1", vport, &settings);
                if conn.is_ok() {
                    break;
                }
            }
            Ok((conn?, std::mem::replace(&mut o.guard, routes::Guard::None), child))
        },
        move |r| {
            let Some(view) = with_tab(&cid, |t| t.view.clone()) else { return };
            match r {
                Err(e) => view.set_message(&format!("Could not connect: {e}")),
                Ok((conn, guard, child)) => {
                    RDP_ON_SERVER.with(|m| m.borrow_mut().insert(rid.clone(), child));
                    let shown = conn.clone();
                    if with_tab(&cid, |t| {
                        t.conn = Some(conn);
                        t.guard = Some(guard);
                    })
                    .is_some()
                    {
                        view.show(Some(&shown));
                        view.focus();
                    }
                }
            }
        },
    );
}

fn vnc_tab_widget(id: &str, title: &str, settings: &vnc::Settings) -> Rid {
    let qual: String = vnc::Quality::ALL.iter().map(|q| q.label()).collect::<Vec<_>>().join("|");
    let qsel = vnc::Quality::ALL.iter().position(|q| *q == settings.quality).unwrap_or(1);
    let a = |name: &str| esc(&format!("access.rv.{name}:{id}"));
    let xml = format!(
        r#"<VBox Spacing="4" Slot.Title="{t}">
  <WrapBox Spacing="4" Slot.Padding="4,6">
    <Button Text="&#xf065; Fit / 1:1" Style="Flat" OnClicked="{fit}"/>
    <Button Text="&#xf31e; Full screen" Style="Flat" OnClicked="{full}"/>
    <Button Text="&#xf2d2; Pop out" Style="Flat" OnClicked="{pop}"/>
    <Button Text="Ctrl+Alt+Del" Style="Flat" OnClicked="{cad}"/>
    <Button Text="&#xf0ea; Send clipboard" Style="Flat" Tooltip="Sends this machine's clipboard to the remote one" OnClicked="{clip}"/>
    <Checkbox Name="rv.viewonly" Text="View only" Checked="{vo}" OnChanged="{vot}"/>
    <ComboBox Name="rv.quality" Items="{qual}" Selected="{qsel}" Width="190" OnChanged="{qa}"/>
    <Button Text="&#xf030;" Style="Flat" Tooltip="Screenshot…" OnClicked="{shot}"/>
    <Button Name="rv.rec" Text="&#xf111; Record" Style="Flat" Tooltip="Record the screen (needs ffmpeg)" OnClicked="{rec}"/>
    <Button Name="rv.files.btn" Text="&#xf07c; Files" Style="Flat" Tooltip="The PC's files over SFTP, beside the screen" OnClicked="{files}"/>
    <Label Name="rv.lat" Class="dim" Text="connecting…" Slot.VAlign="Center"/>
    <Button Text="&#xf011; Disconnect" Style="Flat" Class="danger" OnClicked="{close}"/>
  </WrapBox>
  <HBox Spacing="6" Slot.Fill="1">
    <Custom Name="rv.screen" Clip="true" Slot.Fill="1"/>
    <Border Name="rv.files" Class="card" Padding="8" Width="280" Visibility="Collapsed">
      <VBox Spacing="6">
        <WrapBox Spacing="4"><Button Text="&#xf062;" Style="Flat" Tooltip="Up" OnClicked="{up}"/><Button Text="&#xf093; Upload…" Style="Flat" OnClicked="{upload}"/><Button Text="&#xf021;" Style="Flat" Tooltip="Reload" OnClicked="{reload}"/></WrapBox>
        <Label Name="rv.files.path" Class="mono" Wrap="true" Text=""/>
        <ScrollBox Slot.Fill="1"><VBox Name="rv.files.list" Spacing="2"/></ScrollBox>
      </VBox>
    </Border>
  </HBox>
</VBox>"#,
        t = esc(title),
        fit = a("fit"),
        full = a("full"),
        pop = a("pop"),
        cad = a("cad"),
        clip = a("clip"),
        vo = settings.view_only,
        vot = a("viewonly"),
        qa = a("quality"),
        shot = a("shot"),
        rec = a("rec"),
        files = a("files"),
        close = a("close"),
        up = a("up"),
        upload = a("upload"),
        reload = a("reload"),
        qual = esc(&qual),
    );
    widget_from_xml(&xml)
}

fn with_tab<R>(id: &str, f: impl FnOnce(&mut VncTab) -> R) -> Option<R> {
    st(|s| s.vnc.iter_mut().find(|t| t.id == id).map(f))
}

fn close_vnc(id: &str, remove_tab: bool) {
    // (the server's RDP screen of the phone ends with its tab)
    if let Some(mut child) = RDP_ON_SERVER.with(|m| m.borrow_mut().remove(id)) {
        let _ = child.kill();
    }
    let tab = st(|s| s.vnc.iter().position(|t| t.id == id).map(|i| s.vnc.remove(i)));
    if let Some(t) = tab {
        t.view.stop_record();
        t.view.close();
        if let Some(c) = &t.conn {
            c.close();
        }
        if let Some((srv, _)) = &t.files {
            if s(srv, "id").starts_with("access-sftp-") {
                crate::remote::sessions::disconnect(s(srv, "id"));
            }
        }
        if remove_tab {
            unsafe {
                let tabs = w("access.rv.tabs");
                if Rtab_view_find_tab(tabs, t.content) >= 0 {
                    Rwidget_remove_child(tabs, t.content);
                }
            }
        }
        // the guards (cloudflared, SSH tunnels) close as the tab is dropped
        drop(t);
    }
    render_conns();
}

fn rv_action(name: &str, id: &str) {
    let Some((content, view, title)) = with_tab(id, |t| (t.content, t.view.clone(), t.title.clone())) else { return };
    match name {
        "fit" => view.set_fit(!view.fit()),
        "full" => view.fullscreen(),
        "pop" => view.popout(&title),
        "cad" => view.ctrl_alt_del(),
        "clip" => {
            let t = ui::clipboard_get();
            if t.is_empty() {
                toast("The clipboard is empty.");
            } else {
                view.send_clipboard(&t);
                toast("Clipboard sent");
            }
        }
        "viewonly" => view.set_view_only(checked_in(content, "rv.viewonly")),
        "quality" => {
            let q = vnc::Quality::ALL[combo(find(content, "rv.quality")).clamp(0, 2) as usize];
            if let Some(mut c) = item(CONNS, id) {
                c["quality"] = json!(q.key());
                put(CONNS, &c);
            }
            toast("Saved: the quality applies when the connection opens again");
        }
        "shot" => {
            if let Some(path) = save_dialog("Save a screenshot", &format!("{}-screenshot.png", core::file_name(&title))) {
                match view.screenshot(&path) {
                    Ok(()) => toast(&format!("Saved {path}")),
                    Err(e) => toast_error(&e),
                }
            }
        }
        "rec" => {
            if view.recording() {
                view.stop_record();
                ui::set_text(find(content, "rv.rec"), "\u{f111} Record");
                toast("Recording saved");
            } else if let Some(path) = save_dialog("Record the screen to", "neximus-recording.mp4") {
                match view.record(&path) {
                    Ok(()) => ui::set_text(find(content, "rv.rec"), "\u{f04d} Stop recording"),
                    Err(e) => toast_error(&e),
                }
            }
        }
        "files" => toggle_files(id, content),
        "up" => {
            if let Some(p) = with_tab(id, |t| t.files.as_ref().map(|f| crate::remote::fs::remote_parent(&f.1).unwrap_or_else(|| "/".into()))).flatten() {
                list_files(id, &p);
            }
        }
        "reload" => {
            if let Some(p) = with_tab(id, |t| t.files.as_ref().map(|f| f.1.clone())).flatten() {
                list_files(id, &p);
            }
        }
        "upload" => upload_file(id),
        "close" => close_vnc(id, true),
        _ => {}
    }
}

/// The SFTP panel: the PC's saved SSH server (through cloudflared when it is a Cloudflare hostname).
fn toggle_files(id: &str, content: Rid) {
    let panel = find(content, "rv.files");
    if with_tab(id, |t| t.files.is_some()).unwrap_or(false) {
        let shown = unsafe { Rwidget_get_visibility(panel) } != R_COLLAPSED;
        ui::visible(panel, !shown);
        return;
    }
    let Some(c) = item(CONNS, id) else { return };
    let sid = match routes::Route::from_json(&c["route"]) {
        routes::Route::Ssh { server_id } if s(&c, "sshServerId").is_empty() => server_id,
        _ => s_owned(&c, "sshServerId"),
    };
    let Some(srv) = crate::remote::find_server(&sid) else { return toast_error("This connection has no SSH server (Edit › SSH server).") };
    ui::visible(panel, true);
    ui::set_text(find(content, "rv.files.path"), "Connecting over SFTP…");
    let cid = id.to_string();
    bg(
        move || -> Result<(Value, String, Option<routes::Guard>), String> {
            // a Cloudflare SSH hostname: SFTP through `cloudflared access tcp` on a local port
            let (v, guard) = if server::s(&srv, "args").contains("cloudflared access ssh") {
                let (port, child) = routes::cloudflared(cf::Kind::Ssh, server::s(&srv, "host"))?;
                let mut v = srv.clone();
                v["id"] = json!(format!("access-sftp-{}", server::id(&srv)));
                v["host"] = json!("127.0.0.1");
                v["port"] = json!(port);
                v["args"] = json!("");
                v["knownHostKey"] = json!("");
                (v, Some(routes::Guard::Process(child)))
            } else {
                (srv.clone(), None)
            };
            match crate::remote::sessions::connect(&v, None) {
                Ok((home, _)) => Ok((v, home, guard)),
                Err(crate::remote::ssh::ConnectError::HostKey(k)) => Err(format!("The host key of this PC ({}) is not trusted yet: open it once in the SSH menu.", k.fingerprint)),
                Err(e) => Err(e.to_string()),
            }
        },
        move |r| match r {
            Err(e) => {
                with_tab(&cid, |t| ui::set_text(find(t.content, "rv.files.path"), &format!("SFTP: {e}")));
            }
            Ok((v, home, guard)) => {
                with_tab(&cid, |t| {
                    t.files = Some((v, home.clone()));
                    t.files_guard = guard;
                });
                list_files(&cid, &home);
            }
        },
    );
}

fn list_files(id: &str, dir: &str) {
    let Some((srv, _)) = with_tab(id, |t| t.files.clone()).flatten() else { return };
    let sid = s_owned(&srv, "id");
    let cid = id.to_string();
    let d = dir.to_string();
    bg(
        move || crate::remote::sessions::with(&sid, |fs| fs.list(&d)).map(|l| (d, l)),
        move |r| {
            let Some(content) = with_tab(&cid, |t| t.content) else { return };
            let list = find(content, "rv.files.list");
            ui::clear(list);
            match r {
                Err(e) => ui::set_text(find(content, "rv.files.path"), &format!("SFTP: {e}")),
                Ok((dir, mut entries)) => {
                    with_tab(&cid, |t| {
                        if let Some(f) = t.files.as_mut() {
                            f.1 = dir.clone();
                        }
                    });
                    ui::set_text(find(content, "rv.files.path"), &dir);
                    entries.sort_by_key(|e| (!e.dir, e.name.to_lowercase()));
                    for e in entries.iter().filter(|e| !e.name.starts_with('.')).take(400) {
                        let path = crate::remote::fs::join_remote(&dir, &e.name);
                        let act = if e.dir { format!("access.rv.cd:{cid}|{path}") } else { format!("access.rv.get:{cid}|{path}") };
                        let label = if e.dir { format!("\u{f07b} {}", e.name) } else { format!("\u{f15b} {}  ({})", e.name, e.size.map(ovpn::bytes).unwrap_or_default()) };
                        ui::add_xml(list, &format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="{}"/>"#, esc(&label), if e.dir { "Open" } else { "Download to ~/Downloads" }, esc(&act)));
                    }
                }
            }
        },
    );
}

fn download_file(id: &str, remote: &str) {
    let Some((srv, _)) = with_tab(id, |t| t.files.clone()).flatten() else { return };
    let dl = crate::store::home().join("Downloads");
    let _ = crate::os::fs::create_dir_all(&dl);
    let local = dl.join(crate::remote::fs::remote_name(remote)).to_string_lossy().into_owned();
    match crate::remote::transfers::transfer(s(&srv, "id"), s(&srv, "name"), &server::color(&srv), crate::remote::transfers::Direction::Download, &[(local.clone(), remote.to_string())], false) {
        Ok(()) => toast(&format!("Downloading to {local} (progress: Files menu › Transfers)")),
        Err(e) => toast_error(&e),
    }
}

fn upload_file(id: &str) {
    let Some((srv, dir)) = with_tab(id, |t| t.files.clone()).flatten() else { return toast_error("Open Files first.") };
    let Some(local) = open_dialog("Upload a file to the PC") else { return };
    let name = std::path::Path::new(&local).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let remote = crate::remote::fs::join_remote(&dir, &name);
    match crate::remote::transfers::transfer(s(&srv, "id"), s(&srv, "name"), &server::color(&srv), crate::remote::transfers::Direction::Upload, &[(local, remote)], false) {
        Ok(()) => {
            toast(&format!("Uploading {name}…"));
            let cid = id.to_string();
            rt::later(2.0, move || list_files(&cid, &dir));
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- actions ----------

fn bind_actions() {
    rt::on("access.refresh", || {
        detect_tools();
        load_cf();
        render();
    });
    rt::on_arg("access.dep", |dep, _| crate::views::help::open(&format!("dep:{dep}")));
    rt::on("access.pc.new", || wizard(None));
    rt::on("access.wiz.cancel", || {
        st(|s| s.wiz_edit = None);
        pcs_page(0);
    });
    rt::on("access.wiz.generate", wiz_generate);
    rt::on_arg("access.pc.ssh", |id, _| {
        sort::touch(PCS, id);
        open_ssh(id)
    });
    rt::on_arg("access.pc.view", |id, _| {
        sort::touch(PCS, id);
        open_pc_desktop(id)
    });
    rt::on_arg("access.pc.web", |id, _| {
        sort::touch(PCS, id);
        open_web(id)
    });
    rt::on_arg("access.pc.check", |id, _| check_pc(id));
    rt::on_arg("access.pc.pkg", |id, _| regenerate(id));
    rt::on_arg("access.pc.edit", |id, _| {
        if let Some(v) = item(PCS, id) {
            wizard(Some(v));
        }
    });
    rt::on_arg("access.pc.del", |id, _| delete_pc(id));
    rt::on_arg("access.pc.rename", |id, _| rename_inline(PCS, id));
    rt::on_arg("access.vpn.rename", |id, _| rename_inline(VPNS, id));
    rt::on_arg("access.conn.rename", |id, _| rename_inline(CONNS, id));
    rt::on_arg("access.copy", |t, _| {
        ui::clipboard_set(t);
        toast("Copied");
    });
    rt::on("access.res.done", || {
        stop_link();
        st(|s| s.generated = None);
        pcs_page(0);
        render();
    });
    rt::on("access.res.script", save_script);
    rt::on("access.res.zip", save_zip);
    rt::on_arg("access.res.link", |a, _| start_link(a == "public"));
    rt::on("access.res.stoplink", stop_link);
    rt::on("access.res.qrpng", save_qr);
    rt::on("access.res.copylink", || {
        let t = st(|s| s.qr_text.clone());
        if !t.is_empty() {
            ui::clipboard_set(&t);
            toast("Link copied");
        }
    });
    rt::on("access.res.check", || {
        if let Some(id) = st(|s| s.generated.as_ref().map(|g| g.pc_id.clone())).filter(|i| !i.is_empty()) {
            check_pc(&id);
        }
    });
    // Cloudflare
    rt::on("access.cf.token", set_token);
    rt::on("access.cf.tokenremove", remove_token);
    rt::on("access.cf.new", new_tunnel);
    rt::on("access.cf.manual", manual_config);
    rt::on("access.cf.refresh", load_cf);
    rt::on("access.cf.savemanual", || {
        let script = MANUAL_SCRIPT.with(|m| m.borrow().clone());
        if let Some(p) = save_dialog("Save the tunnel script", "cloudflare-tunnel.sh") {
            match write_private(&p, script.as_bytes(), 0o700) {
                Ok(()) => toast(&format!("Saved {p}")),
                Err(e) => toast_error(&e),
            }
        }
    });
    rt::on_arg("access.cf.edit", |id, _| edit_ingress(id));
    rt::on_arg("access.cf.rotate", |id, _| rotate(id));
    rt::on_arg("access.cf.install", |id, _| copy_install(id));
    rt::on_arg("access.cf.delete", |id, _| delete_tunnel(id));
    // OpenVPN
    rt::on("access.vpn.new", || vpn_dialog(None));
    rt::on_arg("access.vpn.edit", |id, _| {
        if let Some(p) = profile(id) {
            vpn_dialog(Some(&p));
        }
    });
    rt::on_arg("access.vpn.deploy", |id, _| deploy_preview(id));
    rt::on("access.vpn.run", deploy_run);
    rt::on("access.vpn.logclose", || {
        if !st(|s| s.deploying) {
            ui::visible(w("access.vpn.logbox"), false);
            st(|s| s.deploy = None);
        }
    });
    rt::on_arg("access.vpn.push", |id, _| push_clients(id));
    rt::on_arg("access.vpn.export", |id, _| export_script(id));
    rt::on_arg("access.vpn.status", |id, _| vpn_status(id));
    rt::on_arg("access.vpn.client", |id, _| client_dialog(id));
    rt::on_arg("access.vpn.users", |id, _| users_dialog(id));
    rt::on_arg("access.vpn.delete", |id, _| delete_vpn(id));
    rt::on_arg("access.vpn.ovpn", |a, _| save_ovpn(a));
    rt::on_arg("access.vpn.reissue", |a, _| revoke(a, true));
    rt::on_arg("access.vpn.revoke", |a, _| revoke(a, false));
    rt::on_arg("access.vpn.up", |a, _| vpn_up(a));
    rt::on_arg("access.vpn.down", |a, _| vpn_down(a));
    rt::on("access.vpn.termstop", || {
        if let Some(s) = st(|s| s.vpn_term.take()) {
            s.stop();
        }
        ui::visible(w("access.vpn.termbox"), false);
    });
    // VNC / RDP
    rt::on("access.conn.new", || conn_dialog(None));
    rt::on_arg("access.conn.open", |id, _| open_conn(id));
    rt::on_arg("access.conn.edit", |id, _| {
        if let Some(v) = item(CONNS, id) {
            conn_dialog(Some(v));
        }
    });
    rt::on_arg("access.conn.del", |id, _| delete_conn(id));
    for name in ["fit", "full", "pop", "cad", "clip", "viewonly", "quality", "shot", "rec", "files", "up", "reload", "upload", "close"] {
        rt::on_arg(&format!("access.rv.{name}"), move |id, _| rv_action(name, id));
    }
    rt::on_arg("access.rv.cd", |a, _| {
        if let Some((id, path)) = a.split_once('|') {
            list_files(id, path);
        }
    });
    rt::on_arg("access.rv.get", |a, _| {
        if let Some((id, path)) = a.split_once('|') {
            download_file(id, path);
        }
    });
}

// ---------- the self-test of `--test` ----------

/// Opens every tab, the wizard with each OS, a generated package (the result page with its QR code), a VNC tab and
/// every dialog's XML, drawing a frame after each, so `NEXIMUS_VIEW=access neximus --test` shows any `raven:`
/// warning they cause. Nothing is saved, nothing goes on the network.
fn self_test() {
    let frame = || unsafe {
        Rdraw_frame();
    };
    for tab in [TAB_CF, TAB_VPN, TAB_RV, TAB_PCS] {
        unsafe { Rtab_view_set_active(w("access.tabs"), tab) };
        render();
        frame();
    }
    wizard(None);
    for i in 0..target::Os::ALL.len() {
        unsafe { Rcombo_box_set_selected(w("access.wiz.os"), i as c_int) };
        set_checked(w("access.wiz.vpn"), i % 2 == 1);
        wiz_update();
        frame();
    }
    let spec = target::Spec {
        name: "Self test".into(),
        slug: "self-test".into(),
        os: Some(target::Os::Linux),
        cloudflare: true,
        lan: true,
        ssh: true,
        desktop: Some(target::Desktop::Vnc),
        web: vec![3000],
        vnc_password: "selftest".into(),
        cf_rules: cf::pc_rules(cf::Naming::Flat, "self-test", "example.com", true, Some(cf::Kind::Vnc), 0, &[3000]),
        ..Default::default()
    };
    match target::build(&spec, "") {
        Ok(pkg) => {
            st(|s| s.generated = Some(Generated { pc_id: String::new(), spec, pkg }));
            show_result();
            set_qr("http://192.168.1.2:41234/selftest/self-test.zip");
            frame();
            st(|s| s.generated = None);
        }
        Err(e) => eprintln!("access: self-test package: {e}"),
    }
    let settings = vnc::Settings { quality: vnc::Quality::Broadband, view_only: false, fit: true, username: None, password: None, clipboard: true };
    let content = vnc_tab_widget("selftest", "Self test", &settings);
    let view = vnc::View::new(find(content, "rv.screen"), &settings);
    view.set_message("self test");
    unsafe {
        Rtab_view_add_tab(w("access.rv.tabs"), cstr("Self test").as_ptr(), content);
        Rtab_view_set_active(w("access.tabs"), TAB_RV);
    }
    frame();
    unsafe { Rwidget_remove_child(w("access.rv.tabs"), content) };
    drop(view);
    let p = ovpn::Profile { name: "Self test".into(), host: "vpn.example.com".into(), ..Default::default() };
    let conn = json!({ "kind": "rdp", "port": 3389, "route": { "type": "cloudflared", "hostname": "rdp.example.com" }, "gfx": "avc444" });
    let dialogs = [
        tunnel_dialog_xml("t", "ssh.x.example.com ssh://localhost:22", "192.168.1.0/24", true),
        manual_dialog_xml("tunnel: x", "#!/bin/sh"),
        vpn_dialog_xml(&p, &["vps (root@1.2.3.4)".into()], 0, false),
        client_dialog_xml("10.8.0.10"),
        users_dialog_xml("alice"),
        conn_dialog_xml(&conn, &[], true),
    ];
    for d in dialogs {
        let wd = widget_from_xml(&d);
        unsafe { Rwidget_destroy(wd) };
    }
    pcs_page(0);
    frame();
    println!("access: self-test drew every tab, the wizard, a package, a VNC tab and the dialogs");
}
