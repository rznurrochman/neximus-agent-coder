//! The open requests: their tabs, the editor (method, URL with its variables, params, headers, auth, body,
//! scripts, settings), sending, saving, and the answer (status, timing, Pretty / Raw / Preview / Headers / Cookies /
//! Tests / Console), with code generation, examples and OAuth 2.0 tokens.
use super::super::apicore::client;
use super::super::apicore::codegen;
use super::super::apicore::cookies;
use super::super::apicore::exec::{self, Executed};
use super::super::apicore::jsontree::{self, J};
use super::super::apicore::model::{self, Auth, Kv, Req};
use super::super::apicore::oauth;
use super::super::apicore::vars;
use super::{collection, combo_fill, combo_get, combo_set, enable, filling, is_filling, on_combo, put_collection, scope_for, set_checked, set_editor, set_input, set_spin, setting, set_setting, spin, st, table_fill, toast, toast_error, tone, w, Tab};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::{json, Value};
use std::rc::Rc;

const TREE_NODES: usize = 4000;
const EDITOR_MAX: usize = 2 * 1024 * 1024;

pub fn bind() {
    on_combo(w("api.r.method"), |i| {
        if is_filling() {
            return;
        }
        let m = model::METHODS.get(i as usize).unwrap_or(&"GET").to_string();
        edit(|r| r.method = m);
    });
    ui::on_text_changed(w("api.r.url"), |t| {
        if is_filling() {
            return;
        }
        edit(|r| {
            r.params = model::params_from_url(&t, &r.params);
            r.url = t.clone();
        });
        render_kv("p");
        render_vars();
    });
    ui::on_text_committed(w("api.r.url"), |_| send());
    ui::on_text_changed(w("api.r.name"), |t| {
        if is_filling() {
            return;
        }
        edit(|r| r.name = t.clone());
    });
    on_combo(w("api.r.authkind"), |i| {
        if is_filling() {
            return;
        }
        let k = model::AUTH_KINDS.get(i as usize).map(|x| x.0).unwrap_or("inherit").to_string();
        edit(|r| r.auth.kind = k);
        render_auth();
    });
    combo_fill(w("api.r.authkind"), &model::AUTH_KINDS.iter().map(|x| x.1.to_string()).collect::<Vec<_>>(), 0);
    combo_fill(w("api.r.bodymode"), &model::BODY_MODES.iter().map(|x| x.1.to_string()).collect::<Vec<_>>(), 0);
    combo_fill(w("api.r.rawlang"), &model::RAW_LANGS.iter().map(|x| x.1.to_string()).collect::<Vec<_>>(), 0);
    on_combo(w("api.r.bodymode"), |i| {
        if is_filling() {
            return;
        }
        let m = model::BODY_MODES.get(i as usize).map(|x| x.0).unwrap_or("none").to_string();
        edit(|r| r.body.mode = m);
        render_body();
    });
    on_combo(w("api.r.rawlang"), |i| {
        if is_filling() {
            return;
        }
        let l = model::RAW_LANGS.get(i as usize).map(|x| x.0).unwrap_or("json").to_string();
        edit(|r| r.body.lang = l);
        render_body();
    });
    let ed = |name: &'static str, f: fn(&mut Req, String)| {
        let e = w(name);
        ui::on_editor_changed(e, move || {
            if is_filling() {
                return;
            }
            let t = ui::editor_text(e);
            edit(|r| f(r, t));
        });
    };
    ed("api.r.raw", |r, t| r.body.raw = t);
    ed("api.r.gql", |r, t| r.body.gql_query = t);
    ed("api.r.gqlvars", |r, t| r.body.gql_vars = t);
    ed("api.r.pre", |r, t| r.pre = t);
    ed("api.r.test", |r, t| r.test = t);
    ed("api.r.desc", |r, t| r.desc = t);
    ui::on_text_changed(w("api.r.file"), |t| {
        if is_filling() {
            return;
        }
        edit(|r| r.body.file = t.clone());
        file_info();
    });
    super::on_spin(w("api.r.timeout"), |v| {
        if !is_filling() {
            edit(|r| r.settings.timeout_ms = v.max(100.0) as u64);
        }
    });
    ui::on_check(w("api.r.follow"), |on| {
        if !is_filling() {
            edit(|r| r.settings.follow = on);
        }
    });
    ui::on_check(w("api.r.verify"), |on| {
        if !is_filling() {
            edit(|r| r.settings.verify = on);
        }
    });
    ui::on_text_changed(w("api.resp.q"), |t| {
        let body = st(|s| s.resp_text.clone());
        let q = t.to_lowercase();
        let n = if q.is_empty() { 0 } else { body.to_lowercase().matches(&q).count() };
        ui::set_text(w("api.resp.found"), &if q.is_empty() { String::new() } else { format!("{n} found · Enter: next") });
    });
    ui::on_text_committed(w("api.resp.q"), |t| find_next(&t));
    rt::on("api.r.send", send);
    rt::on("api.r.save", || super::defer(save));
    rt::on("api.r.new", || super::action());
    rt::on("api.r.code", || super::defer(code_dialog));
    rt::on("api.r.curl", || {
        let (req, col) = current();
        if let Some(code) = code_for(&req, col.as_ref(), "curl") {
            ui::clipboard_set(&code);
            toast("Copied as curl.");
        }
    });
    rt::on("api.r.load", || {
        let (req, col) = current();
        super::loadtest::use_request(&req, col.as_ref());
        unsafe { Rtab_view_set_active(w("api.main"), 4) };
    });
    rt::on("api.r.beautify", beautify);
    rt::on("api.r.pickfile", || {
        super::defer(|| {
            if let Some(p) = super::open_file("A file to send") {
                ui::set_input_text(w("api.r.file"), &p);
            }
        })
    });
    rt::on("api.r.oauth", oauth_token);
    rt::on("api.resp.copy", || {
        let t = st(|s| s.resp_text.clone());
        ui::clipboard_set(&t);
        toast("Copied the body.");
    });
    rt::on("api.resp.file", || super::defer(save_body));
    rt::on("api.resp.example", || super::defer(save_example));
    rt::on_arg("api.snip", |which, _| snippet(which));
    rt::on("api.script.help", || super::defer(script_help));
    rt::on_arg("api.tab.go", |i, _| {
        if let Ok(i) = i.parse::<usize>() {
            activate(i);
        }
    });
    rt::on_arg("api.tab.close", |i, _| {
        if let Ok(i) = i.parse::<usize>() {
            super::defer(move || close_tab(i));
        }
    });
    rt::on_arg("api.tab.menu", |i, sender| {
        let Ok(i) = i.parse::<usize>() else { return };
        super::menu_under(
            sender,
            &[("Duplicate", format!("api.taba:dup|{i}")), ("Close others", format!("api.taba:others|{i}")), ("Close all", format!("api.taba:all|{i}")), ("Close saved ones", format!("api.taba:saved|{i}"))],
        );
    });
    rt::on_arg("api.taba", |arg, _| {
        let (act, i) = arg.split_once('|').unwrap_or((arg, "0"));
        let (act, i) = (act.to_string(), i.parse::<usize>().unwrap_or(0));
        super::defer(move || tab_action(&act, i));
    });
    rt::on_arg("api.kv.del", |arg, _| {
        let (kind, i) = arg.split_once('.').unwrap_or((arg, "0"));
        let (kind, i) = (kind.to_string(), i.parse::<usize>().unwrap_or(0));
        super::defer(move || {
            edit(|r| {
                let l = list_mut(r, &kind);
                if i < l.len() {
                    l.remove(i);
                }
                if kind == "p" {
                    r.url = model::url_with_params(&r.url, &r.params);
                }
            });
            if kind == "p" {
                fill_url();
            }
            render_kv(&kind);
        });
    });
    rt::on_arg("api.kv.pick", |arg, _| {
        let (kind, i) = arg.split_once('.').unwrap_or((arg, "0"));
        let (kind, i) = (kind.to_string(), i.parse::<usize>().unwrap_or(0));
        super::defer(move || {
            if let Some(p) = super::open_file("A file to send") {
                edit(|r| {
                    if let Some(k) = list_mut(r, &kind).get_mut(i) {
                        k.value = p.clone();
                        k.file = true;
                    }
                });
                render_kv(&kind);
            }
        });
    });
}

// ---------- tabs ----------

pub fn active_req_id() -> Option<String> {
    st(|s| s.tabs.get(s.active).map(|t| t.req.id.clone()))
}

/// Changes the request of the active tab (the unsaved mark follows).
pub fn edit(f: impl FnOnce(&mut Req)) {
    let changed = st(|s| {
        let a = s.active;
        let Some(t) = s.tabs.get_mut(a) else { return false };
        let before = t.dirty();
        f(&mut t.req);
        t.preview = false;
        before != t.dirty()
    });
    if changed {
        render_tabs();
    }
}

fn current() -> (Req, Option<Value>) {
    let (req, col) = st(|s| s.tabs.get(s.active).map(|t| (t.req.clone(), t.col.clone()))).unwrap_or_default();
    (req, col.and_then(|c| collection(&c)))
}

pub fn new_tab(req: Req, col: Option<String>, preview: bool) {
    let saved = col.as_ref().map(|_| req.clone());
    st(|s| {
        // a preview tab that was not touched gives its place
        if preview {
            if let Some(i) = s.tabs.iter().position(|t| t.preview && !t.dirty()) {
                s.tabs[i] = Tab { req, saved, col, preview: true, ..Default::default() };
                s.active = i;
                return;
            }
        }
        s.tabs.push(Tab { req, saved, col, preview, ..Default::default() });
        s.active = s.tabs.len() - 1;
    });
    render_tabs();
    load_tab();
    persist_tabs();
}

/// Opens a saved request (or shows its tab when it is open).
pub fn open_item(col_id: &str, id: &str, preview: bool) {
    if let Some(i) = st(|s| s.tabs.iter().position(|t| t.req.id == id)) {
        if !preview {
            st(|s| s.tabs[i].preview = false);
        }
        activate(i);
        return;
    }
    let Some(col) = collection(col_id) else { return };
    let Some(item) = model::find(&col["item"], id) else { return };
    new_tab(Req::from_item(item), Some(col_id.to_string()), preview);
}

fn activate(i: usize) {
    if st(|s| i < s.tabs.len()) {
        st(|s| s.active = i);
        render_tabs();
        load_tab();
        persist_tabs();
    }
}

fn close_tab(i: usize) {
    let Some(t) = st(|s| s.tabs.get(i).cloned()) else { return };
    if t.dirty() && !is_blank(&t) && !ui::confirm(app::window(), "Close", &format!("\"{}\" has changes that are not saved. Close it anyway?", t.req.name)) {
        return;
    }
    st(|s| {
        s.tabs.remove(i);
        if s.active >= s.tabs.len() {
            s.active = s.tabs.len().saturating_sub(1);
        } else if s.active > i {
            s.active -= 1;
        }
    });
    render_tabs();
    load_tab();
    persist_tabs();
}

fn is_blank(t: &Tab) -> bool {
    t.saved.is_none() && t.req.url.trim().is_empty() && t.req.body.mode == "none" && t.req.headers.iter().all(|h| h.key.is_empty())
}

fn tab_action(act: &str, i: usize) {
    match act {
        "rename" => rename_tab(i),
        "dup" => {
            if let Some(t) = st(|s| s.tabs.get(i).cloned()) {
                let mut r = t.req.clone();
                r.id = crate::agents::uuid();
                r.name = format!("{} copy", r.name);
                new_tab(r, None, false);
            }
        }
        "others" | "all" | "saved" => {
            let keep: Vec<Tab> = st(|s| {
                s.tabs
                    .iter()
                    .enumerate()
                    .filter(|(j, t)| match act {
                        "others" => *j == i || (t.dirty() && !is_blank(t)),
                        "all" => t.dirty() && !is_blank(t),
                        _ => t.dirty(),
                    })
                    .map(|(_, t)| t.clone())
                    .collect()
            });
            let dropped_dirty = st(|s| s.tabs.len()) - keep.len();
            st(|s| {
                s.tabs = keep;
                s.active = 0;
            });
            if act != "saved" && st(|s| s.tabs.iter().any(|t| t.dirty())) && dropped_dirty > 0 {
                toast("Tabs with unsaved changes were kept.");
            }
            render_tabs();
            load_tab();
            persist_tabs();
        }
        _ => {}
    }
}

pub fn render_tabs() {
    let strip = w("api.tabstrip");
    if strip == R_INVALID_ID {
        return;
    }
    let (tabs, active): (Vec<(String, String, bool, bool, bool)>, usize) = st(|s| (s.tabs.iter().map(|t| (t.req.name.clone(), t.req.method.clone(), t.dirty() && !is_blank(t), t.preview, t.busy)).collect(), s.active));
    ui::clear(strip);
    for (i, (name, method, dirty, preview, busy)) in tabs.iter().enumerate() {
        let label = format!("{}{} {}{}", if *busy { "\u{f110} " } else { "" }, super::tree::method_tag(method).trim(), if name.is_empty() { "Untitled" } else { name }, if *dirty { "  ●" } else { "" });
        let class = if i == active { "card selected" } else { "card" };
        let tip = if *preview { "Preview: replaced by the next request opened, until it is changed" } else { "Right click: more" };
        let xml = format!(
            r#"<Border Class="{class}" Padding="2"><HBox Spacing="0"><Button Name="api.tabb.{i}" Text="{}" Style="Flat" Tooltip="{tip} · double-click to rename" OnClicked="api.tab.go:{i}" Metric.FontSize="13"/><Button Text="&#xf142;" Style="Flat" Tooltip="More" OnClicked="api.tab.menu:{i}" Metric.FontSize="12"/><Button Text="×" Style="Flat" Tooltip="Close" OnClicked="api.tab.close:{i}" Metric.FontSize="14"/></HBox></Border>"#,
            esc(&label.chars().take(48).collect::<String>())
        );
        let tab = ui::add_xml(strip, &xml);
        let b = ui::find(tab, &format!("api.tabb.{i}"));
        crate::views::tools::tools_core::lively::Row::new()
            .dbl(move || rename_tab(i))
            .menu(move |x, y| {
                let items: Vec<(&str, String)> = vec![
                    ("Rename…", format!("api.taba:rename|{i}")),
                    ("Duplicate", format!("api.taba:dup|{i}")),
                    ("-", String::new()),
                    ("Close", format!("api.tab.close:{i}")),
                    ("Close others", format!("api.taba:others|{i}")),
                    ("Close all", format!("api.taba:all|{i}")),
                    ("Close saved ones", format!("api.taba:saved|{i}")),
                ];
                ui::context_menu(app::window(), x, y, &items);
            })
            .attach(b);
    }
    ui::add_xml(strip, r#"<Button Text="+" Style="Flat" Tooltip="New request" OnClicked="api.r.new" Metric.FontSize="16"/>"#);
}

/// Renames the request of a tab in place: a saved one in its collection too.
fn rename_tab(i: usize) {
    let Some((name, col, id, saved)) = st(|s| s.tabs.get(i).map(|t| (t.req.name.clone(), t.col.clone(), t.req.id.clone(), t.saved.is_some()))) else { return };
    let label = ui::find(w("api.tabstrip"), &format!("api.tabb.{i}"));
    crate::views::tools::tools_core::lively::rename_label(label, &name, move |n| {
        match (&col, saved) {
            (Some(c), true) => super::tree::rename_saved(c, &id, &n),
            _ => {
                st(|s| {
                    if let Some(t) = s.tabs.get_mut(i) {
                        t.req.name = n.clone();
                    }
                });
                render_tabs();
                fill_name();
            }
        }
    });
}

fn persist_tabs() {
    let list: Vec<Value> = st(|s| s.tabs.iter().filter_map(|t| t.col.as_ref().map(|c| json!({"col": c, "id": t.req.id}))).collect());
    let active = active_req_id();
    set_setting("apiOpenTabs", &json!({"tabs": list, "active": active}));
}

pub fn restore_tabs() {
    let v = setting("apiOpenTabs");
    let active = v["active"].as_str().map(String::from);
    for t in v["tabs"].as_array().into_iter().flatten() {
        let (Some(c), Some(id)) = (t["col"].as_str(), t["id"].as_str()) else { continue };
        if let Some(col) = collection(c) {
            if let Some(item) = model::find(&col["item"], id) {
                let req = Req::from_item(item);
                st(|s| s.tabs.push(Tab { saved: Some(req.clone()), req, col: Some(c.to_string()), ..Default::default() }));
            }
        }
    }
    if st(|s| s.tabs.is_empty()) {
        st(|s| s.tabs.push(Tab { req: Req::new("New request"), ..Default::default() }));
    }
    if let Some(a) = active {
        st(|s| {
            if let Some(i) = s.tabs.iter().position(|t| t.req.id == a) {
                s.active = i;
            }
        });
    }
    render_tabs();
    load_tab();
}

// ---------- filling the editor ----------

pub fn fill_name() {
    if let Some(n) = st(|s| s.tabs.get(s.active).map(|t| t.req.name.clone())) {
        set_input(w("api.r.name"), &n);
    }
}

fn fill_url() {
    if let Some(u) = st(|s| s.tabs.get(s.active).map(|t| t.req.url.clone())) {
        set_input(w("api.r.url"), &u);
    }
    render_vars();
}

/// Shows the request of the active tab.
pub fn load_tab() {
    let Some(t) = st(|s| s.tabs.get(s.active).cloned()) else {
        ui::visible(w("api.editor"), false);
        ui::visible(w("api.noreq"), true);
        return;
    };
    ui::visible(w("api.editor"), true);
    ui::visible(w("api.noreq"), false);
    let r = &t.req;
    combo_set(w("api.r.method"), model::METHODS.iter().position(|m| *m == r.method).unwrap_or(0) as i32);
    set_input(w("api.r.url"), &r.url);
    set_input(w("api.r.name"), &r.name);
    combo_set(w("api.r.authkind"), model::AUTH_KINDS.iter().position(|k| k.0 == r.auth.kind).unwrap_or(0) as i32);
    set_editor(w("api.r.raw"), &r.body.raw);
    set_editor(w("api.r.gql"), &r.body.gql_query);
    set_editor(w("api.r.gqlvars"), &r.body.gql_vars);
    set_input(w("api.r.file"), &r.body.file);
    set_editor(w("api.r.pre"), &r.pre);
    set_editor(w("api.r.test"), &r.test);
    set_editor(w("api.r.desc"), &r.desc);
    set_spin(w("api.r.timeout"), r.settings.timeout_ms as f64);
    set_checked(w("api.r.follow"), r.settings.follow);
    set_checked(w("api.r.verify"), r.settings.verify);
    for k in ["p", "h", "u", "f"] {
        render_kv(k);
    }
    render_auth();
    render_body();
    render_vars();
    file_info();
    enable(w("api.r.send"), !t.busy);
    ui::set_text(w("api.r.send"), if t.busy { "Sending…" } else { "\u{f1d8} Send" });
    render_response();
}

/// The timeout is read from its box when the request is used (a spin box has no change callback here).
fn sync_settings() {
    let v = spin(w("api.r.timeout"));
    edit(|r| r.settings.timeout_ms = v.max(100.0) as u64);
}

// ---------- key / value tables ----------

fn list_mut<'a>(r: &'a mut Req, kind: &str) -> &'a mut Vec<Kv> {
    match kind {
        "p" => &mut r.params,
        "h" => &mut r.headers,
        "u" => &mut r.body.urlencoded,
        _ => &mut r.body.formdata,
    }
}

fn holder(kind: &str) -> Rid {
    w(match kind {
        "p" => "api.r.params",
        "h" => "api.r.headers",
        "u" => "api.r.urlencoded",
        _ => "api.r.formdata",
    })
}

fn kv_row_xml(kind: &str, i: usize, k: &Kv) -> String {
    let p = format!("api.kv.{kind}.{i}");
    let file = if kind == "f" {
        format!(r#"<Checkbox Name="{p}.file" Text="&#xf15b;" Tooltip="A file: the value is its path" Checked="{}"/>"#, k.file)
    } else {
        String::new()
    };
    let pick = if kind == "f" { format!(r#"<Button Text="…" Style="Flat" Tooltip="Pick a file" OnClicked="api.kv.pick:{kind}.{i}"/>"#) } else { String::new() };
    format!(
        r#"<HBox Spacing="4"><Checkbox Name="{p}.on" Checked="{}" Tooltip="Send this row" Slot.VAlign="Center"/><TextInput Name="{p}.k" Text="{}" Placeholder="Key" Slot.Fill="0.4"/>{file}<TextInput Name="{p}.v" Text="{}" Placeholder="{}" Slot.Fill="0.6"/>{pick}<Button Text="&#xf00d;" Style="Flat" Tooltip="Remove" OnClicked="api.kv.del:{kind}.{i}"/></HBox>"#,
        k.enabled,
        esc(&k.key),
        esc(&k.value),
        if k.file { "/path/to/file" } else { "Value" }
    )
}

/// Draws a table again (with an empty row at the end to type a new one).
pub fn render_kv(kind: &str) {
    let h = holder(kind);
    if h == R_INVALID_ID {
        return;
    }
    let mut rows: Vec<Kv> = st(|s| s.tabs.get(s.active).map(|t| {
        let mut r = t.req.clone();
        list_mut(&mut r, kind).clone()
    }))
    .unwrap_or_default();
    if rows.last().is_none_or(|k| !k.key.is_empty() || !k.value.is_empty()) {
        rows.push(Kv::default());
        let extra = Kv::default();
        st(|s| {
            let a = s.active;
            if let Some(t) = s.tabs.get_mut(a) {
                list_mut(&mut t.req, kind).push(extra);
            }
        });
    }
    filling(|| {
        ui::clear(h);
        for (i, k) in rows.iter().enumerate() {
            let row = ui::add_xml(h, &kv_row_xml(kind, i, k));
            bind_kv_row(kind, i, row);
        }
    });
    if kind == "h" {
        auto_headers();
    }
}

fn bind_kv_row(kind: &str, i: usize, row: Rid) {
    let p = format!("api.kv.{kind}.{i}");
    let kind_s = kind.to_string();
    let k2 = kind_s.clone();
    ui::on_check(find(row, &format!("{p}.on")), move |on| {
        if is_filling() {
            return;
        }
        let kind = k2.clone();
        edit(|r| {
            if let Some(k) = list_mut(r, &kind).get_mut(i) {
                k.enabled = on;
            }
            if kind == "p" {
                r.url = model::url_with_params(&r.url, &r.params);
            }
        });
        if kind == "p" {
            fill_url();
        }
    });
    for field in ["k", "v"] {
        let kind = kind_s.clone();
        ui::on_text_changed(find(row, &format!("{p}.{field}")), move |t| {
            if is_filling() {
                return;
            }
            let grow = st(|s| {
                let a = s.active;
                s.tabs.get_mut(a).map(|tab| {
                    let l = list_mut(&mut tab.req, &kind);
                    i + 1 == l.len()
                })
            })
            .unwrap_or(false);
            let kind2 = kind.clone();
            edit(|r| {
                if let Some(k) = list_mut(r, &kind2).get_mut(i) {
                    if field == "k" {
                        k.key = t.clone();
                    } else {
                        k.value = t.clone();
                    }
                }
                if kind2 == "p" {
                    r.url = model::url_with_params(&r.url, &r.params);
                }
            });
            if kind == "p" {
                fill_url();
            }
            if kind == "h" {
                auto_headers();
            }
            // typing in the last row adds an empty one under it
            if grow && !t.is_empty() {
                let n = st(|s| {
                    let a = s.active;
                    s.tabs.get_mut(a).map(|tab| {
                        let l = list_mut(&mut tab.req, &kind);
                        l.push(Kv::default());
                        l.len() - 1
                    })
                });
                if let Some(n) = n {
                    let h = holder(&kind);
                    let kind3 = kind.clone();
                    filling(|| {
                        let row = ui::add_xml(h, &kv_row_xml(&kind3, n, &Kv::default()));
                        bind_kv_row(&kind3, n, row);
                    });
                }
            }
        });
    }
    if kind == "f" {
        ui::on_check(find(row, &format!("{p}.file")), move |on| {
            if is_filling() {
                return;
            }
            edit(|r| {
                if let Some(k) = r.body.formdata.get_mut(i) {
                    k.file = on;
                }
            });
        });
    }
}

/// What is added to the headers without being typed.
fn auto_headers() {
    let (req, col) = current();
    let mut lines = vec![];
    let has = |n: &str| req.headers.iter().any(|h| h.enabled && h.key.eq_ignore_ascii_case(n));
    if !has("content-type") {
        if req.body.mode == "formdata" {
            lines.push("Content-Type: multipart/form-data; boundary=…".to_string());
        } else if let Some(ct) = req.body.content_type() {
            if !(req.body.mode == "raw" && req.body.raw.is_empty()) {
                lines.push(format!("Content-Type: {ct}"));
            }
        }
    }
    let auth = match &col {
        Some(c) => model::effective_auth(c, &req.id, &req.auth),
        None => req.auth.clone(),
    };
    match auth.kind.as_str() {
        "basic" => lines.push("Authorization: Basic …".into()),
        "bearer" => lines.push("Authorization: Bearer …".into()),
        "oauth2" if auth.get("addTokenTo") != "queryParams" => lines.push(format!("Authorization: {} …", if auth.get("headerPrefix").is_empty() { "Bearer" } else { auth.get("headerPrefix") })),
        "apikey" if auth.get("in") != "query" => lines.push(format!("{}: …", auth.get("key"))),
        _ => {}
    }
    for (n, v) in [("host", "Host: (from the URL)"), ("user-agent", "User-Agent: Neximus/1"), ("accept", "Accept: */*"), ("accept-encoding", "Accept-Encoding: gzip, deflate")] {
        if !has(n) {
            lines.push(v.into());
        }
    }
    lines.push("Cookie: (from the cookie jar, when one matches)".into());
    ui::set_text(w("api.r.autoheaders"), &format!("Added when sent:\n{}", lines.join("\n")));
}

// ---------- {{variables}} of the URL ----------

fn render_vars() {
    let holder = w("api.r.vars");
    if holder == R_INVALID_ID {
        return;
    }
    let (req, col) = current();
    let scope = scope_for(col.as_ref());
    let mut names = vars::names_in(&req.url);
    for h in req.headers.iter().filter(|h| h.enabled) {
        for n in vars::names_in(&h.value) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
    }
    ui::clear(holder);
    for n in names.iter().take(12) {
        let (class, tip) = match scope.lookup(n) {
            Some((v, layer)) => ("good", format!("{} = {}", layer.label(), v.chars().take(120).collect::<String>())),
            None if vars::dynamic(n).is_some() => ("good", "a dynamic variable: a new value each time".to_string()),
            None => ("bad", "no value in the environment, the globals or the collection".to_string()),
        };
        ui::add_xml(holder, &format!(r#"<Border Class="chip" Padding="8,2" Tooltip="{}"><Label Class="{class}" Text="{}" TextSize="12"/></Border>"#, esc(&tip), esc(&format!("{{{{{n}}}}}"))));
    }
}

pub fn refresh_vars() {
    render_vars();
    render_auth();
}

// ---------- auth ----------

#[derive(Clone, Copy)]
enum F {
    Text,
    Secret,
    Choice(&'static [(&'static str, &'static str)]),
}

fn auth_fields(kind: &str) -> Vec<(&'static str, &'static str, F, &'static str)> {
    const IN: &[(&str, &str)] = &[("header", "Header"), ("query", "Query parameter")];
    const GRANT: &[(&str, &str)] = &[("client_credentials", "Client credentials"), ("authorization_code_with_pkce", "Authorization code (PKCE, in the browser)")];
    const CLIENT_AUTH: &[(&str, &str)] = &[("header", "Basic auth header"), ("body", "In the body")];
    const ADD_TO: &[(&str, &str)] = &[("header", "Header"), ("queryParams", "Query parameter")];
    match kind {
        "basic" => vec![("username", "Username", F::Text, ""), ("password", "Password", F::Secret, "")],
        "bearer" => vec![("token", "Token", F::Text, "{{token}}")],
        "apikey" => vec![("key", "Key", F::Text, "X-API-Key"), ("value", "Value", F::Text, "{{apiKey}}"), ("in", "Add to", F::Choice(IN), "")],
        "oauth2" => vec![
            ("grant_type", "Grant", F::Choice(GRANT), ""),
            ("authUrl", "Auth URL", F::Text, "https://auth.example.com/authorize"),
            ("accessTokenUrl", "Token URL", F::Text, "https://auth.example.com/token"),
            ("clientId", "Client ID", F::Text, ""),
            ("clientSecret", "Client secret", F::Secret, "{{clientSecret}}"),
            ("scope", "Scope", F::Text, "read write"),
            ("redirect_uri", "Redirect URL", F::Text, oauth::DEFAULT_REDIRECT),
            ("client_authentication", "Client auth", F::Choice(CLIENT_AUTH), ""),
            ("addTokenTo", "Add token to", F::Choice(ADD_TO), ""),
            ("headerPrefix", "Header prefix", F::Text, "Bearer"),
            ("accessToken", "Access token", F::Text, "Get one below, or paste it"),
        ],
        _ => vec![],
    }
}

/// The auth fields of a kind, in `holder` (inside `scope`), named `{prefix}.{key}`. `live` is called on each change.
pub fn auth_form(scope: Rid, holder: Rid, prefix: &str, auth: &Auth, live: Option<fn(&str, &str)>) {
    let _ = scope;
    filling(|| {
        ui::clear(holder);
        let fields = auth_fields(&auth.kind);
        if auth.kind == "noauth" {
            ui::add_xml(holder, r#"<Label Class="muted" Text="No Authorization is sent."/>"#);
        }
        for (key, label, f, ph) in fields {
            let name = format!("{prefix}.{key}");
            let val = auth.get(key);
            let control = match f {
                F::Text => format!(r#"<TextInput Name="{name}" Text="{}" Placeholder="{}" Slot.Fill="1"/>"#, esc(val), esc(ph)),
                F::Secret => format!(r#"<TextInput Name="{name}" Text="{}" Placeholder="{}" Password="true" Slot.Fill="1"/>"#, esc(val), esc(ph)),
                F::Choice(_) => format!(r#"<ComboBox Name="{name}" Slot.Fill="1"/>"#),
            };
            let row = ui::add_xml(holder, &format!(r#"<HBox Spacing="8"><Label Text="{}" Class="dim" Width="110" Slot.VAlign="Center"/>{control}</HBox>"#, esc(label)));
            let ctl = find(row, &name);
            match f {
                F::Choice(opts) => {
                    let labels: Vec<String> = opts.iter().map(|o| o.1.to_string()).collect();
                    let i = opts.iter().position(|o| o.0 == val).unwrap_or(0) as i32;
                    combo_fill(ctl, &labels, i);
                    if let Some(cb) = live {
                        on_combo(ctl, move |i| {
                            if !is_filling() {
                                cb(key, opts.get(i as usize).map(|o| o.0).unwrap_or(""));
                            }
                        });
                    }
                }
                _ => {
                    if let Some(cb) = live {
                        ui::on_text_changed(ctl, move |t| {
                            if !is_filling() {
                                cb(key, &t);
                            }
                        });
                    }
                }
            }
        }
    });
}

/// Reads the fields drawn by auth_form back.
pub fn read_auth(scope: Rid, prefix: &str, base: &Auth) -> Auth {
    let mut a = base.clone();
    for (key, _, f, _) in auth_fields(&a.kind.clone()) {
        let ctl = find(scope, &format!("{prefix}.{key}"));
        if ctl == R_INVALID_ID {
            continue;
        }
        let v = match f {
            F::Choice(opts) => opts.get(combo_get(ctl).max(0) as usize).map(|o| o.0.to_string()).unwrap_or_default(),
            _ => ui::input_text(ctl),
        };
        a.set(key, &v);
    }
    // defaults of the choices
    for (key, _, f, _) in auth_fields(&a.kind.clone()) {
        if let F::Choice(opts) = f {
            if a.get(key).is_empty() {
                a.set(key, opts[0].0);
            }
        }
    }
    a
}

fn render_auth() {
    let holder = w("api.r.auth");
    if holder == R_INVALID_ID {
        return;
    }
    let (req, col) = current();
    let mut a = req.auth.clone();
    for (key, _, f, _) in auth_fields(&a.kind.clone()) {
        if let F::Choice(opts) = f {
            if a.get(key).is_empty() {
                a.set(key, opts[0].0);
            }
        }
    }
    if a != req.auth {
        // the defaults of the choices are not a change
        let a2 = a.clone();
        st(|s| {
            let i = s.active;
            if let Some(t) = s.tabs.get_mut(i) {
                if let Some(sv) = t.saved.as_mut().filter(|sv| sv.auth == t.req.auth) {
                    sv.auth = a2.clone();
                }
                t.req.auth = a2;
            }
        });
    }
    let live: fn(&str, &str) = |k, v| edit(|r| r.auth.set(k, v));
    auth_form(root_or(holder), holder, "api.r.a", &a, Some(live));
    if a.kind == "inherit" {
        let text = match &col {
            Some(c) => {
                let (auth, from) = inherited_from(c, &req.id);
                format!("Uses {} from {from}.", model::AUTH_KINDS.iter().find(|k| k.0 == auth.kind).map(|k| k.1).unwrap_or("no auth"))
            }
            None => "Not saved in a collection: no auth is inherited.".to_string(),
        };
        ui::add_xml(holder, &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&text)));
    }
    let is_oauth = match &col {
        Some(c) => model::effective_auth(c, &req.id, &a).kind == "oauth2",
        None => a.kind == "oauth2",
    };
    ui::visible(w("api.r.oauth"), is_oauth);
    auto_headers();
}

fn root_or(x: Rid) -> Rid {
    let r = super::root();
    if r == R_INVALID_ID {
        x
    } else {
        r
    }
}

/// Where an inherited auth comes from: (the auth, "the folder X" / "the collection Y").
pub fn inherited_from(col: &Value, id: &str) -> (Auth, String) {
    for f in model::ancestors(&col["item"], id).into_iter().rev() {
        let a = Auth::from_json(&f["auth"]);
        if a.kind != "inherit" {
            return (a, format!("the folder \"{}\"", model::s(&f["name"])));
        }
    }
    let a = Auth::from_json(&col["auth"]);
    (if a.kind == "inherit" { Auth { kind: "noauth".into(), ..Default::default() } } else { a }, format!("the collection \"{}\"", model::collection_name(col)))
}

pub fn refresh_inherited() {
    render_auth();
}

// ---------- body ----------

fn render_body() {
    let Some(b) = st(|s| s.tabs.get(s.active).map(|t| t.req.body.clone())) else { return };
    let mode_i = model::BODY_MODES.iter().position(|m| m.0 == b.mode).unwrap_or(0);
    combo_set(w("api.r.bodymode"), mode_i as i32);
    combo_set(w("api.r.rawlang"), model::RAW_LANGS.iter().position(|l| l.0 == b.lang).unwrap_or(0) as i32);
    unsafe { Rswitcher_set_index(w("api.r.body"), mode_i as i32) };
    ui::visible(w("api.r.rawlang"), b.mode == "raw");
    ui::visible(w("api.r.beautify"), (b.mode == "raw" && (b.lang == "json" || b.lang == "xml")) || b.mode == "graphql");
    let lang = match b.lang.as_str() {
        "json" => "JSON",
        "xml" => "XML",
        "html" => "HTML",
        "javascript" => "JavaScript",
        _ => "None",
    };
    unsafe { Rtext_editor_set_language(w("api.r.raw"), cstr(lang).as_ptr()) };
    auto_headers();
}

fn file_info() {
    let p = st(|s| s.tabs.get(s.active).map(|t| t.req.body.file.clone())).unwrap_or_default();
    let info = if p.trim().is_empty() {
        String::new()
    } else {
        match crate::os::fs::metadata(p.trim()) {
            Ok(m) => format!("{} · {}", crate::views::tools::tools_core::http::size(m.len() as usize), client::mime_for(&p)),
            Err(_) => "No such file here (it may be a {{variable}}).".into(),
        }
    };
    ui::set_text(w("api.r.fileinfo"), &info);
}

/// Indents JSON as written (order and numbers kept); XML one element per line.
fn beautify() {
    let Some(b) = st(|s| s.tabs.get(s.active).map(|t| t.req.body.clone())) else { return };
    if b.mode == "graphql" {
        if let Some(p) = crate::views::tools::tools_core::http::pretty_json(&b.gql_vars) {
            set_editor(w("api.r.gqlvars"), &p);
            edit(|r| r.body.gql_vars = p);
        }
        return;
    }
    let out = if b.lang == "xml" { Some(pretty_xml(&b.raw)) } else { crate::views::tools::tools_core::http::pretty_json(&b.raw) };
    match out {
        Some(p) => {
            set_editor(w("api.r.raw"), &p);
            edit(|r| r.body.raw = p);
        }
        None => toast_error("This is not valid JSON (a {{variable}} outside quotes is not JSON either)."),
    }
}

pub fn pretty_xml(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let compact: String = s.split('\n').map(|l| l.trim()).collect::<Vec<_>>().join("");
    let mut rest = compact.as_str();
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 2).unwrap_or(rest.len());
            let tag = &rest[..end];
            let closing = tag.starts_with("</");
            let selfc = tag.ends_with("/>") || tag.starts_with("<?") || tag.starts_with("<!");
            if closing {
                depth = depth.saturating_sub(1);
            }
            out.push_str(&"  ".repeat(depth));
            out.push_str(tag);
            rest = &rest[end..];
            // <a>text</a> on one line
            if !closing && !selfc {
                if let Some(lt) = rest.find('<') {
                    let text = &rest[..lt];
                    if rest[lt..].starts_with("</") && !text.is_empty() {
                        let close_end = rest[lt..].find('>').map(|i| lt + i + 1).unwrap_or(rest.len());
                        out.push_str(&rest[..close_end]);
                        rest = &rest[close_end..];
                        out.push('\n');
                        continue;
                    }
                }
                depth += 1;
            }
            out.push('\n');
        } else {
            let lt = rest.find('<').unwrap_or(rest.len());
            let text = rest[..lt].trim();
            if !text.is_empty() {
                out.push_str(&"  ".repeat(depth));
                out.push_str(text);
                out.push('\n');
            }
            rest = &rest[lt..];
        }
    }
    out.trim_end().to_string()
}

// ---------- scripts ----------

fn snippet(which: &str) {
    let (pre, line) = match which {
        "pre-header" => (true, "set header X-Request-Id = {{$guid}}"),
        "pre-var" => (true, "set var started = now()"),
        "pre-ts" => (true, "set var ts = {{$timestamp}}"),
        "status" => (false, "assert status == 200"),
        "time" => (false, "assert time < 500"),
        "json" => (false, "assert json.id exists"),
        "header" => (false, "assert header Content-Type contains json"),
        "token" => (false, "set env token = json.token"),
        _ => return,
    };
    let e = w(if pre { "api.r.pre" } else { "api.r.test" });
    let cur = ui::editor_text(e);
    let next = if cur.trim().is_empty() { line.to_string() } else { format!("{}\n{line}", cur.trim_end()) };
    set_editor(e, &next);
    edit(|r| if pre { r.pre = next.clone() } else { r.test = next.clone() });
}

pub const SCRIPT_HELP: &str = r#"# NxScript

One statement per line. `#` or `//` starts a comment line.

**Statements**

- `set env NAME = value` · also `set global`, `set collection`, `set var` (this run only)
- `unset env NAME`
- `set header NAME = value` · `unset header NAME` · `set param NAME = value` (pre-request: they change the request)
- `assert CONDITION` · `test "a name": CONDITION`
- `log value`
- `if CONDITION then STATEMENT`
- `next "Request name"` · `next stop` (the runner goes on with that request, or stops)
- `skip` (pre-request, in the runner: the request is not sent) · `wait 250` (ms)

**Values**

`status` `time` (ms) `size` (bytes) `body` `json` `headers` `cookies` `request.method` `request.url`,
`header Content-Type`, `cookie sid`, `{{variable}}`, `{{$guid}}`, numbers, `"texts"`, `true` `false` `null`, `[1, 2]`.

After a value: `.key` `[0]` `[-1]` `["a key"]` `[*]` (every element) `..key` (at any depth) `.length`.

**Operators**

`==` `!=` `>` `>=` `<` `<=` `contains` `not contains` `in` `matches` (a regular expression) `startswith` `endswith`
`exists` `not exists` `is number|string|boolean|array|object|null|empty` `and` `or` `not` `+` `-`

**Functions**

`len()` `lower()` `upper()` `trim()` `number()` `string()` `base64()` `base64decode()` `urlencode()` `sha256()`
`hmac_sha256(key, text)` `uuid()` `now()` (ms) `timestamp()` (s) `json(text)` `keys(object)`

**Examples**

```
assert status == 200
assert json.items.length > 0
assert json.items[*].id contains 42
assert header Content-Type contains json
assert time < 500
set env token = json.data.token
set header Authorization = "Bearer " + {{token}}
set header X-Signature = hmac_sha256({{secret}}, request.url)
```

Postman JavaScript is turned into these lines on import where it can be; other lines stay as `# JS:` comments."#;

pub fn script_help() {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="640"><VBox Spacing="10"><ScrollBox Height="460"><Label Markdown="true" Wrap="true" Selectable="true" Slot.Padding="0,0,10,0"><![CDATA[{SCRIPT_HELP}]]></Label></ScrollBox><HBox><Spacer Slot.Fill="1"/><Button Text="Close" Style="Primary" OnClicked="dialog.ok"/></HBox></VBox></Border>"#
    );
    crate::views::run_dialog(&xml);
}

// ---------- sending ----------

pub fn send() {
    sync_settings();
    let Some(i) = st(|s| (s.active < s.tabs.len()).then_some(s.active)) else { return };
    if st(|s| s.tabs[i].busy) {
        return;
    }
    let (req, col) = current();
    if req.url.trim().is_empty() {
        toast_error("Type a URL first.");
        return;
    }
    let col_id = col.as_ref().and_then(|c| c["id"].as_str().map(String::from));
    if col_id.is_some() {
        // a saved request was sent: "Last used" of the collections tree
        crate::views::sort::touch_setting(super::tree::USED_KEY, &req.id);
    }
    let mut scope = scope_for(col.as_ref());
    let before = scope.clone();
    let mut jar = super::jar();
    st(|s| s.tabs[i].busy = true);
    render_tabs();
    enable(w("api.r.send"), false);
    ui::set_text(w("api.r.send"), "Sending…");
    ui::set_text(w("api.resp.status"), "Sending…");
    let tab_id = req.id.clone();
    std::thread::spawn(move || {
        let ex = exec::execute(&req, col.as_ref(), &mut scope, &mut jar);
        rt::post(move || {
            let pos = st(|s| s.tabs.iter().position(|t| t.req.id == tab_id));
            // what the scripts set, and the cookies
            super::store_changes(&before, &scope, col_id.as_deref());
            super::put_jar(&jar);
            if let Some(tok) = &ex.token {
                store_token(&req, col_id.as_deref(), tok);
            }
            let doc = exec::history_doc(&req, &ex);
            super::side::add_history(&doc);
            if let Some(p) = pos {
                st(|s| {
                    s.tabs[p].busy = false;
                    s.tabs[p].resp = Some(Rc::new(ex));
                });
            }
            render_tabs();
            if pos.is_some() && pos == st(|s| Some(s.active)) {
                enable(w("api.r.send"), true);
                ui::set_text(w("api.r.send"), "\u{f1d8} Send");
                render_response();
            }
            super::side::render_env_editor();
            super::side::render_cookies();
            render_vars();
        });
    });
}

/// Keeps a token fetched for OAuth 2.0 where the auth is defined (the request, a folder or the collection).
fn store_token(req: &Req, col_id: Option<&str>, tok: &str) {
    if req.auth.kind == "oauth2" {
        let id = req.id.clone();
        st(|s| {
            for t in s.tabs.iter_mut().filter(|t| t.req.id == id) {
                t.req.auth.set("accessToken", tok);
            }
        });
        if let Some(c) = col_id.and_then(collection) {
            let mut c = c;
            if let Some(item) = model::find_mut(&mut c["item"], &id) {
                let mut r = Req::from_item(item);
                r.auth.set("accessToken", tok);
                item["request"]["auth"] = r.auth.to_json();
                put_collection(&c);
                st(|s| {
                    for t in s.tabs.iter_mut().filter(|t| t.req.id == id) {
                        if let Some(sv) = t.saved.as_mut() {
                            sv.auth.set("accessToken", tok);
                        }
                    }
                });
            }
        }
        render_auth();
        return;
    }
    let Some(mut c) = col_id.and_then(collection) else { return };
    let holder = model::ancestors(&c["item"], &req.id).into_iter().rev().find(|f| Auth::from_json(&f["auth"]).kind != "inherit").and_then(|f| f["id"].as_str().map(String::from));
    let target = match &holder {
        Some(fid) => model::find_mut(&mut c["item"], fid),
        None => Some(&mut c),
    };
    if let Some(t) = target {
        let mut a = Auth::from_json(&t["auth"]);
        a.set("accessToken", tok);
        t["auth"] = a.to_json();
    }
    put_collection(&c);
}

fn oauth_token() {
    let (req, col) = current();
    let col_id = col.as_ref().and_then(|c| c["id"].as_str().map(String::from));
    let auth = match &col {
        Some(c) => model::effective_auth(c, &req.id, &req.auth),
        None => req.auth.clone(),
    };
    if auth.kind != "oauth2" {
        return;
    }
    let scope = scope_for(col.as_ref());
    let pkce = auth.get("grant_type") == "authorization_code_with_pkce";
    ui::set_text(w("api.r.oauth.state"), if pkce { "Waiting for the browser (3 minutes at most)…" } else { "Asking for a token…" });
    enable(w("api.r.oauth.get"), false);
    let verify = req.settings.verify;
    std::thread::spawn(move || {
        let r = |t: &str| scope.r(t);
        let result = if pkce {
            oauth::authorization_code(&auth, &r, verify, &|url| {
                let _ = crate::os::process::Command::new("xdg-open").arg(url).stdout(crate::os::process::Stdio::null()).stderr(crate::os::process::Stdio::null()).spawn();
            })
        } else {
            oauth::client_credentials(&auth, &r, verify)
        };
        rt::post(move || {
            enable(w("api.r.oauth.get"), true);
            match result {
                Ok(t) => {
                    store_token(&req, col_id.as_deref(), &t.access);
                    let exp = t.expires_in.map(|s| format!(", expires in {s} s")).unwrap_or_default();
                    ui::set_text(w("api.r.oauth.state"), &format!("Got a {} token{exp}.", t.kind));
                    toast("Access token saved.");
                }
                Err(e) => {
                    ui::set_text(w("api.r.oauth.state"), &e);
                    toast_error(&e);
                }
            }
        });
    });
}

// ---------- saving ----------

pub fn save() {
    sync_settings();
    let Some(t) = st(|s| s.tabs.get(s.active).cloned()) else { return };
    let mut req = t.req.clone();
    if req.name.trim().is_empty() {
        req.name = "Untitled request".into();
    }
    // the trailing empty rows are not kept
    let clean = Req::from_item(&req.to_item());
    let req = Req { examples: req.examples.clone(), ..clean };
    if let Some(mut col) = t.col.as_ref().and_then(|c| collection(c)) {
        if let Some(item) = model::find_mut(&mut col["item"], &req.id) {
            *item = req.to_item();
            put_collection(&col);
            saved(&req, t.col.clone());
            return;
        }
    }
    // first save: where?
    let cols = super::ws_collections();
    let mut labels: Vec<String> = cols.iter().map(model::collection_name).collect();
    labels.push("New collection…".into());
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="440">
  <VBox Spacing="10">
    <Label Text="Save request" TextSize="16"/>
    <HBox Spacing="8"><Label Text="Name" Class="dim" Width="80" Slot.VAlign="Center"/><TextInput Name="api.save.name" Text="{}" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Label Text="Collection" Class="dim" Width="80" Slot.VAlign="Center"/><ComboBox Name="api.save.col" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Label Text="Folder" Class="dim" Width="80" Slot.VAlign="Center"/><ComboBox Name="api.save.folder" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Save" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(&req.name)
    );
    let content = widget_from_xml(&xml);
    let cbox = find(content, "api.save.col");
    let fbox = find(content, "api.save.folder");
    combo_fill(cbox, &labels, 0);
    let folders_of = |c: Option<&Value>| -> Vec<(String, Option<String>)> {
        let mut out = vec![("(top of the collection)".to_string(), None)];
        if let Some(c) = c {
            folder_list(&c["item"], "", &mut out);
        }
        out
    };
    let first = folders_of(cols.first());
    combo_fill(fbox, &first.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), 0);
    let cols2 = cols.clone();
    on_combo(cbox, move |i| {
        if is_filling() {
            return;
        }
        let f = folders_of(cols2.get(i as usize));
        combo_fill(fbox, &f.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), 0);
    });
    if crate::views::run_dialog_widget(content) != 1 {
        return;
    }
    let name = ui::input_text(find(content, "api.save.name")).trim().to_string();
    let ci = combo_get(cbox).max(0) as usize;
    let fi = combo_get(fbox).max(0) as usize;
    let mut req = req;
    if !name.is_empty() {
        req.name = name;
    }
    let mut col = match cols.get(ci) {
        Some(c) => c.clone(),
        None => {
            let Some(n) = crate::views::prompt("New collection", "", "New collection").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            model::new_collection(&n, &st(|s| s.workspace.clone()))
        }
    };
    let folder = folders_of(cols.get(ci)).get(fi).and_then(|f| f.1.clone());
    // a request saved again elsewhere gets a new id when that id is taken
    if model::find(&col["item"], &req.id).is_some() {
        req.id = crate::agents::uuid();
    }
    model::insert(&mut col["item"], folder.as_deref(), None, req.to_item());
    put_collection(&col);
    let cid = col["id"].as_str().map(String::from);
    st(|s| {
        if let Some(c) = &cid {
            s.expanded.insert(c.clone());
        }
        if let Some(f) = &folder {
            s.expanded.insert(f.clone());
        }
    });
    saved(&req, cid);
}

fn folder_list(items: &Value, prefix: &str, out: &mut Vec<(String, Option<String>)>) {
    for x in items.as_array().into_iter().flatten().filter(|x| model::is_folder(x)) {
        let label = format!("{prefix}{}", model::s(&x["name"]));
        out.push((label.clone(), x["id"].as_str().map(String::from)));
        folder_list(&x["item"], &format!("{label} / "), out);
    }
}

fn saved(req: &Req, col: Option<String>) {
    let r = req.clone();
    st(|s| {
        let a = s.active;
        if let Some(t) = s.tabs.get_mut(a) {
            let resp = t.resp.clone();
            *t = Tab { req: r.clone(), saved: Some(r.clone()), col: col.clone(), resp, ..Default::default() };
        }
    });
    render_tabs();
    load_tab();
    super::tree::render();
    super::runner::refresh_choices();
    persist_tabs();
    toast("Saved.");
}

// ---------- the answer ----------

fn status_text(code: u16, reason: &str) -> String {
    let r = if reason.is_empty() {
        match code {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            301 => "Moved Permanently",
            302 => "Found",
            304 => "Not Modified",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "",
        }
    } else {
        reason
    };
    format!("{code} {r}").trim().to_string()
}

fn clear_response(msg: &str) {
    ui::set_text(w("api.resp.status"), msg);
    for n in ["api.resp.time", "api.resp.size", "api.resp.tests", "api.resp.found", "api.resp.preview"] {
        ui::set_text(w(n), "");
    }
    ui::visible(w("api.resp.timing"), false);
    set_editor(w("api.resp.raw"), "");
    set_editor(w("api.resp.console"), "");
    filling(|| unsafe { Rtree_view_clear_items(w("api.resp.tree")) });
    table_fill(w("api.resp.headers"), &[]);
    table_fill(w("api.resp.cookies"), &[]);
    ui::clear(w("api.resp.testlist"));
    st(|s| s.resp_text.clear());
}

pub fn render_response() {
    let Some((ex, busy)) = st(|s| s.tabs.get(s.active).map(|t| (t.resp.clone(), t.busy))) else { return };
    let status = w("api.resp.status");
    unsafe {
        Rwidget_remove_class(status, cstr("good").as_ptr());
        Rwidget_remove_class(status, cstr("bad").as_ptr());
    }
    let Some(ex) = ex else {
        clear_response(if busy { "Sending…" } else { "No answer yet" });
        return;
    };
    clear_response("");
    console(&ex);
    tests(&ex);
    if ex.skipped {
        ui::set_text(status, "Skipped by the pre-request script");
        return;
    }
    let resp = match &ex.resp {
        Some(Ok(r)) => r,
        Some(Err(e)) => {
            ui::set_text(status, &format!("Error: {}", e.msg));
            unsafe { Rwidget_add_class(status, cstr("bad").as_ptr()) };
            return;
        }
        None => {
            ui::set_text(status, &format!("Not sent: {}", ex.error.clone().unwrap_or_default()));
            unsafe { Rwidget_add_class(status, cstr("bad").as_ptr()) };
            return;
        }
    };
    ui::set_text(status, &status_text(resp.status, &resp.reason));
    unsafe { Rwidget_add_class(status, cstr(if resp.status < 400 { "good" } else { "bad" }).as_ptr()) };
    let t = &resp.timing;
    ui::set_text(w("api.resp.time"), &format!("{:.0} ms", t.total));
    ui::set_text(w("api.resp.size"), &format!("{}{}", crate::views::tools::tools_core::http::size(resp.body.len()), if resp.wire_size != resp.body.len() && resp.wire_size > 0 { format!(" ({} on the wire)", crate::views::tools::tools_core::http::size(resp.wire_size)) } else { String::new() }));
    let timing = format!("DNS {:.1} · Connect {:.1} · TLS {:.1} · First byte {:.1} · Download {:.1} · Total {:.1} ms{}", t.dns, t.connect, t.tls, t.first_byte, t.download, t.total, if resp.redirects.is_empty() { String::new() } else { format!("  ·  {}", super::plural(resp.redirects.len(), "redirect")) });
    ui::set_text(w("api.resp.timing"), &timing);
    ui::visible(w("api.resp.timing"), true);
    // headers and cookies
    table_fill(w("api.resp.headers"), &resp.headers.iter().map(|(k, v)| vec![k.clone(), v.clone()]).collect::<Vec<_>>());
    let host = crate::views::tools::tools_core::http::parse_url(&resp.url).map(|u| (u.host, u.target)).unwrap_or_default();
    let cookies: Vec<Vec<String>> = resp
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, v)| cookies::parse_set_cookie(v, &host.0, &host.1))
        .map(|c| vec![c.name, c.value, c.domain, c.path, c.expires.map(|e| crate::agents::iso(e * 1000)).unwrap_or_else(|| "Session".into())])
        .collect();
    table_fill(w("api.resp.cookies"), &cookies);
    // the body
    let ctype = resp.header("content-type").unwrap_or("").to_lowercase();
    let text = client::printable(&resp.body);
    let Some(text) = text else {
        let note = format!("(a binary body of {}, {}: Save to file keeps it)", crate::views::tools::tools_core::http::size(resp.body.len()), if ctype.is_empty() { "no type" } else { &ctype });
        set_editor(w("api.resp.raw"), &note);
        show_pretty_text(&note, "None");
        return;
    };
    st(|s| s.resp_text = text.clone());
    let shown = if text.len() > EDITOR_MAX {
        let mut cut = EDITOR_MAX;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}\n\n… ({} more: Copy or Save to file has all of it)", &text[..cut], crate::views::tools::tools_core::http::size(text.len() - cut))
    } else {
        text.clone()
    };
    set_editor(w("api.resp.raw"), &shown);
    let is_json = ctype.contains("json") || text.trim_start().starts_with(['{', '[']);
    if is_json {
        if let Some(j) = jsontree::parse(&text) {
            json_tree(&j);
        } else {
            show_pretty_text(&shown, "None");
        }
    } else if ctype.contains("xml") || ctype.contains("html") || text.trim_start().starts_with('<') {
        let lang = if ctype.contains("html") { "HTML" } else { "XML" };
        let p = if shown.len() < 512 * 1024 && lang == "XML" { pretty_xml(&shown) } else { shown.clone() };
        show_pretty_text(&p, lang);
    } else {
        show_pretty_text(&shown, if ctype.contains("javascript") { "JavaScript" } else if ctype.contains("css") { "CSS" } else { "None" });
    }
    ui::set_text(w("api.resp.preview"), &if ctype.contains("html") || text.trim_start().to_lowercase().starts_with("<!doctype html") || text.trim_start().to_lowercase().starts_with("<html") { html_text(&text) } else { text.chars().take(200_000).collect() });
}

fn show_pretty_text(t: &str, lang: &str) {
    ui::visible(w("api.resp.tree"), false);
    let e = w("api.resp.pretty");
    ui::visible(e, true);
    unsafe { Rtext_editor_set_language(e, cstr(lang).as_ptr()) };
    set_editor(e, t);
}

fn json_tree(j: &J) {
    ui::visible(w("api.resp.tree"), true);
    ui::visible(w("api.resp.pretty"), false);
    let tree = w("api.resp.tree");
    let mut count = 0usize;
    filling(|| unsafe {
        Rtree_view_clear_items(tree);
        add_json(tree, R_INVALID_ID, None, j, 0, &mut count);
    });
}

fn json_color(v: &J) -> Option<(f32, f32, f32)> {
    Some(match v {
        J::Str(_) => tone((0.43, 0.85, 0.55), (0.02, 0.47, 0.34)),
        J::Num(_) => tone((0.98, 0.75, 0.36), (0.70, 0.33, 0.04)),
        J::Bool(_) => tone((0.75, 0.55, 1.0), (0.45, 0.20, 0.75)),
        J::Null => tone((0.55, 0.60, 0.70), (0.40, 0.45, 0.55)),
        _ => return None,
    })
}

unsafe fn add_json(tree: Rid, parent: Rid, key: Option<&str>, v: &J, depth: usize, count: &mut usize) {
    if *count >= TREE_NODES {
        if *count == TREE_NODES {
            Rtree_view_add_item(tree, parent, cstr("… (more: see Raw)").as_ptr());
            *count += 1;
        }
        return;
    }
    *count += 1;
    let label = match key {
        Some(k) => format!("{k}: {}", jsontree::preview(v)),
        None => jsontree::preview(v),
    };
    let it = Rtree_view_add_item(tree, parent, cstr(&label).as_ptr());
    if let Some((r, g, b)) = json_color(v) {
        Rtree_item_set_text_color(it, r, g, b, 1.0);
    }
    match v {
        J::Obj(o) => {
            for (k, x) in o {
                add_json(tree, it, Some(k), x, depth + 1, count);
            }
            Rtree_item_set_expanded(it, (depth < 2) as i32);
        }
        J::Arr(a) => {
            for (i, x) in a.iter().enumerate() {
                add_json(tree, it, Some(&format!("[{i}]")), x, depth + 1, count);
            }
            Rtree_item_set_expanded(it, (depth < 2 && a.len() <= 50) as i32);
        }
        _ => {}
    }
}

/// HTML as text: no tags, scripts or styles; entities decoded; blocks on their own lines.
pub fn html_text(html: &str) -> String {
    let re_drop = regex::Regex::new(r"(?is)<(script|style|head)[^>]*>.*?</(script|style|head)>").unwrap();
    let s = re_drop.replace_all(html, "");
    let re_block = regex::Regex::new(r"(?i)<(br|/p|/div|/h[1-6]|/li|/tr|hr)[^>]*>").unwrap();
    let s = re_block.replace_all(&s, "\n");
    let re_li = regex::Regex::new(r"(?i)<li[^>]*>").unwrap();
    let s = re_li.replace_all(&s, "\n• ");
    let re_tag = regex::Regex::new(r"(?s)<[^>]*>").unwrap();
    let s = re_tag.replace_all(&s, "");
    let s = s.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&apos;", "'").replace("&amp;", "&");
    let mut out = vec![];
    let mut blank = false;
    for l in s.lines() {
        let t = l.split_whitespace().collect::<Vec<_>>().join(" ");
        if t.is_empty() {
            if !blank && !out.is_empty() {
                out.push(String::new());
            }
            blank = true;
        } else {
            out.push(t);
            blank = false;
        }
    }
    out.join("\n").trim_end().to_string()
}

fn console(ex: &Executed) {
    let mut lines = vec![];
    if !ex.http.url.is_empty() {
        lines.push(format!("{} {}", ex.http.method, ex.http.url));
    }
    let sent = match &ex.resp {
        Some(Ok(r)) => r.sent_headers.clone(),
        _ => ex.http.headers.clone(),
    };
    for (k, v) in &sent {
        let v = if k.eq_ignore_ascii_case("authorization") && v.len() > 16 { format!("{}…", &v[..v.char_indices().nth(14).map(|x| x.0).unwrap_or(v.len())]) } else { v.clone() };
        lines.push(format!("  {k}: {v}"));
    }
    if !ex.http.body.is_empty() {
        lines.push(format!("  ({} body)", crate::views::tools::tools_core::http::size(ex.http.body.len())));
    }
    if let Some(Ok(r)) = &ex.resp {
        for x in &r.redirects {
            lines.push(format!("↪ {x}"));
        }
    }
    if !ex.missing.is_empty() {
        lines.push(format!("⚠ no value for {}", ex.missing.iter().map(|m| format!("{{{{{m}}}}}")).collect::<Vec<_>>().join(", ")));
    }
    for (label, o) in [("pre-request", &ex.pre), ("tests", &ex.tests)] {
        for l in &o.logs {
            lines.push(format!("[{label}] {l}"));
        }
        for e in &o.errors {
            lines.push(format!("[{label}] ✗ {e}"));
        }
    }
    set_editor(w("api.resp.console"), &lines.join("\n"));
}

fn tests(ex: &Executed) {
    let list = w("api.resp.testlist");
    let all = &ex.tests.tests;
    let passed = all.iter().filter(|t| t.passed).count();
    let label = w("api.resp.tests");
    unsafe {
        Rwidget_remove_class(label, cstr("good").as_ptr());
        Rwidget_remove_class(label, cstr("bad").as_ptr());
    }
    if all.is_empty() {
        ui::set_text(label, "");
        ui::add_xml(list, r#"<Label Class="muted" Wrap="true" Text="No tests. Write some in the Tests tab: assert status == 200"/>"#);
        return;
    }
    ui::set_text(label, &format!("Tests {passed}/{}", all.len()));
    unsafe { Rwidget_add_class(label, cstr(if passed == all.len() { "good" } else { "bad" }).as_ptr()) };
    for t in all {
        let (mark, class) = if t.passed { ("✓ PASS", "good") } else { ("✗ FAIL", "bad") };
        let msg = if t.message.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Wrap="true" TextSize="12" Text="{}"/>"#, esc(&t.message)) };
        ui::add_xml(list, &format!(r#"<Border Class="card" Padding="8,4"><VBox Spacing="2"><HBox Spacing="8"><Label Class="{class}" Text="{mark}" Width="60"/><Label Text="{}" Wrap="true" Slot.Fill="1"/><Label Class="muted" TextSize="11" Text="line {}"/></HBox>{msg}</VBox></Border>"#, esc(&t.name), t.line));
    }
}

fn find_next(q: &str) {
    let q = q.to_lowercase();
    if q.is_empty() {
        return;
    }
    let e = w("api.resp.raw");
    unsafe { Rtab_view_set_active(w("api.resp.tabs"), 1) };
    let text = ui::editor_text(e);
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        // lower-casing changed byte offsets (rare characters): search case-sensitively
        return find_in(e, &text, q.as_str(), false);
    }
    find_in(e, &text, &q, true);
}

fn find_in(e: Rid, text: &str, q: &str, lower: bool) {
    let hay = if lower { text.to_lowercase() } else { text.to_string() };
    let (mut cl, mut cc) = (0, 0);
    unsafe { Rtext_editor_get_cursor(e, &mut cl, &mut cc) };
    // byte offset of the cursor
    let mut off = 0usize;
    for (i, l) in text.split('\n').enumerate() {
        if i as i32 == cl {
            off += l.char_indices().nth(cc.max(0) as usize).map(|x| x.0).unwrap_or(l.len());
            break;
        }
        off += l.len() + 1;
    }
    let found = hay[off.min(hay.len())..].find(q).map(|i| i + off).or_else(|| hay.find(q));
    let Some(at) = found else {
        toast("Not found.");
        return;
    };
    let pos = |byte: usize| {
        let before = &text[..byte];
        let line = before.matches('\n').count() as i32;
        let col = before.rsplit('\n').next().unwrap_or("").chars().count() as i32;
        (line, col)
    };
    let (l1, c1) = pos(at);
    let (l2, c2) = pos(at + q.len());
    unsafe {
        Rtext_editor_select(e, l1, c1, l2, c2);
        Rtext_editor_scroll_to_line(e, l1);
    }
}

fn save_body() {
    let Some(ex) = st(|s| s.tabs.get(s.active).and_then(|t| t.resp.clone())) else { return };
    let Some(Ok(r)) = &ex.resp else {
        toast_error("No answer to save.");
        return;
    };
    let ext = match r.header("content-type").unwrap_or("") {
        c if c.contains("json") => "json",
        c if c.contains("html") => "html",
        c if c.contains("xml") => "xml",
        c if c.contains("png") => "png",
        c if c.contains("jpeg") => "jpg",
        c if c.contains("pdf") => "pdf",
        _ => "txt",
    };
    let name = st(|s| s.tabs.get(s.active).map(|t| t.req.name.clone())).unwrap_or_default();
    super::write_out("Save the answer", &super::file_name(&format!("{name} response"), ext), &r.body);
}

/// Keeps the answer as an example of the request (Postman "response"); saved at once when the request is saved.
fn save_example() {
    let Some(t) = st(|s| s.tabs.get(s.active).cloned()) else { return };
    let Some(ex) = t.resp.clone() else {
        toast_error("Send the request first.");
        return;
    };
    let Some(Ok(r)) = &ex.resp else {
        toast_error("No answer to keep.");
        return;
    };
    let Some(name) = crate::views::prompt("Save as example", "Examples document the request and can become mock routes.", &format!("{} {}", r.status, if r.status < 400 { "OK" } else { "Error" })) else { return };
    let lang = match r.header("content-type").unwrap_or("") {
        c if c.contains("json") => "json",
        c if c.contains("html") => "html",
        c if c.contains("xml") => "xml",
        _ => "text",
    };
    let example = json!({
        "id": crate::agents::uuid(),
        "name": name,
        "originalRequest": t.req.to_item()["request"],
        "status": status_text(r.status, &r.reason).splitn(2, ' ').nth(1).unwrap_or(""),
        "code": r.status,
        "_postman_previewlanguage": lang,
        "header": r.headers.iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>(),
        "cookie": [],
        "body": r.text(),
    });
    st(|s| {
        let a = s.active;
        if let Some(t) = s.tabs.get_mut(a) {
            t.req.examples.push(example.clone());
            if let Some(sv) = t.saved.as_mut() {
                sv.examples.push(example.clone());
            }
        }
    });
    if let Some(mut col) = t.col.as_ref().and_then(|c| collection(c)) {
        if let Some(item) = model::find_mut(&mut col["item"], &t.req.id) {
            if !item["response"].is_array() {
                item["response"] = json!([]);
            }
            item["response"].as_array_mut().unwrap().push(example);
            put_collection(&col);
            toast("Example saved.");
            return;
        }
    }
    toast("Example kept: save the request to keep it.");
}

// ---------- code ----------

/// The code of a request in a language, variables filled in (scripts are not run).
pub fn code_for(req: &Req, col: Option<&Value>, lang: &str) -> Option<String> {
    let scope = scope_for(col);
    let auth = match col {
        Some(c) => model::effective_auth(c, &req.id, &req.auth),
        None if req.auth.kind == "inherit" => Auth { kind: "noauth".into(), ..Default::default() },
        None => req.auth.clone(),
    };
    // files of a form are named, not read
    let mut probe = req.clone();
    if probe.body.mode == "formdata" {
        probe.body.mode = "none".into();
    }
    match exec::build(&probe, &auth, &scope, &[]) {
        Ok((http, _)) => {
            let spec = codegen::spec(req, &http, &|t| scope.r(t));
            Some(codegen::generate(lang, &spec))
        }
        Err(e) => {
            toast_error(&e);
            None
        }
    }
}

pub fn code_dialog() {
    sync_settings();
    let (req, col) = current();
    let langs: Vec<String> = codegen::LANGS.iter().map(|l| l.1.to_string()).collect();
    let last = setting("apiCodeLang").as_str().map(String::from).unwrap_or_else(|| "curl".into());
    let li = codegen::LANGS.iter().position(|l| l.0 == last).unwrap_or(0);
    let xml = r#"<Border Class="dialog panel" Padding="16" Width="680">
  <VBox Spacing="10">
    <HBox Spacing="8"><Label Text="Code" TextSize="16" Slot.VAlign="Center"/><Spacer Slot.Fill="1"/><ComboBox Name="api.code.lang" Width="200"/></HBox>
    <Label Class="dim" TextSize="12" Wrap="true" Text="With the variables of the environment filled in. Scripts are not part of it."/>
    <TextEditor Name="api.code.text" Height="380" ReadOnly="true" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="&#xf0c5; Copy" OnClicked="api.code.copy"/><Button Text="Close" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#;
    let content = widget_from_xml(xml);
    let combo = find(content, "api.code.lang");
    let editor = find(content, "api.code.text");
    combo_fill(combo, &langs, li as i32);
    let show = move |i: usize, req: &Req, col: Option<&Value>| {
        let lang = codegen::LANGS.get(i).map(|l| l.0).unwrap_or("curl");
        let code = code_for(req, col, lang).unwrap_or_default();
        let ed_lang = match lang {
            "fetch" | "axios" => "JavaScript",
            "python" => "Python",
            "go" => "C",
            "php" => "C",
            _ => "None",
        };
        unsafe { Rtext_editor_set_language(editor, cstr(ed_lang).as_ptr()) };
        set_editor(editor, &code);
        set_setting("apiCodeLang", &json!(lang));
    };
    show(li, &req, col.as_ref());
    {
        let (req, col) = (req.clone(), col.clone());
        on_combo(combo, move |i| {
            if !is_filling() {
                show(i.max(0) as usize, &req, col.as_ref());
            }
        });
    }
    rt::on("api.code.copy", move || {
        ui::clipboard_set(&ui::editor_text(editor));
        toast("Copied.");
    });
    crate::views::run_dialog_widget(content);
}

#[cfg(test)]
mod tests {
    #[test]
    fn html_and_xml() {
        assert_eq!(super::html_text("<html><head><title>x</title></head><body><h1>Hi &amp; bye</h1><script>x()</script><p>One<br>two</p><ul><li>a</li></ul></body></html>"), "Hi & bye\nOne\ntwo\n\n• a");
        assert_eq!(super::pretty_xml("<a><b>1</b><c/></a>"), "<a>\n  <b>1</b>\n  <c/>\n</a>");
    }
}
