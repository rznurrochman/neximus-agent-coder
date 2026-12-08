//! The Firewall menu, ported from legacy/public/js/firewall.js and server/firewall.js: ufw, firewalld and plain
//! iptables / ip6tables on this machine or a saved SSH server (the host picked in the bar, shared with the Proxy and
//! Sites menus). Every change goes through the server's safety net unless it is switched off: when a new SSH login
//! fails after a change, the old rules come back (netops::firewall).
#[path = "../netops/mod.rs"]
pub mod netops;

use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use super::rowfx;
use crate::views::bulk::{self, Action, BatchWorker, List};
use crate::views::sort::{self, Mode};
use netops::bar::{self, tone};
use netops::firewall::{self as fwx, Body, Firewalld, Iptables, Outcome, Overview, SpecForm, Ufw, UfwForm};
use netops::host;
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct Fw {
    built: bool,
    key: Option<String>,
    overview: Option<Overview>,
    ufw: Option<Ufw>,
    firewalld: Option<Firewalld>,
    iptables: Option<Iptables>,
    tab: Option<String>,
    zone: Option<String>,
    family: String,
    table: String,
    safety: bool,
    query: String,
    loading: bool,
    applying: Option<String>,
    error: Option<String>,
    armed: Option<String>,
    gen: u64,
}

thread_local! {
    static FW: RefCell<Fw> = RefCell::new(Fw::default());
}

fn fw<R>(f: impl FnOnce(&mut Fw) -> R) -> R {
    FW.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn setting(key: &str, default: &str) -> String {
    app::with(|a| a.setting_str(key, default))
}

fn remember(key: &str, value: &str) {
    app::with(|a| a.store.set_setting(key, &serde_json::Value::String(value.to_string())));
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if !fw(|s| s.built) {
        let view = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("firewall.xml").to_string_lossy()).as_ptr()) };
        unsafe { Rwidget_add_child(host, view) };
        ui::add_xml(find(view, "fw.barhost"), &bar::bar_xml("fw"));
        fw(|s| {
            s.built = true;
            s.family = if setting("nativeFwFamily", "4") == "6" { "6".into() } else { "4".into() };
            s.table = setting("nativeFwTable", "filter");
            s.safety = setting("nativeFwSafety", "on") != "off";
        });
        bar::set_checked(w("fw.safety"), fw(|s| s.safety));
        bar::register("fw", refresh, render);
        wire();
        register_bulk();
        bulk::keys(BULK, w("fw.listsec"));
    }
    bar::top_action("firewall", "");
    if bar::demo() && fw(|s| s.key.is_none()) {
        demo();
    }
    render();
    let key = bar::connected();
    if key.is_some() && fw(|s| s.key != key && !s.loading) {
        refresh();
    }
}

/// The "+ Add rule" button of the top bar.
pub fn action() {
    open_dialog(What::default());
}

fn wire() {
    rt::on_arg("fw.tab", |tab, _| set_tab(tab));
    rt::on_arg("fw.op", |op, _| op_click(op));
    rt::on("fw.refresh", refresh);
    rt::on("fw.new", || open_dialog(What::default()));
    rt::on_arg("fw.safety", |_, sender| {
        let on = bar::checked(sender);
        fw(|s| s.safety = on);
        remember("nativeFwSafety", if on { "on" } else { "off" });
        render_note();
    });
    rt::on_arg("fw.default", |dir, sender| {
        let policy = ["allow", "deny", "reject"][bar::combo_index(sender).min(2)];
        let current = fw(|s| s.ufw.as_ref().map(|u| match dir { "incoming" => u.incoming.clone(), "outgoing" => u.outgoing.clone(), _ => u.routed.clone() }));
        if current.as_deref() == Some(policy) {
            return;
        }
        let body = Body { direction: dir.into(), policy: policy.into(), ..Default::default() };
        run("ufw", "default", body, format!("Default {dir}: {policy}"));
    });
    rt::on_arg("fw.zone", |_, sender| {
        let i = bar::combo_index(sender);
        let name = fw(|s| s.firewalld.as_ref().and_then(|d| d.zones.get(i)).map(|z| z.name.clone()));
        if name.is_some() && name != fw(|s| s.zone.clone()) {
            fw(|s| s.zone = name);
            render();
        }
    });
    rt::on_arg("fw.masq", |_, sender| {
        let on = bar::checked(sender);
        let zone = fw(|s| s.zone.clone()).unwrap_or_default();
        if fw(|s| s.firewalld.as_ref().and_then(|d| d.zones.iter().find(|z| z.name == zone)).map(|z| z.masquerade)) == Some(on) {
            return;
        }
        run("firewalld", "masquerade", Body { zone: zone.clone(), on, ..Default::default() }, format!("Masquerade {} in {zone}", if on { "on" } else { "off" }));
    });
    rt::on_arg("fw.family", |_, sender| {
        let fam = if bar::combo_index(sender) == 1 { "6" } else { "4" };
        if fw(|s| s.family == fam) {
            return;
        }
        fw(|s| {
            s.family = fam.into();
            s.iptables = None;
        });
        remember("nativeFwFamily", fam);
        render();
        reload_tab();
    });
    rt::on_arg("fw.iptable", |_, sender| {
        let t = fwx::TABLES[bar::combo_index(sender).min(fwx::TABLES.len() - 1)];
        if fw(|s| s.table == t) {
            return;
        }
        fw(|s| {
            s.table = t.into();
            s.iptables = None;
        });
        remember("nativeFwTable", t);
        render();
        reload_tab();
    });
    rt::on_arg("fw.policy", |chain, sender| {
        let policy = if bar::combo_index(sender) == 1 { "DROP" } else { "ACCEPT" };
        let current = fw(|s| s.iptables.as_ref().and_then(|d| d.chains.iter().find(|c| c.name == chain)).and_then(|c| c.policy.clone()));
        if current.as_deref() == Some(policy) {
            return;
        }
        if policy == "DROP" {
            let extra = if chain == "INPUT" { " and established connections (-m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT)" } else { "" };
            if bar::ask(&format!("{chain} policy DROP?"), &format!("Packets that no rule in {chain} accepts are dropped. Make sure a rule accepts SSH{extra} first."), &[("Set DROP", "yes", "danger")]).is_none() {
                return render();
            }
        }
        let (family, table) = fw(|s| (s.family.clone(), s.table.clone()));
        run("iptables", "policy", Body { family, table, chain: chain.into(), policy: policy.into(), ..Default::default() }, format!("{chain} policy {policy}"));
    });
    rt::on_arg("fw.row", |arg, _| {
        let (act, key) = arg.split_once(':').unwrap_or((arg, ""));
        row_action(act, key);
    });
    rt::on_arg("fw.ctx", |key, _| rowfx::menu_at_pointer(&row_menu(key)));
    add_sort_dropdown();
    ui::on_text_changed(w("fw.search"), |q| {
        fw(|s| s.query = q);
        render_table();
    });
}

// ---------- reading ----------

fn refresh() {
    let Some(id) = bar::connected() else {
        fw(|s| *s = Fw { built: s.built, family: s.family.clone(), table: s.table.clone(), safety: s.safety, query: s.query.clone(), ..Default::default() });
        return render();
    };
    if fw(|s| s.loading) {
        return;
    }
    if fw(|s| s.key.as_deref() != Some(&id)) {
        // another server: start on the firewall that is on there
        fw(|s| {
            s.overview = None;
            s.ufw = None;
            s.firewalld = None;
            s.iptables = None;
            s.zone = None;
            s.tab = None;
            s.error = None;
        });
    }
    fw(|s| {
        s.loading = true;
        s.gen += 1;
    });
    rowfx::spin(app::window(), "fw.refreshbtn", "");
    render();
    let gen = fw(|s| s.gen);
    let id2 = id.clone();
    bar::task(id.clone(), move || fwx::overview(&id2), move |res| {
        if fw(|s| s.gen != gen) {
            return;
        }
        if res.is_err() {
            rowfx::spun("fw.refreshbtn", false);
        }
        match res {
            Ok(o) => {
                let tools = o.tools();
                let last = setting("nativeFwTab", "");
                let tab = fw(|s| s.tab.clone()).filter(|t| tools.contains(&t.as_str())).or_else(|| {
                    if o.ufw_active {
                        Some("ufw".to_string())
                    } else if o.firewalld_running {
                        Some("firewalld".into())
                    } else if tools.contains(&last.as_str()) {
                        Some(last.clone())
                    } else {
                        tools.first().map(|t| t.to_string())
                    }
                });
                fw(|s| {
                    s.overview = Some(o);
                    s.tab = tab;
                    s.key = Some(id.clone());
                    s.error = None;
                });
                load_tab(move |res| {
                    rowfx::spun("fw.refreshbtn", res.is_ok());
                    fw(|s| {
                        s.loading = false;
                        if let Err(e) = res {
                            s.error = Some(e);
                        }
                    });
                    render();
                });
            }
            Err(e) => {
                fw(|s| {
                    s.loading = false;
                    s.error = Some(e.to_string());
                    s.key = Some(id.clone());
                });
                render();
            }
        }
    });
}

enum Data {
    Ufw(Ufw),
    Fwd(Firewalld),
    Ipt(Iptables),
}

/// Reads the open tab; `done` gets an error text when it failed.
fn load_tab(done: impl FnOnce(Result<(), String>) + 'static) {
    let Some(id) = bar::connected() else { return done(Ok(())) };
    let Some(tab) = fw(|s| s.tab.clone()) else { return done(Ok(())) };
    let (family, table) = fw(|s| (s.family.clone(), s.table.clone()));
    let t = tab.clone();
    let id2 = id.clone();
    bar::task(
        id.clone(),
        move || -> netops::R<Data> {
            Ok(match t.as_str() {
                "ufw" => Data::Ufw(fwx::ufw(&id2)?),
                "firewalld" => Data::Fwd(fwx::firewalld(&id2)?),
                _ => Data::Ipt(fwx::iptables(&id2, &family, &table)?),
            })
        },
        move |res| {
            if fw(|s| s.tab.as_deref() != Some(&tab) || s.key.as_deref() != Some(&id)) {
                return done(Ok(()));
            }
            match res {
                Ok(Data::Ufw(u)) => fw(|s| {
                    if let Some(o) = s.overview.as_mut() {
                        o.ufw_active = u.active;
                    }
                    s.ufw = Some(u);
                }),
                Ok(Data::Fwd(d)) => fw(|s| {
                    if let Some(o) = s.overview.as_mut() {
                        o.firewalld_running = d.running;
                    }
                    if !d.zones.iter().any(|z| Some(&z.name) == s.zone.as_ref()) {
                        s.zone = if !d.default_zone.is_empty() { Some(d.default_zone.clone()) } else { d.zones.first().map(|z| z.name.clone()) };
                    }
                    s.firewalld = Some(d);
                }),
                Ok(Data::Ipt(d)) => fw(|s| s.iptables = Some(d)),
                Err(e) => return done(Err(e.to_string())),
            }
            done(Ok(()))
        },
    );
}

fn reload_tab() {
    load_tab(|res| {
        if let Err(e) = res {
            crate::views::toast_error(&e);
        }
        render();
    });
}

fn set_tab(tab: &str) {
    if fw(|s| s.tab.as_deref() == Some(tab)) {
        return;
    }
    fw(|s| {
        s.tab = Some(tab.to_string());
        s.armed = None;
    });
    remember("nativeFwTab", tab);
    render();
    reload_tab();
}

// ---------- drawing ----------

fn render() {
    if !fw(|s| s.built) {
        return;
    }
    // what was read belongs to the host it was read from
    let k = bar::connected();
    if fw(|s| s.key.is_some() && s.key != k) {
        fw(|s| {
            s.overview = None;
            s.ufw = None;
            s.firewalld = None;
            s.iptables = None;
        });
    }
    if !bar::render("fw", w("fw.offline"), w("fw.main")) {
        bar::top_action("firewall", "");
        return;
    }
    render_tabs();
    render_controls();
    render_note();
    render_table();
}

fn render_tabs() {
    let tabs = w("fw.tabs");
    ui::clear(tabs);
    let (o, tab) = fw(|s| (s.overview.clone(), s.tab.clone()));
    let Some(o) = o else { return };
    for t in o.tools() {
        let badge = match t {
            "ufw" => if o.ufw_active { "  ● on" } else { "  ○ off" },
            "firewalld" => if o.firewalld_running { "  ● on" } else { "  ○ off" },
            _ => "",
        };
        ui::add_xml(tabs, &format!(r#"<Button Text="{t}{badge}" Style="{}" OnClicked="fw.tab:{t}"/>"#, if tab.as_deref() == Some(t) { "Primary" } else { "Flat" }));
    }
}

fn dis(busy: bool) -> &'static str {
    if busy { r#" Enabled="false""# } else { "" }
}

fn render_controls() {
    let el = w("fw.controls");
    ui::clear(el);
    let (tab, busy) = fw(|s| (s.tab.clone(), s.applying.is_some()));
    let new = w("fw.new");
    let has_data = fw(|s| match tab.as_deref() {
        Some("ufw") => s.ufw.is_some(),
        Some("firewalld") => s.firewalld.as_ref().is_some_and(|d| d.running),
        Some("iptables") => s.iptables.is_some(),
        _ => false,
    });
    ui::visible(new, has_data);
    bar::enable(new, !busy);
    bar::top_action("firewall", if has_data { "+ Add rule" } else { "" });
    let d0 = dis(busy);
    let pill = |text: &str, on: bool| format!(r#"<Border Class="card" Padding="8,3" Slot.VAlign="Center"><Label Text="{}" Color="{}"/></Border>"#, esc(text), tone(if on { "good" } else { "" }));
    match tab.as_deref() {
        Some("ufw") => {
            let Some(d) = fw(|s| s.ufw.clone()) else { return };
            let mut x = pill(if d.active { "active" } else { "inactive" }, d.active);
            x.push_str(&format!(r#"<Button Name="fw.op.{op}" Text="{}" Style="{}" OnClicked="fw.op:{op}"{d0}/>"#, if d.active { "Disable" } else { "Enable" }, if d.active { "Default" } else { "Primary" }, op = if d.active { "disable" } else { "enable" }));
            if d.active {
                x.push_str(&format!(r#"<Button Name="fw.op.reload" Text="Reload" Tooltip="ufw reload" OnClicked="fw.op:reload"{d0}/>"#));
            }
            for (dir, label, cur) in [("incoming", "Incoming", &d.incoming), ("outgoing", "Outgoing", &d.outgoing), ("routed", "Routed", &d.routed)] {
                let items: Vec<String> = ["allow", "deny", "reject"].iter().map(|s| s.to_string()).collect();
                let sel = items.iter().position(|p| p == cur).unwrap_or(1);
                x.push_str(&format!(r#"<HBox Spacing="4"><Label Text="{label}" Class="dim" Slot.VAlign="Center"/>{}</HBox>"#, bar::combo(&format!("fw.default.{dir}"), &items, sel, &format!("fw.default:{dir}"))));
            }
            ui::add_xml(el, &format!(r#"<WrapBox Spacing="8">{x}</WrapBox>"#));
            for dir in ["incoming", "outgoing", "routed"] {
                bar::enable(find(el, &format!("fw.default.{dir}")), !busy);
            }
        }
        Some("firewalld") => {
            let Some(d) = fw(|s| s.firewalld.clone()) else { return };
            if !d.running {
                ui::add_xml(el, &format!(r#"<WrapBox Spacing="8">{}<Button Name="fw.op.start" Text="Start firewalld" Style="Primary" OnClicked="fw.op:start"{d0}/></WrapBox>"#, pill(&d.state, false)));
                return;
            }
            let zone_name = fw(|s| s.zone.clone()).unwrap_or_default();
            let zone = d.zones.iter().find(|z| z.name == zone_name).cloned();
            let items: Vec<String> = d.zones.iter().map(|z| format!("{}{}{}", z.name, if z.is_default { " (default)" } else { "" }, if z.active { " ●" } else { "" })).collect();
            let sel = d.zones.iter().position(|z| z.name == zone_name).unwrap_or(0);
            let mut x = pill("running", true);
            x.push_str(&format!(r#"<HBox Spacing="4"><Label Text="Zone" Class="dim" Slot.VAlign="Center"/>{}</HBox>"#, bar::combo("fw.zonepick", &items, sel, "fw.zone")));
            if let Some(z) = &zone {
                if !z.is_default {
                    x.push_str(&format!(r#"<Button Name="fw.op.default-zone" Text="Make default" Tooltip="New interfaces and connections without a zone use the default zone" OnClicked="fw.op:default-zone"{d0}/>"#));
                }
                x.push_str(&format!(r#"<Checkbox Text="Masquerade (NAT)" Checked="{}" OnChanged="fw.masq"{d0}/>"#, z.masquerade));
            }
            x.push_str(&format!(r#"<Button Name="fw.op.reload" Text="Reload" Tooltip="firewall-cmd --reload: back to the saved (permanent) settings" OnClicked="fw.op:reload"{d0}/><Button Name="fw.op.stop" Text="Stop firewalld" OnClicked="fw.op:stop"{d0}/>"#));
            ui::add_xml(el, &format!(r#"<WrapBox Spacing="8">{x}</WrapBox>"#));
            bar::enable(find(el, "fw.zonepick"), !busy);
        }
        Some("iptables") => {
            let Some(d) = fw(|s| s.iptables.clone()) else { return };
            let ipv6 = fw(|s| s.overview.as_ref().is_some_and(|o| o.ipv6));
            let (family, table) = fw(|s| (s.family.clone(), s.table.clone()));
            let mut fams = vec!["IPv4 (iptables)".to_string()];
            if ipv6 {
                fams.push("IPv6 (ip6tables)".into());
            }
            let tables: Vec<String> = fwx::TABLES.iter().map(|t| t.to_string()).collect();
            let mut x = bar::combo("fw.familypick", &fams, if family == "6" && ipv6 { 1 } else { 0 }, "fw.family");
            x.push_str(&bar::combo("fw.tablepick", &tables, fwx::TABLES.iter().position(|t| *t == table).unwrap_or(0), "fw.iptable"));
            x.push_str(&format!(r#"<Button Text="+ Chain" OnClicked="fw.op:new-chain"{d0}/>"#));
            let s = &d.saved;
            x.push_str(&format!(r#"<Button Name="fw.op.save" Text="Save{}" Style="{}" Tooltip="Write the live rules to {}" OnClicked="fw.op:save"{d0}/>"#, if s.differs { " *" } else { "" }, if s.differs { "Primary" } else { "Default" }, esc(&s.file)));
            x.push_str(&format!(r#"<Button Name="fw.op.reload" Text="Reload" Tooltip="Load {} again (iptables-restore)" OnClicked="fw.op:reload"{}/>"#, esc(&s.file), dis(busy || !s.exists)));
            ui::add_xml(el, &format!(r#"<WrapBox Spacing="8">{x}</WrapBox>"#));
            bar::enable(find(el, "fw.familypick"), !busy);
            bar::enable(find(el, "fw.tablepick"), !busy);
        }
        _ => {}
    }
}

fn render_note() {
    let note = w("fw.note");
    let mut notes: Vec<String> = Vec::new();
    fw(|s| {
        if let Some(a) = &s.applying {
            notes.push(a.clone());
        } else if let Some(e) = &s.error {
            notes.push(e.clone());
        } else if let Some(o) = s.overview.as_ref().filter(|o| o.tools().is_empty()) {
            notes.push(format!("No firewall tool found (ufw, firewalld or iptables).{}", if o.nft { " This server only has nftables (nft), which this menu does not manage." } else { "" }));
        } else if s.tab.as_deref() == Some("iptables") {
            if let (Some(d), Some(o)) = (&s.iptables, &s.overview) {
                if o.ufw_active {
                    notes.push("ufw is on: it rewrites these rules on reload, so change them in the ufw tab.".into());
                }
                if o.firewalld_running {
                    notes.push("firewalld is running: manage the firewall in its tab; rules added here are lost when it reloads.".into());
                }
                let sv = &d.saved;
                notes.push(if sv.exists { format!("Saved file: {}{}", sv.file, if sv.differs { " — the live rules have unsaved changes." } else { " (matches the live rules)." }) } else { format!("Not saved yet. Save writes {}.", sv.file) });
                if sv.persist == "none" {
                    notes.push("Nothing on this server loads that file at boot; install iptables-persistent (Debian/Ubuntu) or iptables-services (RHEL) for that.".into());
                }
            }
        } else if s.tab.as_deref() == Some("firewalld") {
            if let Some(d) = s.firewalld.as_ref().filter(|d| d.running) {
                if let Some(z) = d.zones.iter().find(|z| Some(&z.name) == s.zone.as_ref()) {
                    notes.push(format!("Zone {}: target {} · interfaces {}{}. Changes apply now and are saved (permanent).", z.name, if z.target.is_empty() { "default" } else { &z.target }, if z.interfaces.is_empty() { "-".into() } else { z.interfaces.join(", ") }, if z.is_default { " · default zone" } else { "" }));
                }
            }
        }
        if !s.safety && s.applying.is_none() {
            notes.push("Safety net off: a change that locks you out stays.".into());
        }
    });
    ui::visible(note, !notes.is_empty());
    ui::set_text(note, &notes.join("  "));
    let kind = fw(|s| if s.applying.is_some() { "warn" } else if s.error.is_some() { "bad" } else { "" });
    ui::set_attr(note, "Color", tone(kind));
}

fn matches(q: &str, text: &str) -> bool {
    let t = text.to_lowercase();
    q.to_lowercase().split_whitespace().all(|w| t.contains(w))
}

fn action_tone(a: &str) -> &'static str {
    match a {
        "allow" | "ACCEPT" => "good",
        "limit" => "yellow",
        "deny" | "DROP" => "bad",
        "reject" | "REJECT" => "orange",
        "RETURN" => "info",
        "LOG" => "violet",
        "MASQUERADE" | "SNAT" | "DNAT" | "REDIRECT" => "cyan",
        _ => "",
    }
}

fn empty(text: &str) -> String {
    format!(r#"<Border Class="card" Padding="18"><Label Class="dim" Wrap="true" Text="{}"/></Border>"#, esc(text))
}

fn delete_button(key: &str, act: &str, busy: bool) -> String {
    let armed = fw(|s| s.armed.as_deref() == Some(key));
    format!(r#"<Button Text="{}" Class="danger" Style="{}" OnClicked="fw.row:{act}:{}"{}/>"#, if armed { "Sure?" } else { "Delete" }, if armed { "Primary" } else { "Flat" }, esc(key), dis(busy))
}

/// A rule's card; `id` is its bulk id (the checkbox, the "selected" look).
fn row(left: &str, key: &str, busy: bool, id: &str) -> String {
    let quick = rowfx::quick_xml("fw.r:", key, &format!("{}{}", rowfx::quick_button("\u{f0c5}", "Copy the rule", &format!("fw.row:copy:{key}")), rowfx::quick_button("\u{22ef}", "More actions (or right-click the rule)", &format!("fw.ctx:{key}"))));
    format!(
        r#"<Border Name="fw.r:{k}" Class="{class}" Padding="10,6"><HBox Spacing="8">{check}<WrapBox Spacing="8" Slot.Fill="1">{left}</WrapBox>{quick}<Button Text="Edit" Style="Flat" Tooltip="Edit the rule" OnClicked="fw.row:edit:{k}"{}/>{}</HBox></Border>"#,
        dis(busy),
        delete_button(key, "delete", busy),
        k = esc(key),
        class = bulk::card_class(BULK, id),
        check = bulk::check_xml(BULK, id),
    )
}

fn pill(text: &str, kind: &str) -> String {
    format!(r#"<Label Text="{}" Color="{}" MinWidth="58" Slot.VAlign="Center"/>"#, esc(text), tone(kind))
}

fn code(text: &str) -> String {
    format!(r#"<Label Class="mono" Text="{}" Selectable="true" Wrap="true" Slot.VAlign="Center"/>"#, esc(text))
}

/// The sort dropdown of the rules (src/views/sort.rs). The order of the rules is the order the firewall checks them
/// in, so "Rule order" is the default; the other orders only change how they are shown (the numbers stay).
const SORT_KEY: &str = "firewall.rules";
const SORT_MODES: [Mode; 4] = [Mode::Manual, Mode::NameAsc, Mode::NameDesc, Mode::Kind];
const SORT_LABELS: [(Mode, &str); 4] = [(Mode::Manual, "Rule order"), (Mode::NameAsc, "Rule A–Z"), (Mode::NameDesc, "Rule Z–A"), (Mode::Kind, "Action")];

fn sort_mode() -> Mode {
    sort::mode(SORT_KEY, &SORT_MODES)
}

/// The dropdown, with "Rule order" (the first order: the default) chosen until the user picks another order.
fn add_sort_dropdown() {
    sort::add_to_with(w("fw.sortbox"), SORT_KEY, &SORT_MODES, &SORT_LABELS, render);
}

/// The action of a ufw rule (allow, deny, ...), for the "Action" order.
fn ufw_action(text: &str) -> String {
    fwx::parse_ufw_form(text).map(|f| f.action).or_else(|| fwx::split_args(text).ok().and_then(|a| a.first().cloned())).unwrap_or_default()
}

fn render_table() {
    let table = w("fw.table");
    ui::clear(table);
    // the rules of the bulk selection: every rule of the tab (id, label), the ones shown, row key -> id
    let mut all: Vec<(String, String)> = Vec::new();
    let mut shown_ids: Vec<String> = Vec::new();
    let mut cards: Vec<(String, String)> = Vec::new();
    let finish = |all: Vec<(String, String)>, shown: Vec<String>, cards: &[(String, String)]| {
        let any = !shown.is_empty();
        bulk::update(BULK, all, shown);
        bulk::draw_bar(BULK, w("fw.bulk"));
        ui::visible(w("fw.bulk"), any);
        let t = w("fw.table");
        for (key, id) in cards {
            let card = find(t, &format!("fw.r:{key}"));
            if card == R_INVALID_ID {
                continue;
            }
            // a click toggles the rule while something is selected (Ctrl+click always); the rest stays rowfx's
            let click = bulk::card_click(BULK, id);
            crate::remote::lively::on_event(card, move |e| {
                if e.type_ == R_EVENT_MOUSE_DOWN && e.button == R_MOUSE_LEFT && e.clicks < 2 && !crate::remote::lively::on_control(e.target, card) && click(e) {
                    return true;
                }
                rowfx::row_event_of(card, e)
            });
        }
    };
    let (tab, query, busy, _loading, error) = fw(|s| (s.tab.clone(), s.query.clone(), s.applying.is_some(), s.loading, s.error.clone()));
    let has = fw(|s| match tab.as_deref() {
        Some("ufw") => s.ufw.is_some(),
        Some("firewalld") => s.firewalld.is_some(),
        Some("iptables") => s.iptables.is_some(),
        _ => false,
    });
    if !has {
        let no_tool = fw(|s| s.overview.as_ref().is_some_and(|o| o.tools().is_empty()));
        if error.is_none() && !no_tool {
            // shimmering rows while the rules are read
            return crate::views::motion::skeleton(table, 4);
        }
        let text = if let Some(e) = error { e } else { "No firewall tool on this server.".into() };
        ui::add_xml(table, &empty(&text));
        return finish(all, shown_ids, &cards);
    }
    let mut xml = String::new();
    match tab.as_deref() {
        Some("ufw") => {
            let d = fw(|s| s.ufw.clone()).unwrap_or_default();
            all = d.rules.iter().map(|r| (fwx::ufw_id(r), fwx::ufw_body(&r.text))).collect();
            if d.rules.is_empty() {
                ui::add_xml(table, &empty(&format!("No rules yet. Click + Add rule{}.", if d.active { "" } else { ", allow SSH first, then Enable" })));
                return finish(all, shown_ids, &cards);
            }
            let mut shown: Vec<_> = d.rules.iter().filter(|r| matches(&query, &r.text)).collect();
            let keys = sort::Keys::new(|r: &&fwx::UfwRule| fwx::ufw_body(&r.text)).kind(|r: &&fwx::UfwRule| ufw_action(&r.text));
            sort::apply(&mut shown, sort_mode(), &keys);
            for r in shown {
                let f = fwx::parse_ufw_form(&r.text);
                let action = f.as_ref().map(|f| f.action.clone()).or_else(|| fwx::split_args(&r.text).ok().and_then(|a| a.first().cloned())).unwrap_or_default();
                let mut left = format!(r#"<Label Class="muted" Text="{}" MinWidth="22" Slot.VAlign="Center"/>{}"#, r.index, pill(&action, action_tone(&action)));
                if let Some(f) = f.as_ref().filter(|f| f.direction == "out" || !f.iface.is_empty()) {
                    left.push_str(&format!(r#"<Label Class="dim" Text="{}{}" Slot.VAlign="Center"/>"#, esc(&f.direction), if f.iface.is_empty() { String::new() } else { format!(" on {}", esc(&f.iface)) }));
                }
                left.push_str(&code(&fwx::ufw_body(&r.text)));
                if let Some(c) = f.as_ref().map(|f| f.comment.clone()).filter(|c| !c.is_empty()) {
                    left.push_str(&format!(r#"<Label Class="muted" Text="{}" Slot.VAlign="Center"/>"#, esc(&c)));
                }
                let (key, id) = (format!("u{}", r.index), fwx::ufw_id(r));
                xml.push_str(&row(&left, &key, busy, &id));
                shown_ids.push(id.clone());
                cards.push((key, id));
            }
        }
        Some("firewalld") => {
            let d = fw(|s| s.firewalld.clone()).unwrap_or_default();
            if !d.running {
                ui::add_xml(table, &empty("firewalld is not running. Start it to see and change its zones."));
                return finish(all, shown_ids, &cards);
            }
            let zone = fw(|s| s.zone.clone()).unwrap_or_default();
            let items = d.zones.iter().find(|z| z.name == zone).map(|z| z.items()).unwrap_or_default();
            all = items.iter().map(|(k, v)| (fwx::fwd_id(k, v), format!("{} {v}", fwx::kind_label(k)))).collect();
            if items.is_empty() {
                ui::add_xml(table, &empty("Nothing allowed in this zone yet. Click + Add rule."));
                return finish(all, shown_ids, &cards);
            }
            let mut shown: Vec<(usize, &(&str, String))> = items.iter().enumerate().filter(|(_, (kind, value))| matches(&query, &format!("{} {value}", fwx::kind_label(kind)))).collect();
            let keys = sort::Keys::new(|x: &(usize, &(&str, String))| x.1 .1.clone()).kind(|x: &(usize, &(&str, String))| fwx::kind_label(x.1 .0).to_string());
            sort::apply(&mut shown, sort_mode(), &keys);
            for (i, (kind, value)) in shown {
                let left = format!("{}{}", pill(fwx::kind_label(kind), if *kind == "rich-rule" { "violet" } else { "good" }), code(value));
                let (key, id) = (format!("f{i}"), fwx::fwd_id(kind, value));
                xml.push_str(&row(&left, &key, busy, &id));
                shown_ids.push(id.clone());
                cards.push((key, id));
            }
        }
        _ => {
            let d = fw(|s| s.iptables.clone()).unwrap_or_default();
            let table_name = fw(|s| s.table.clone());
            for (ci, c) in d.chains.iter().enumerate() {
                // the bulk ids of the chain's rules, by rule number
                let ids: std::collections::HashMap<usize, String> = c.rules.iter().map(|r| r.num).zip(fwx::ipt_ids(c)).collect();
                all.extend(c.rules.iter().map(|r| (ids[&r.num].clone(), format!("{} {}", c.name, r.spec))));
                let mut rules: Vec<_> = c.rules.iter().filter(|r| matches(&query, &format!("{} {}", c.name, r.spec))).collect();
                let keys = sort::Keys::new(|r: &&fwx::IptRule| r.spec.clone()).kind(|r: &&fwx::IptRule| r.target.clone());
                sort::apply(&mut rules, sort_mode(), &keys);
                if !query.is_empty() && rules.is_empty() && !matches(&query, &c.name) {
                    continue;
                }
                let policy = if c.builtin {
                    match c.policy.as_deref() {
                        Some(p @ ("ACCEPT" | "DROP")) if table_name == "filter" => bar::combo(&format!("fw.pol.{ci}"), &["ACCEPT".to_string(), "DROP".into()], if p == "DROP" { 1 } else { 0 }, &format!("fw.policy:{}", c.name)),
                        p => format!(r#"<Label Class="muted" Text="policy {}" Slot.VAlign="Center"/>"#, esc(p.unwrap_or("-"))),
                    }
                } else {
                    r#"<Label Class="dim" Text="your chain" Slot.VAlign="Center"/>"#.to_string()
                };
                let head = format!(r#"<Label Text="{}" TextSize="15" Slot.VAlign="Center"/>{policy}<Label Class="muted" Text="{} rule{}" Slot.VAlign="Center"/>"#, esc(&c.name), c.rules.len(), if c.rules.len() == 1 { "" } else { "s" });
                let key = format!("c{ci}");
                let del = if c.builtin { String::new() } else { delete_button(&key, "delete-chain", busy) };
                xml.push_str(&format!(r#"<Border Name="fw.r:{key}" Class="panel" Padding="10,6"><HBox Spacing="8"><WrapBox Spacing="8" Slot.Fill="1">{head}</WrapBox><Button Text="+ Rule" Style="Flat" OnClicked="fw.row:add-in:{key}"{}/>{del}</HBox></Border>"#, dis(busy)));
                if rules.is_empty() {
                    xml.push_str(r#"<Label Class="muted" Text="No rules." Slot.Padding="12,0"/>"#);
                }
                for r in rules {
                    let left = format!(r#"<Label Class="muted" Text="{}" MinWidth="22" Slot.VAlign="Center"/>{}{}"#, r.num, pill(if r.target.is_empty() { "-" } else { &r.target }, action_tone(&r.target)), code(&r.spec));
                    let (key, id) = (format!("i{ci}.{}", r.num), ids[&r.num].clone());
                    xml.push_str(&row(&left, &key, busy, &id));
                    shown_ids.push(id.clone());
                    cards.push((key, id));
                }
            }
            if xml.is_empty() {
                xml = empty("Nothing matches.");
            }
        }
    }
    ui::add_xml(table, &format!(r#"<VBox Spacing="6">{xml}</VBox>"#));
    rowfx::wire_rows(table, "fw.r:", row_menu);
    finish(all, shown_ids, &cards);
    if busy {
        if let Some(d) = fw(|s| s.iptables.clone()) {
            for ci in 0..d.chains.len() {
                let c = find(table, &format!("fw.pol.{ci}"));
                if c != R_INVALID_ID {
                    bar::enable(c, false);
                }
            }
        }
    }
}

// ---------- bulk delete (src/views/bulk.rs; one change for all: netops::firewall::change_batch) ----------

const BULK: &str = "fw.rules";

/// The rule of a bulk id in what was read last: (tool, text shown, whether it lets SSH in).
fn bulk_rule(id: &str) -> Option<(String, bool)> {
    let tab = fw(|s| s.tab.clone())?;
    let port = bar::connected().map(|h| if host::is_local(&h) { 22 } else { host::server_port(&h) }).unwrap_or(22);
    match tab.as_str() {
        "ufw" => {
            let d = fw(|s| s.ufw.clone())?;
            let r = d.rules.iter().find(|r| fwx::ufw_id(r) == id)?.clone();
            let ssh = fwx::allows_ssh(std::slice::from_ref(&r), port);
            Some((r.text, ssh))
        }
        "firewalld" => {
            let d = fw(|s| s.firewalld.clone())?;
            let zone = fw(|s| s.zone.clone()).unwrap_or_default();
            let (k, v) = d.zones.iter().find(|z| z.name == zone)?.items().into_iter().find(|(k, v)| fwx::fwd_id(k, v) == id)?;
            let ssh = (k == "service" && v == "ssh") || (k == "port" && v == format!("{port}/tcp"));
            Some((format!("{} {v}", fwx::kind_label(k)), ssh))
        }
        _ => {
            let d = fw(|s| s.iptables.clone())?;
            for c in &d.chains {
                if let Some(r) = c.rules.iter().zip(fwx::ipt_ids(c)).find(|(_, i)| i == id).map(|(r, _)| r.clone()) {
                    let ssh = r.target == "ACCEPT" && (r.spec.contains(&format!("--dport {port} ")) || r.spec.ends_with(&format!("--dport {port}")));
                    return Some((format!("{} {}", c.name, r.spec), ssh));
                }
            }
            None
        }
    }
}

/// What the batch runs on: the tool of the tab with what was read of it (each id is resolved to its single delete
/// in the run's thread), the safety switch; the note says it is applying meanwhile.
fn prepare_batch() -> Result<BatchWorker, String> {
    let id = bar::connected().ok_or("Not connected.")?;
    if fw(|s| s.applying.is_some()) {
        return Err("Another change is being applied: wait for it.".into());
    }
    let (tab, safety, zone) = fw(|s| (s.tab.clone().unwrap_or_default(), s.safety, s.zone.clone().unwrap_or_default()));
    let (ufw, fwd, ipt) = fw(|s| (s.ufw.clone(), s.firewalld.clone(), s.iptables.clone()));
    fw(|s| s.applying = Some(if safety { "Deleting rules: applying, then checking that a new SSH login still works...".to_string() } else { "Deleting rules: applying...".to_string() }));
    render_note();
    Ok(Box::new(move |ids: &[String], _o: &bulk::Opts| {
        let resolved = match tab.as_str() {
            "ufw" => ufw.map(|d| fwx::resolve_ufw(&d, ids)),
            "firewalld" => fwd.map(|d| fwx::resolve_firewalld(&d, &zone, ids)),
            _ => ipt.map(|d| fwx::resolve_iptables(&d, ids)),
        }
        .unwrap_or_default();
        let mut out: Vec<(String, Result<String, String>)> = Vec::new();
        let mut items = Vec::new();
        for (k, b) in resolved {
            match b {
                Ok(b) => items.push((k, b)),
                Err(e) => out.push((k, Err(e))),
            }
        }
        // sudo asked at most once (the change has not started when it is asked for)
        let mut asked = false;
        let res = loop {
            match fwx::change_batch(&id, &tab, items.clone(), safety) {
                Err(netops::Fail::Sudo(m)) if !asked => {
                    asked = true;
                    let (tx, rx) = std::sync::mpsc::channel();
                    let id2 = id.clone();
                    rt::post(move || bar::ask_sudo(&id2, &m, move |ok| {
                        let _ = tx.send(ok);
                    }));
                    if !rx.recv().unwrap_or(false) {
                        break Err("Cancelled: this needs root.".to_string());
                    }
                }
                other => break other.map_err(|e| e.to_string()),
            }
        };
        match res {
            Ok((outcome, r)) => {
                *BATCH_OUTCOME.lock().unwrap() = Some((outcome.check, outcome.message));
                out.extend(r);
            }
            Err(e) => out.extend(items.into_iter().map(|(k, _)| (k, Err(e.clone())))),
        }
        out
    }))
}

/// How the last batch ended (kept / reverted / pending, and what to tell), for the menu once the run is over.
static BATCH_OUTCOME: std::sync::Mutex<Option<(&'static str, String)>> = std::sync::Mutex::new(None);

fn after_batch() {
    fw(|s| s.applying = None);
    if let Some((check, message)) = BATCH_OUTCOME.lock().unwrap().take() {
        if check == "reverted" || check == "pending" {
            bar::ask(if check == "reverted" { "Change undone" } else { "Locked out" }, &message, &[]);
        }
    }
    load_tab(|r| {
        if let Err(e) = r {
            crate::views::toast_error(&e);
        }
        render();
    });
}

fn register_bulk() {
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The rules are removed in one change, and checked once at the end.")
        .applies(|id, _| bulk_rule(id).map(|_| ()).ok_or_else(|| "gone".to_string()))
        .warn(|id, _| bulk_rule(id).filter(|r| r.1).map(|_| "lets SSH in: without it you may be locked out".to_string()))
        .notes(|ids, _| {
            if ids.is_empty() {
                return Vec::new();
            }
            vec![if fw(|s| s.safety) { format!("Safety net on: if a new SSH login fails afterwards, all {} come back.", ids.len()) } else { "Safety net off: a delete that locks you out stays.".to_string() }]
        })
        .batch(|_| prepare_batch());
    bulk::register(BULK, List::new("rule", "rules").action(delete).redraw(render_table).done(|_| after_batch()));
}

// ---------- changes ----------

/// Runs one change; `done` gets the outcome or the error text (a dialog shows it), after the tab was read again.
fn apply(tool: &str, op: &str, body: Body, label: String, done: impl FnOnce(Result<Outcome, String>) + 'static) {
    let Some(id) = bar::connected() else { return };
    let safety = fw(|s| s.safety);
    fw(|s| s.applying = Some(if safety { format!("{label}: applying, then checking that a new SSH login still works...") } else { format!("{label}: applying...") }));
    render();
    let (tool2, op2, id2) = (tool.to_string(), op.to_string(), id.clone());
    let tool_owned = tool.to_string();
    bar::task(id.clone(), move || fwx::change(&id2, &tool2, &op2, &body, safety), move |res| {
        fw(|s| s.applying = None);
        let res = res.map_err(|e| e.to_string());
        if let Ok(o) = &res {
            match o.check {
                "kept" => crate::views::toast(&format!("{label}. {}", o.message)),
                "off" => crate::views::toast(&format!("{label}: done")),
                c => {
                    bar::ask(if c == "reverted" { "Change undone" } else { "Locked out" }, &format!("{label}\n\n{}", o.message), &[]);
                }
            }
        }
        let after = move || {
            render();
            done(res);
        };
        load_tab(move |r| {
            if let Err(e) = r {
                crate::views::toast_error(&e);
            }
            let id = bar::connected();
            match id {
                Some(id) if tool_owned != "iptables" => {
                    let id2 = id.clone();
                    bar::task(id.clone(), move || fwx::overview(&id2), move |o| {
                        if let Ok(o) = o {
                            fw(|s| s.overview = Some(o));
                        }
                        after();
                    });
                }
                _ => after(),
            }
        });
    });
}

fn run(tool: &str, op: &str, body: Body, label: String) {
    // the button of the change (Enable, Reload, Save...) spins while it applies
    let button = format!("fw.op.{op}");
    let spins = find(app::window(), &button) != R_INVALID_ID;
    if spins {
        let working = match op {
            "enable" => "Enabling…",
            "disable" => "Disabling…",
            "reload" => "Reloading…",
            "save" => "Saving…",
            "start" => "Starting…",
            "stop" => "Stopping…",
            _ => "Applying…",
        };
        rowfx::spin(app::window(), &button, working);
    }
    apply(tool, op, body, label, move |res| {
        if spins {
            rowfx::spun(&button, res.is_ok());
        }
        if let Err(e) = res {
            if e.contains('\n') {
                bar::show_text("Not changed", "", &e, &[]);
            } else {
                crate::views::toast_error(&e);
            }
        }
    });
}

fn op_click(op: &str) {
    let Some(id) = bar::connected() else { return };
    let tab = fw(|s| s.tab.clone()).unwrap_or_default();
    match (tab.as_str(), op) {
        ("ufw", "enable") => {
            let Some(d) = fw(|s| s.ufw.clone()) else { return };
            let port = if host::is_local(&id) { 22 } else { host::server_port(&id) };
            if d.incoming != "allow" && !fwx::allows_ssh(&d.rules, port) {
                let add = format!("Allow {port}/tcp, then enable");
                let r = bar::ask("Allow SSH first?", &format!("No rule allows SSH (port {port}) and incoming connections are {} by default, so turning ufw on would lock you out.", d.incoming), &[(&add, "add", "Primary"), ("Enable anyway", "anyway", "danger")]);
                match r.as_deref() {
                    None => return,
                    Some("add") => {
                        let body = Body { text: format!("allow {port}/tcp comment 'SSH (added by Neximus)'"), ..Default::default() };
                        apply("ufw", "add", body, format!("Allow {port}/tcp"), |res| match res {
                            Ok(_) => run("ufw", "enable", Body::default(), "Enable ufw".into()),
                            Err(e) => crate::views::toast_error(&e),
                        });
                        return;
                    }
                    _ => {}
                }
            }
            run("ufw", "enable", Body::default(), "Enable ufw".into());
        }
        ("ufw", "disable") => {
            if bar::ask("Turn ufw off?", "Every port is open again until you enable it.", &[("Disable", "yes", "danger")]).is_some() {
                run("ufw", "disable", Body::default(), "Disable ufw".into());
            }
        }
        ("ufw", "reload") => run("ufw", "reload", Body::default(), "Reload ufw".into()),
        ("firewalld", "start") => run("firewalld", "start", Body::default(), "Start firewalld".into()),
        ("firewalld", "stop") => {
            if bar::ask("Stop firewalld?", "It stops and won't start at boot; the server has no firewall until you start it again.", &[("Stop", "yes", "danger")]).is_some() {
                run("firewalld", "stop", Body::default(), "Stop firewalld".into());
            }
        }
        ("firewalld", "reload") => run("firewalld", "reload", Body::default(), "Reload firewalld".into()),
        ("firewalld", "default-zone") => {
            let zone = fw(|s| s.zone.clone()).unwrap_or_default();
            run("firewalld", "default-zone", Body { zone: zone.clone(), ..Default::default() }, format!("Default zone: {zone}"));
        }
        ("iptables", op) => {
            let (family, table) = fw(|s| (s.family.clone(), s.table.clone()));
            let Some(d) = fw(|s| s.iptables.clone()) else { return };
            let at = Body { family: family.clone(), table: table.clone(), ..Default::default() };
            match op {
                "save" => run("iptables", "save", at, format!("Saved to {}", d.saved.file)),
                "reload" => {
                    let msg = format!("The live {} rules are replaced by {}. Rules added since it was saved (also by Docker or other tools) are gone until they add them again.", if family == "6" { "IPv6" } else { "IPv4" }, d.saved.file);
                    if bar::ask("Reload the saved rules?", &msg, &[("Reload", "yes", "danger")]).is_some() {
                        run("iptables", "reload", at, "Reload saved rules".into());
                    }
                }
                "new-chain" => {
                    let Some(name) = crate::views::prompt("New chain", &format!("A new chain in the {table} table. Jump to it from a rule with target set to its name."), "") else { return };
                    let name = name.trim().to_string();
                    if !name.is_empty() {
                        run("iptables", "new-chain", Body { chain: name.clone(), ..at }, format!("Chain {name}"));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Delete asks with a second click within 3 seconds.
fn arm(key: &str) -> bool {
    if fw(|s| s.armed.as_deref() == Some(key)) {
        fw(|s| s.armed = None);
        return true;
    }
    fw(|s| s.armed = Some(key.to_string()));
    let k = key.to_string();
    rt::later(3.0, move || {
        if fw(|s| s.armed.as_deref() == Some(&k)) {
            fw(|s| s.armed = None);
            render_table();
        }
    });
    render_table();
    false
}

/// The text of a row (what Copy puts on the clipboard).
fn row_text(key: &str) -> Option<String> {
    let tab = fw(|s| s.tab.clone()).unwrap_or_default();
    if let Some(n) = key.strip_prefix('u').and_then(|n| n.parse::<usize>().ok()) {
        return fw(|s| s.ufw.as_ref().and_then(|d| d.rules.iter().find(|r| r.index == n).map(|r| r.text.clone())));
    }
    if let Some(i) = key.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()) {
        let zone = fw(|s| s.zone.clone()).unwrap_or_default();
        return fw(|s| s.firewalld.as_ref().and_then(|d| d.zones.iter().find(|z| z.name == zone)).and_then(|z| z.items().get(i).map(|(_, v)| v.clone())));
    }
    if tab != "iptables" {
        return None;
    }
    let d = fw(|s| s.iptables.clone())?;
    let rest = key.strip_prefix('i')?;
    let (c, n) = rest.split_once('.')?;
    let c = d.chains.get(c.parse::<usize>().ok()?)?;
    c.rules.iter().find(|r| Some(r.num) == n.parse().ok()).map(|r| r.line.clone())
}

/// The right-click menu of a rule (or of a chain of iptables): the actions of its buttons, and Copy.
fn row_menu(key: &str) -> rowfx::Items {
    let busy = fw(|s| s.applying.is_some());
    let a = |act: &str| if busy { String::new() } else { format!("fw.row:{act}:{key}") };
    if key.starts_with('c') {
        let ci = key[1..].parse::<usize>().ok();
        let chain = ci.and_then(|i| fw(|s| s.iptables.as_ref().and_then(|d| d.chains.get(i).cloned())));
        let Some(c) = chain else { return Vec::new() };
        let mut items = vec![rowfx::item(&format!("Chain {}", c.name), String::new()), rowfx::sep(), rowfx::item("+ Rule in this chain…", a("add-in"))];
        if !c.builtin {
            items.push(rowfx::sep());
            items.push(rowfx::item("\u{f1f8}  Delete the chain…", a("delete-ask-chain")));
        }
        return items;
    }
    let text = row_text(key).unwrap_or_default();
    let short: String = text.chars().take(48).collect();
    vec![
        rowfx::item(if short.is_empty() { "Rule" } else { &short }, String::new()),
        rowfx::sep(),
        rowfx::item("\u{f040}  Edit…", a("edit")),
        rowfx::item("Copy the rule", format!("fw.row:copy:{key}")),
        rowfx::sep(),
        rowfx::item("\u{f1f8}  Delete…", a("delete-ask")),
    ]
}

fn row_action(act: &str, key: &str) {
    if act == "copy" {
        if let Some(t) = row_text(key) {
            ui::clipboard_set(&t);
            crate::views::toast("Rule copied");
        }
        return;
    }
    if bar::connected().is_none() || fw(|s| s.applying.is_some()) {
        return;
    }
    // from the right-click menu: one question instead of the button's second click
    if act == "delete-ask" || act == "delete-ask-chain" {
        let what = row_text(key).unwrap_or_else(|| key.to_string());
        let (title, msg) = if act == "delete-ask" { ("Delete this rule?", format!("{what}\n\nThe rule is removed from the firewall now.")) } else { ("Delete this chain?", "The chain and its rules are removed now.".to_string()) };
        if bar::ask(title, &msg, &[("Delete", "yes", "danger")]).is_some() {
            fw(|s| s.armed = Some(key.to_string()));
            row_action(if act == "delete-ask" { "delete" } else { "delete-chain" }, key);
        }
        return;
    }
    let tab = fw(|s| s.tab.clone()).unwrap_or_default();
    if tab == "ufw" {
        let Some(rule) = key.strip_prefix('u').and_then(|n| n.parse::<usize>().ok()).and_then(|n| fw(|s| s.ufw.as_ref().and_then(|d| d.rules.iter().find(|r| r.index == n).cloned()))) else { return };
        if act == "edit" {
            return open_dialog(What { ufw: Some(rule), ..Default::default() });
        }
        if act == "delete" && arm(key) {
            run("ufw", "delete", Body { old: rule.text.clone(), ..Default::default() }, format!("Delete rule {}", rule.index));
        }
        return;
    }
    if tab == "firewalld" {
        let zone = fw(|s| s.zone.clone()).unwrap_or_default();
        let Some(i) = key.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()) else { return };
        let Some((kind, value)) = fw(|s| s.firewalld.as_ref().and_then(|d| d.zones.iter().find(|z| z.name == zone)).and_then(|z| z.items().get(i).cloned())) else { return };
        if act == "edit" {
            return open_dialog(What { kind: Some(kind.to_string()), value: Some(value), ..Default::default() });
        }
        if act == "delete" && arm(key) {
            run("firewalld", "delete", Body { zone, kind: kind.into(), old: value.clone(), ..Default::default() }, format!("Remove {} {value}", fwx::kind_label(kind).to_lowercase()));
        }
        return;
    }
    let Some(d) = fw(|s| s.iptables.clone()) else { return };
    let (ci, num) = match key.strip_prefix('c') {
        Some(c) => (c.parse::<usize>().ok(), None),
        None => {
            let Some(rest) = key.strip_prefix('i') else { return };
            let (c, n) = rest.split_once('.').unwrap_or((rest, ""));
            (c.parse().ok(), n.parse::<usize>().ok())
        }
    };
    let Some(c) = ci.and_then(|i| d.chains.get(i)).cloned() else { return };
    let at = Body { family: d.family.clone(), table: d.table.clone(), chain: c.name.clone(), ..Default::default() };
    if act == "add-in" {
        return open_dialog(What { chain: Some(c.name.clone()), ..Default::default() });
    }
    if act == "delete-chain" {
        if arm(key) {
            run("iptables", "delete-chain", at, format!("Delete chain {}", c.name));
        }
        return;
    }
    let Some(r) = num.and_then(|n| c.rules.iter().find(|r| r.num == n)).cloned() else { return };
    if act == "edit" {
        return open_dialog(What { chain: Some(c.name.clone()), ipt: Some(r), ..Default::default() });
    }
    if act == "delete" && arm(key) {
        run("iptables", "delete", Body { num: r.num as i64, old: r.line.clone(), ..at }, format!("Delete {} rule {}", c.name, r.num));
    }
}

// ---------- the Add / Edit dialog: its fields depend on the tab ----------

#[derive(Default, Clone)]
struct What {
    ufw: Option<fwx::UfwRule>,
    kind: Option<String>,
    value: Option<String>,
    chain: Option<String>,
    ipt: Option<fwx::IptRule>,
}

fn field(label: &str, inner: &str) -> String {
    format!(r#"<VBox Spacing="3" MinWidth="150"><Label Class="dim" Text="{}"/>{inner}</VBox>"#, esc(label))
}

fn input(name: &str, value: &str, placeholder: &str, enabled: bool) -> String {
    format!(r#"<TextInput Name="{name}" Text="{}" Placeholder="{}" MinWidth="150"{}/>"#, esc(value), esc(placeholder), dis(!enabled))
}

fn sel(name: &str, items: &[&str], value: &str, enabled: bool, action: &str) -> String {
    let list: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    let i = items.iter().position(|x| *x == value).unwrap_or(0);
    let x = bar::combo(name, &list, i, action);
    if enabled { x } else { x.replacen("<ComboBox ", r#"<ComboBox Enabled="false" "#, 1) }
}

fn grid(cells: &[String]) -> String {
    format!(r#"<WrapBox Spacing="10">{}</WrapBox>"#, cells.join(""))
}

struct Dlg {
    tab: String,
    what: What,
    text_edited: bool,
    syncing: bool,
}

fn open_dialog(what: What) {
    if bar::connected().is_none() {
        return;
    }
    let tab = fw(|s| s.tab.clone()).unwrap_or_default();
    let has = fw(|s| match tab.as_str() {
        "ufw" => s.ufw.is_some(),
        "firewalld" => s.firewalld.as_ref().is_some_and(|d| d.running),
        "iptables" => s.iptables.is_some(),
        _ => false,
    });
    if !has || fw(|s| s.applying.is_some()) {
        return;
    }
    let edit = what.ufw.is_some() || what.value.is_some() || what.ipt.is_some();
    let sync = "nx.btn:sync";
    let mut hint = String::new();
    let (title, fields, text_only): (String, String, bool) = match tab.as_str() {
        "ufw" => {
            let d = fw(|s| s.ufw.clone()).unwrap_or_default();
            let parsed = what.ufw.as_ref().and_then(|r| fwx::parse_ufw_form(&r.text));
            let f = parsed.clone().unwrap_or(UfwForm { action: "allow".into(), direction: "in".into(), proto: "tcp".into(), ..Default::default() });
            let text_only = what.ufw.is_some() && parsed.is_none();
            let on = !text_only;
            let mut apps = vec!["-"];
            apps.extend(d.apps.iter().map(String::as_str));
            let dirs = ["in (to this server)", "out (from this server)"];
            let fields = [
                grid(&[field("Action", &sel("fwd.action", fwx::UFW_ACTIONS, &f.action, on, sync)), field("Direction", &sel("fwd.direction", &dirs, dirs[(f.direction == "out") as usize], on, sync)), field("Interface (optional)", &input("fwd.iface", &f.iface, "e.g. eth0", on))]),
                grid(&[field("Port(s)", &input("fwd.port", &f.port, "22, 80,443 or 6000:6007", on)), field("Protocol", &sel("fwd.proto", &["tcp", "udp", "any"], &f.proto, on, sync)), field("Or an app profile", &sel("fwd.app", &apps, if f.app.is_empty() { "-" } else { &f.app }, on, sync))]),
                grid(&[field("From (empty: anywhere)", &input("fwd.from", &f.from, "e.g. 203.0.113.5 or 10.0.0.0/8", on)), field("From port (optional)", &input("fwd.fromPort", &f.from_port, "", on)), field("To (empty: any)", &input("fwd.to", &f.to, "an address of this server", on))]),
                grid(&[field("Comment", &input("fwd.comment", &f.comment, "", on)), field(if edit { "Position (stays where it is)" } else { "Position (empty: at the end)" }, &input("fwd.position", "", "e.g. 1 = first", !edit && on))]),
                field("Rule (what runs after ufw; you can also type it here)", &input("fwd.text", &what.ufw.as_ref().map(|r| r.text.clone()).unwrap_or_default(), "", true)),
            ]
            .join("");
            hint = if text_only { "This rule uses options the form does not have: edit it as text.".into() } else { "limit allows a connection but blocks an address that opens 6 or more in 30 seconds (good for SSH).".into() };
            (what.ufw.as_ref().map(|r| format!("Edit ufw rule {}", r.index)).unwrap_or_else(|| "New ufw rule".into()), fields, text_only)
        }
        "firewalld" => {
            let zone = fw(|s| s.zone.clone()).unwrap_or_default();
            let kind = what.kind.clone().unwrap_or_else(|| "service".into());
            let kinds: Vec<&str> = fwx::FWD_KINDS.iter().map(|k| k.label).collect();
            let fields = format!(r#"{}<VBox Name="fwd.kindfields" Spacing="8"/>"#, field("Kind", &sel("fwd.kind", &kinds, fwx::kind_label(&kind), !edit, "nx.btn:kind")));
            (if edit { format!("Edit {} in {zone}", fwx::kind_label(&kind).to_lowercase()) } else { format!("Add to zone {zone}") }, fields, false)
        }
        _ => {
            let d = fw(|s| s.iptables.clone()).unwrap_or_default();
            let chains: Vec<&str> = d.chains.iter().map(|c| c.name.as_str()).collect();
            let chain = what.chain.clone().unwrap_or_else(|| if chains.contains(&"INPUT") { "INPUT".into() } else { chains.first().map(|c| c.to_string()).unwrap_or_default() });
            let parsed = what.ipt.as_ref().and_then(|r| fwx::parse_spec(&r.spec));
            let f = parsed.clone().unwrap_or(SpecForm { proto: "tcp".into(), target: "ACCEPT".into(), ..Default::default() });
            let text_only = what.ipt.is_some() && parsed.is_none();
            let on = !text_only;
            let mut targets: Vec<String> = fwx::targets(&d.table).iter().map(|t| t.to_string()).collect();
            for c in d.chains.iter().filter(|c| !c.builtin) {
                if !targets.contains(&c.name) {
                    targets.push(c.name.clone());
                }
            }
            if !f.target.is_empty() && !targets.contains(&f.target) {
                targets.push(f.target.clone());
            }
            let targets_ref: Vec<&str> = targets.iter().map(String::as_str).collect();
            let icmp = if d.family == "6" { "ipv6-icmp" } else { "icmp" };
            let mut protos = vec!["tcp", "udp", icmp, "any"];
            if !protos.contains(&f.proto.as_str()) {
                protos.push(&f.proto);
            }
            let states: String = fwx::STATES.iter().map(|s| format!(r#"<Checkbox Name="fwd.state.{s}" Text="{s}" Checked="{}" OnChanged="nx.btn:sync"{}/>"#, f.states.iter().any(|x| x == s), dis(!on))).collect();
            let fields = [
                grid(&[field("Chain", &sel("fwd.chain", &chains, &chain, !edit && on, sync)), field(if edit { "Position" } else { "Position (empty: at the end)" }, &input("fwd.position", &what.ipt.as_ref().map(|r| r.num.to_string()).unwrap_or_default(), "e.g. 1 = first", !edit && on)), field("Protocol", &sel("fwd.proto", &protos, &f.proto, on, sync))]),
                grid(&[field("Source (empty: any)", &input("fwd.src", &f.src, "e.g. 10.0.0.0/8", on)), field("Destination", &input("fwd.dst", &f.dst, "", on)), field("Destination port(s)", &input("fwd.dport", &f.dport, "22, 80,443 or 6000:6007", on))]),
                grid(&[field("In interface", &input("fwd.in", &f.inp, "e.g. eth0", on)), field("Out interface", &input("fwd.out", &f.out, "", on)), field("Source port(s)", &input("fwd.sport", &f.sport, "", on))]),
                field("Connection state (empty: any)", &format!(r#"<WrapBox Spacing="10">{states}</WrapBox>"#)),
                grid(&[field("Target", &sel("fwd.target", &targets_ref, &f.target, on, sync)), field("Target options", &input("fwd.targetOpts", &f.target_opts, "e.g. --to-destination 10.0.0.5:80", on)), field("Comment", &input("fwd.comment", &f.comment, "", on))]),
                field("Rule (the options after the chain; you can also type them here)", &input("fwd.text", &what.ipt.as_ref().map(|r| r.spec.clone()).unwrap_or_default(), "", true)),
            ]
            .join("");
            if text_only {
                hint = "This rule uses options the form does not have: edit it as text.".into();
            }
            (what.ipt.as_ref().map(|r| format!("Edit {chain} rule {}", r.num)).unwrap_or_else(|| format!("New rule in {}", d.table)), fields, text_only)
        }
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="720">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <ScrollBox MaxHeight="560"><VBox Spacing="8">{fields}</VBox></ScrollBox>
    <Label Name="fwd.hint" Class="dim" Wrap="true" Text="{}"/>
    <Label Name="fwd.error" Class="bad" Wrap="true" Text=""/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="nx.btn:cancel"/><Button Name="fwd.save" Text="Save" Style="Primary" OnClicked="nx.btn:save"/></HBox>
  </VBox>
</Border>"#,
        esc(&title),
        esc(&hint)
    );
    let content = bar::dialog_content(&xml);
    let state = Rc::new(RefCell::new(Dlg { tab: tab.clone(), what: what.clone(), text_edited: text_only, syncing: false }));
    if tab == "firewalld" {
        let kind = what.kind.clone().unwrap_or_else(|| "service".into());
        kind_fields(content, &kind, what.value.as_deref().unwrap_or(""));
    }
    // typing a field rewrites the rule text, until the text itself was typed
    for name in ["fwd.iface", "fwd.port", "fwd.from", "fwd.fromPort", "fwd.to", "fwd.comment", "fwd.src", "fwd.dst", "fwd.dport", "fwd.in", "fwd.out", "fwd.sport", "fwd.targetOpts"] {
        let i = find(content, name);
        if i != R_INVALID_ID && tab != "firewalld" {
            let st = state.clone();
            ui::on_text_changed(i, move |_| sync_text(content, &st));
        }
    }
    let t = find(content, "fwd.text");
    if t != R_INVALID_ID {
        let st = state.clone();
        ui::on_text_changed(t, move |_| {
            if !st.borrow().syncing {
                st.borrow_mut().text_edited = true;
            }
        });
        if ui::input_text(t).is_empty() {
            sync_text(content, &state);
        }
    }
    let st = state.clone();
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "sync" => sync_text(content, &st),
        "kind" => {
            let k = fwx::FWD_KINDS[bar::combo_index(find(content, "fwd.kind")).min(fwx::FWD_KINDS.len() - 1)].kind;
            kind_fields(content, k, "");
        }
        "svc" => {
            let i = bar::combo_index(find(content, "fwd.svcpick"));
            if i > 0 {
                let services = fw(|s| s.firewalld.as_ref().map(|d| d.services.clone()).unwrap_or_default());
                if let Some(svc) = services.get(i - 1) {
                    ui::set_input_text(find(content, "fwd.value"), svc);
                }
            }
        }
        "save" => save(content, &st.borrow()),
        _ => {}
    });
}

fn kind_fields(content: Rid, kind: &str, value: &str) {
    let host = find(content, "fwd.kindfields");
    ui::clear(host);
    let protos = ["tcp", "udp", "sctp", "dccp"];
    let xml = match kind {
        "service" => {
            let services = fw(|s| s.firewalld.as_ref().map(|d| d.services.clone()).unwrap_or_default());
            let mut list = vec!["pick one...".to_string()];
            list.extend(services);
            grid(&[field("Service (predefined by firewalld, e.g. http, https, ssh)", &input("fwd.value", value, "http", true)), field("Known services", &bar::combo("fwd.svcpick", &list, 0, "nx.btn:svc"))])
        }
        "port" => {
            let (p, pr) = value.split_once('/').unwrap_or((value, "tcp"));
            grid(&[field("Port or range", &input("fwd.port", p, "e.g. 8080 or 3000-3010", true)), field("Protocol", &sel("fwd.proto", &protos, if pr.is_empty() { "tcp" } else { pr }, true, ""))])
        }
        "source" => field("Source (everything from it uses this zone)", &input("fwd.value", value, "e.g. 10.0.0.0/8", true)),
        "protocol" => field("Protocol", &input("fwd.value", value, "e.g. icmp, gre", true)),
        "forward-port" => {
            let parts: std::collections::HashMap<&str, &str> = value.split(':').filter_map(|p| p.split_once('=')).collect();
            let g = |k: &str| parts.get(k).copied().unwrap_or("");
            format!(
                r#"<VBox Spacing="8">{}{}</VBox>"#,
                grid(&[field("Port", &input("fwd.port", g("port"), "e.g. 80", true)), field("Protocol", &sel("fwd.proto", &protos, if g("proto").is_empty() { "tcp" } else { g("proto") }, true, ""))]),
                grid(&[field("To port", &input("fwd.toport", g("toport"), "e.g. 8080", true)), field("To address (empty: this server)", &input("fwd.toaddr", g("toaddr"), "", true))])
            )
        }
        _ => field("Rich rule", &format!(r#"<TextEditor Name="fwd.rich" Height="90" Wrap="true" LineNumbers="false" Language="None" Text="{}"/>"#, esc(value))),
    };
    ui::add_xml(host, &xml);
    let hint = match kind {
        "rich-rule" => "e.g. rule family=\"ipv4\" source address=\"203.0.113.0/24\" service name=\"ssh\" accept",
        "forward-port" => "Forwarding to another address also needs Masquerade on.",
        _ => "",
    };
    ui::set_text(find(content, "fwd.hint"), hint);
}

fn val(content: Rid, name: &str) -> String {
    let i = find(content, name);
    if i == R_INVALID_ID { String::new() } else { ui::input_text(i).trim().to_string() }
}

fn combo_text(content: Rid, name: &str) -> String {
    let c = find(content, name);
    if c == R_INVALID_ID {
        return String::new();
    }
    unsafe { text(Rcombo_box_get_item_text(c, Rcombo_box_get_selected(c))) }
}

fn sync_text(content: Rid, st: &Rc<RefCell<Dlg>>) {
    if st.borrow().text_edited {
        return;
    }
    let tab = st.borrow().tab.clone();
    let text = if tab == "ufw" {
        let app = combo_text(content, "fwd.app");
        fwx::ufw_text(&UfwForm {
            action: combo_text(content, "fwd.action"),
            direction: if combo_text(content, "fwd.direction").starts_with("out") { "out".into() } else { "in".into() },
            iface: val(content, "fwd.iface"),
            port: val(content, "fwd.port"),
            proto: combo_text(content, "fwd.proto"),
            from: val(content, "fwd.from"),
            from_port: val(content, "fwd.fromPort"),
            to: val(content, "fwd.to"),
            app: if app == "-" { String::new() } else { app },
            comment: val(content, "fwd.comment"),
        })
    } else if tab == "iptables" {
        fwx::spec_text(&SpecForm {
            proto: combo_text(content, "fwd.proto"),
            src: val(content, "fwd.src"),
            dst: val(content, "fwd.dst"),
            inp: val(content, "fwd.in"),
            out: val(content, "fwd.out"),
            dport: val(content, "fwd.dport"),
            sport: val(content, "fwd.sport"),
            states: fwx::STATES.iter().filter(|s| bar::checked(find(content, &format!("fwd.state.{s}")))).map(|s| s.to_string()).collect(),
            comment: val(content, "fwd.comment"),
            target: combo_text(content, "fwd.target"),
            target_opts: val(content, "fwd.targetOpts"),
        })
    } else {
        return;
    };
    st.borrow_mut().syncing = true;
    ui::set_input_text(find(content, "fwd.text"), &text);
    st.borrow_mut().syncing = false;
}

fn save(content: Rid, dlg: &Dlg) {
    let error = find(content, "fwd.error");
    ui::set_text(error, "");
    let (tool, op, body, label) = match dlg.tab.as_str() {
        "ufw" => {
            let text = val(content, "fwd.text");
            if text.is_empty() {
                return ui::set_text(error, "Fill in a port, an app profile or an address.");
            }
            match &dlg.what.ufw {
                Some(rule) => {
                    let rules = fw(|s| s.ufw.as_ref().map(|d| d.rules.clone()).unwrap_or_default());
                    let before = rules.iter().filter(|r| r.index < rule.index && !fwx::v6_only(&r.text)).count() as i64;
                    let position = if fwx::v6_only(&rule.text) { None } else { Some(before + 1) };
                    ("ufw", "update", Body { old: rule.text.clone(), text, position, ..Default::default() }, format!("Rule {} saved", rule.index))
                }
                None => ("ufw", "add", Body { text, position: val(content, "fwd.position").parse().ok(), ..Default::default() }, "Rule added".to_string()),
            }
        }
        "firewalld" => {
            let zone = fw(|s| s.zone.clone()).unwrap_or_default();
            let kind = dlg.what.kind.clone().unwrap_or_else(|| fwx::FWD_KINDS[bar::combo_index(find(content, "fwd.kind")).min(fwx::FWD_KINDS.len() - 1)].kind.to_string());
            let value = match kind.as_str() {
                "port" => format!("{}/{}", val(content, "fwd.port"), combo_text(content, "fwd.proto")),
                "forward-port" => {
                    let (tp, ta) = (val(content, "fwd.toport"), val(content, "fwd.toaddr"));
                    format!("port={}:proto={}{}{}", val(content, "fwd.port"), combo_text(content, "fwd.proto"), if tp.is_empty() { String::new() } else { format!(":toport={tp}") }, if ta.is_empty() { String::new() } else { format!(":toaddr={ta}") })
                }
                "rich-rule" => ui::editor_text(find(content, "fwd.rich")).trim().to_string(),
                _ => val(content, "fwd.value"),
            };
            let label = fwx::kind_label(&kind);
            match &dlg.what.value {
                Some(old) => ("firewalld", "update", Body { zone, kind: kind.clone(), old: old.clone(), value, ..Default::default() }, format!("{label} saved")),
                None => ("firewalld", "add", Body { zone, kind: kind.clone(), value: value.clone(), ..Default::default() }, format!("{label} {value} added")),
            }
        }
        _ => {
            let (family, table) = fw(|s| (s.family.clone(), s.table.clone()));
            let spec = val(content, "fwd.text");
            match &dlg.what.ipt {
                Some(r) => {
                    let chain = dlg.what.chain.clone().unwrap_or_default();
                    ("iptables", "update", Body { family, table, chain: chain.clone(), num: r.num as i64, old: r.line.clone(), spec, ..Default::default() }, format!("{chain} rule {} saved", r.num))
                }
                None => {
                    let chain = combo_text(content, "fwd.chain");
                    ("iptables", "add", Body { family, table, chain: chain.clone(), spec, position: val(content, "fwd.position").parse().ok(), ..Default::default() }, format!("Rule added to {chain}"))
                }
            }
        }
    };
    rowfx::spin(content, "fwd.save", "Applying…");
    apply(tool, op, body, label, move |res| {
        rowfx::spun("fwd.save", res.is_ok());
        match res {
            Ok(_) => bar::close(content, 1),
            Err(e) => ui::set_text(error, &e),
        }
    });
}

// ---------- the headless self-check (NEXIMUS_NETOPS_DEMO) ----------

/// Fills the menu with sample output of each tool and builds every tab and dialog once.
pub fn demo() {
    let ufw = fwx::parse_ufw("Status: active\n@@ADDED@@\nufw allow 22/tcp\nufw limit from 10.0.0.0/8 to any port 443 proto tcp comment 'web admins'\nufw allow out on eth0 to any port 53 proto udp\nufw allow from 2001:db8::/32 to any app OpenSSH\n@@DEFAULTS@@\nDEFAULT_INPUT_POLICY=\"DROP\"\nDEFAULT_OUTPUT_POLICY=\"ACCEPT\"\nDEFAULT_FORWARD_POLICY=\"DROP\"\n@@CONF@@\nLOGLEVEL=low\n@@APPS@@\nAvailable applications:\n  OpenSSH\n  Nginx Full\n");
    let zones = fwx::parse_zones("public (active, default)\n  target: default\n  interfaces: eth0\n  services: dhcpv6-client ssh\n  ports: 8080/tcp\n  protocols: icmp\n  masquerade: no\n  forward-ports: \n\tport=80:proto=tcp:toport=8080:toaddr=\n  rich rules: \n\trule family=\"ipv4\" source address=\"10.0.0.0/8\" accept\n\ntrusted\n  target: ACCEPT\n  masquerade: yes\n");
    let chains = fwx::parse_iptables("-P INPUT DROP\n-P FORWARD DROP\n-P OUTPUT ACCEPT\n-N DOCKER\n-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT\n-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT\n-A INPUT -p tcp -m recent --set -j DROP\n-A FORWARD -j DOCKER\n");
    fw(|s| {
        s.key = Some("demo".into());
        s.overview = Some(Overview { ufw: true, ufw_active: true, firewalld: true, firewalld_running: true, iptables: true, ipv6: true, persist: "none".into(), ..Default::default() });
        s.ufw = Some(ufw.clone());
        s.firewalld = Some(Firewalld { running: true, state: "running".into(), default_zone: "public".into(), zones, services: vec!["http".into(), "https".into(), "ssh".into()] });
        s.iptables = Some(Iptables { family: "4".into(), table: "filter".into(), chains: chains.clone(), saved: fwx::Saved { file: "/etc/iptables/rules.v4".into(), exists: true, persist: "none".into(), differs: true } });
        s.zone = Some("public".into());
    });
    for tab in ["ufw", "firewalld", "iptables"] {
        fw(|s| s.tab = Some(tab.into()));
        render();
        open_dialog(What::default());
    }
    fw(|s| s.tab = Some("ufw".into()));
    open_dialog(What { ufw: ufw.rules.get(1).cloned(), ..Default::default() });
    open_dialog(What { ufw: Some(fwx::UfwRule { index: 9, text: "allow proto gre from any to any log".into() }), ..Default::default() });
    fw(|s| s.tab = Some("firewalld".into()));
    for (kind, value) in [("port", "8080/tcp"), ("forward-port", "port=80:proto=tcp:toport=8080:toaddr="), ("rich-rule", "rule family=\"ipv4\" accept"), ("service", "ssh")] {
        open_dialog(What { kind: Some(kind.into()), value: Some(value.into()), ..Default::default() });
    }
    fw(|s| s.tab = Some("iptables".into()));
    open_dialog(What { chain: Some("INPUT".into()), ipt: chains[0].rules.get(1).cloned(), ..Default::default() });
    open_dialog(What { chain: Some("INPUT".into()), ipt: chains[0].rules.get(2).cloned(), ..Default::default() });
    fw(|s| {
        s.applying = Some("Demo: applying...".into());
        s.safety = false;
    });
    render();
    fw(|s| s.applying = None);
    render();
    eprintln!("netops demo: firewall drawn");
}
