//! The History and Environments sides, the environment picker of the top bar and the cookie jar.
use super::super::apicore::cookies::Jar;
use super::super::apicore::model::{self, Req, Var};
use super::super::apicore::vars;
use super::{active_env, combo_fill, editor, env_doc, environments, filling, globals_doc, is_filling, menu_under, on_combo, on_table_activate, put_env, seal, set_setting, setting, st, table_fill, toast, toast_error, unseal, w, HIST};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use raven::*;
use serde_json::{json, Value};

const HISTORY_KEPT: usize = 500;

/// The sort dropdown of the history (src/views/sort.rs).
const HIST_SORT: &str = "api.history";
const HIST_MODES: [Mode; 6] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Kind, Mode::Status];

pub fn bind() {
    sort::add_to_with(w("api.hist.bar"), HIST_SORT, &HIST_MODES, &[(Mode::NameAsc, "URL A–Z"), (Mode::NameDesc, "URL Z–A"), (Mode::Kind, "Method")], render_history);
    ui::on_text_changed(w("api.hist.q"), |t| {
        st(|s| s.hist_filter = t.trim().to_lowercase());
        render_history();
    });
    on_table_activate(w("api.hist"), |row| {
        let id = st(|s| s.hist_ids.get(row.max(0) as usize).cloned());
        let Some(id) = id else { return };
        let doc = app::with(|a| a.store.items(HIST)).into_iter().find(|d| d["id"].as_str() == Some(&id));
        if let Some(d) = doc {
            let mut r = Req::from_item(&d["item"]);
            r.id = crate::agents::uuid();
            unsafe { Rtab_view_set_active(w("api.main"), 0) };
            editor::new_tab(r, None, false);
        }
    });
    rt::on("api.hist.clear", || {
        super::defer(|| {
            if ui::confirm(app::window(), "Clear history", "Forget every request in the history?") {
                for d in app::with(|a| a.store.items(HIST)) {
                    app::with(|a| a.store.delete(HIST, d["id"].as_str().unwrap_or("")));
                }
                render_history();
            }
        })
    });
    on_combo(w("api.env.edit"), |i| {
        if is_filling() {
            return;
        }
        let id = st(|s| s.env_ids.get(i as usize).cloned());
        if let Some(id) = id {
            st(|s| s.env_edit = id);
            render_env_editor();
        }
    });
    rt::on("api.env.new", || {
        super::defer(|| {
            let Some(name) = crate::views::prompt("New environment", "Variables for one place: local, staging, production…", "Local").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            let e = model::new_environment(&name);
            put_env(&e);
            st(|s| s.env_edit = e["id"].as_str().unwrap_or("").to_string());
            render_env_editor();
            env_picker();
        })
    });
    rt::on_arg("api.env.menu", |_, sender| {
        let globals = st(|s| s.env_edit == model::GLOBALS_ID);
        let mut items: Vec<(&str, String)> = vec![];
        if !globals {
            items.push(("Use it now", "api.enva:use".into()));
            items.push(("Rename…", "api.enva:rename".into()));
            items.push(("Duplicate", "api.enva:dup".into()));
        }
        items.push(("Export (Postman)…", "api.enva:export".into()));
        if !globals {
            items.push(("-", String::new()));
            items.push(("Delete", "api.enva:delete".into()));
        }
        menu_under(sender, &items);
    });
    rt::on_arg("api.enva", |act, _| {
        let act = act.to_string();
        super::defer(move || env_action(&act));
    });
    rt::on("api.env.add", || {
        read_env_rows();
        st(|s| s.env_rows.push(Var { enabled: true, ..Default::default() }));
        render_env_rows();
    });
    rt::on("api.env.save", save_env);
    rt::on("api.env.reset", || {
        read_env_rows();
        st(|s| {
            for v in s.env_rows.iter_mut() {
                v.current = v.initial.clone();
            }
        });
        save_env();
    });
    rt::on_arg("api.env.del", |i, _| {
        let Ok(i) = i.parse::<usize>() else { return };
        read_env_rows();
        st(|s| {
            if i < s.env_rows.len() {
                s.env_rows.remove(i);
            }
        });
        render_env_rows();
    });
    rt::on_arg("api.env.secret", |i, _| {
        let Ok(i) = i.parse::<usize>() else { return };
        read_env_rows();
        st(|s| {
            if let Some(v) = s.env_rows.get_mut(i) {
                v.secret = !v.secret;
            }
        });
        render_env_rows();
    });
    rt::on_arg("api.cookie.del", |i, _| {
        let Ok(i) = i.parse::<usize>() else { return };
        let mut j = super::jar();
        if i < j.cookies.len() {
            j.cookies.remove(i);
            super::put_jar(&j);
        }
        render_cookies();
    });
    rt::on("api.cookies.clear", || {
        super::put_jar(&Jar::default());
        render_cookies();
    });
    rt::on("api.cookie.add", || {
        super::defer(|| {
            let Some(line) = crate::views::prompt("Add a cookie", "As a Set-Cookie header, with its domain: name=value; Domain=example.com; Path=/", "name=value; Domain=localhost; Path=/") else { return };
            let domain = line.split(';').find_map(|p| p.trim().strip_prefix("Domain=").or_else(|| p.trim().strip_prefix("domain=")).map(|d| d.trim_start_matches('.').to_string()));
            let Some(domain) = domain else {
                toast_error("Give the domain: Domain=example.com");
                return;
            };
            let mut j = super::jar();
            j.store(&line, &domain, "/");
            super::put_jar(&j);
            render_cookies();
        })
    });
    let list: String = vars::DYNAMIC.iter().map(|(n, d)| format!("{{{{{n}}}}}  {d}")).collect::<Vec<_>>().join("\n");
    ui::set_text(w("api.env.dynamic"), &list);
}

// ---------- history ----------

pub fn add_history(doc: &Value) {
    let id = doc["id"].as_str().unwrap_or_default().to_string();
    app::with(|a| {
        a.store.put(HIST, &id, doc);
        let all = a.store.items(HIST);
        if all.len() > HISTORY_KEPT {
            for old in &all[..all.len() - HISTORY_KEPT] {
                a.store.delete(HIST, old["id"].as_str().unwrap_or(""));
            }
        }
    });
    render_history();
}

pub fn render_history() {
    let table = w("api.hist");
    if table == R_INVALID_ID {
        return;
    }
    let q = st(|s| s.hist_filter.clone());
    let mut all = app::with(|a| a.store.items(HIST));
    let keys = sort::Keys::new(|d: &Value| d["url"].as_str().unwrap_or("").to_string())
        .created(|d: &Value| d.get("time").and_then(sort::time_of))
        .kind(|d: &Value| d["method"].as_str().unwrap_or("").to_uppercase())
        .status(|d: &Value| d["status"].as_u64().map(|s| format!("{s:03}")).unwrap_or_else(|| "999 error".into()));
    sort::apply(&mut all, sort::mode(HIST_SORT, &HIST_MODES), &keys);
    let mut ids = vec![];
    let mut rows = vec![];
    for d in all {
        let status = d["status"].as_u64().map(|s| s.to_string()).unwrap_or_else(|| if d["error"].as_str().is_some_and(|e| !e.is_empty()) { "error".into() } else { "–".into() });
        let line = format!("{} {} {} {}", d["method"].as_str().unwrap_or(""), status, d["url"].as_str().unwrap_or(""), d["name"].as_str().unwrap_or("")).to_lowercase();
        if !q.is_empty() && !line.contains(&q) {
            continue;
        }
        rows.push(vec![super::when(d["time"].as_i64().unwrap_or(0)), d["method"].as_str().unwrap_or("").to_string(), status, d["url"].as_str().unwrap_or("").to_string()]);
        ids.push(d["id"].as_str().unwrap_or("").to_string());
        if rows.len() >= 300 {
            break;
        }
    }
    st(|s| s.hist_ids = ids);
    table_fill(table, &rows);
}

// ---------- the environment picker of the top bar ----------

/// The picker leaves room for the top bar's other buttons on a phone.
fn fit_env_picker() {
    let combo = find(app::window(), "api.envpick");
    if combo != R_INVALID_ID {
        ui::set_attr(combo, "Width", if crate::views::responsive::narrow() { "104" } else { "190" });
    }
}

pub fn env_picker() {
    let bar = find(app::window(), "view.toolbar");
    if bar == R_INVALID_ID {
        return;
    }
    let mut combo = find(bar, "api.envpick");
    if combo == R_INVALID_ID {
        let row = ui::add_xml(bar, r#"<HBox Spacing="6"><Label Text="&#xf0ac;" Class="dim" Slot.VAlign="Center" Tooltip="Environment of the API menu"/><ComboBox Name="api.envpick" Width="190" Tooltip="The environment the requests use"/></HBox>"#);
        combo = find(row, "api.envpick");
        on_combo(combo, |i| {
            if is_filling() {
                return;
            }
            let id = st(|s| if i <= 0 { Some(String::new()) } else { s.pick_ids.get(i as usize - 1).cloned() });
            if let Some(id) = id {
                set_setting("apiEnvironment", &json!(id));
                editor::refresh_vars();
                render_cookies();
            }
        });
    }
    fit_env_picker();
    thread_local! { static FIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if !FIT.with(|f| f.replace(true)) {
        crate::views::responsive::on_width(|_| fit_env_picker());
    }
    let envs = environments();
    let active = active_env();
    let mut labels = vec!["No environment".to_string()];
    let mut ids = vec![];
    let mut sel = 0;
    for e in &envs {
        let id = e["id"].as_str().unwrap_or("").to_string();
        if Some(&id) == active.as_ref() {
            sel = ids.len() + 1;
        }
        labels.push(e["name"].as_str().unwrap_or("Environment").to_string());
        ids.push(id);
    }
    st(|s| s.pick_ids = ids);
    combo_fill(combo, &labels, sel as i32);
}

// ---------- environments ----------

fn edited_doc() -> Value {
    let id = st(|s| s.env_edit.clone());
    if id == model::GLOBALS_ID {
        return globals_doc();
    }
    env_doc(&id).unwrap_or_else(globals_doc)
}

pub fn render_env_editor() {
    let combo = w("api.env.edit");
    if combo == R_INVALID_ID {
        return;
    }
    let envs = environments();
    let mut cur = st(|s| s.env_edit.clone());
    if cur != model::GLOBALS_ID && !envs.iter().any(|e| e["id"].as_str() == Some(&cur)) {
        cur = model::GLOBALS_ID.into();
        st(|s| s.env_edit = cur.clone());
    }
    let mut labels = vec!["Globals".to_string()];
    let mut ids = vec![model::GLOBALS_ID.to_string()];
    let active = active_env();
    for e in &envs {
        let id = e["id"].as_str().unwrap_or("").to_string();
        let mark = if Some(&id) == active.as_ref() { "  ✓" } else { "" };
        labels.push(format!("{}{mark}", e["name"].as_str().unwrap_or("Environment")));
        ids.push(id);
    }
    let sel = ids.iter().position(|i| *i == cur).unwrap_or(0);
    st(|s| s.env_ids = ids);
    combo_fill(combo, &labels, sel as i32);
    let rows = model::vars_from(&edited_doc(), &unseal);
    st(|s| s.env_rows = rows);
    render_env_rows();
    render_cookies();
}

fn render_env_rows() {
    let holder = w("api.env.vars");
    let rows = st(|s| s.env_rows.clone());
    filling(|| {
        ui::clear(holder);
        if rows.is_empty() {
            ui::add_xml(holder, r#"<Label Class="muted" Wrap="true" Text="No variables yet. Requests use them as {{name}}."/>"#);
        } else {
            ui::add_xml(holder, r#"<HBox Spacing="4"><Spacer Width="26"/><Label Class="dim" TextSize="11" Text="Name" Slot.Fill="0.3"/><Label Class="dim" TextSize="11" Text="Initial value" Slot.Fill="0.35"/><Label Class="dim" TextSize="11" Text="Current value" Slot.Fill="0.35"/><Spacer Width="64"/></HBox>"#);
        }
        for (i, v) in rows.iter().enumerate() {
            let pw = if v.secret { r#" Password="true""# } else { "" };
            ui::add_xml(
                holder,
                &format!(
                    r#"<HBox Spacing="4"><Checkbox Name="api.ev.{i}.on" Checked="{}" Slot.VAlign="Center"/><TextInput Name="api.ev.{i}.k" Text="{}" Placeholder="name" Slot.Fill="0.3"/><TextInput Name="api.ev.{i}.init" Text="{}"{pw} Slot.Fill="0.35"/><TextInput Name="api.ev.{i}.cur" Text="{}"{pw} Slot.Fill="0.35"/><Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="api.env.secret:{i}"/><Button Text="&#xf00d;" Style="Flat" Tooltip="Remove" OnClicked="api.env.del:{i}"/></HBox>"#,
                    v.enabled,
                    esc(&v.key),
                    esc(&v.initial),
                    esc(&v.current),
                    if v.secret { "\u{f023}" } else { "\u{f09c}" },
                    if v.secret { "Secret: kept encrypted, hidden here. Click to make it plain." } else { "Plain. Click to make it a secret." }
                ),
            );
        }
    });
}

fn read_env_rows() {
    let n = st(|s| s.env_rows.len());
    let holder = w("api.env.vars");
    let mut rows = st(|s| s.env_rows.clone());
    for (i, v) in rows.iter_mut().enumerate().take(n) {
        let k = find(holder, &format!("api.ev.{i}.k"));
        if k == R_INVALID_ID {
            continue;
        }
        v.key = ui::input_text(k).trim().to_string();
        v.initial = ui::input_text(find(holder, &format!("api.ev.{i}.init")));
        v.current = ui::input_text(find(holder, &format!("api.ev.{i}.cur")));
        v.enabled = super::checked(find(holder, &format!("api.ev.{i}.on")));
    }
    st(|s| s.env_rows = rows);
}

fn save_env() {
    read_env_rows();
    let rows: Vec<Var> = st(|s| s.env_rows.iter().filter(|v| !v.key.is_empty()).cloned().collect());
    let mut doc = edited_doc();
    doc["values"] = model::vars_to(&rows, &seal);
    put_env(&doc);
    render_env_editor();
    editor::refresh_vars();
    toast("Variables saved.");
}

fn env_action(act: &str) {
    let doc = edited_doc();
    let id = doc["id"].as_str().unwrap_or("").to_string();
    let name = doc["name"].as_str().unwrap_or("").to_string();
    match act {
        "use" => {
            set_setting("apiEnvironment", &json!(id));
            env_picker();
            render_env_editor();
            editor::refresh_vars();
        }
        "rename" => {
            crate::views::tools::tools_core::lively::rename_at_pointer(&name, move |n| {
                let mut doc = doc.clone();
                doc["name"] = json!(n);
                put_env(&doc);
                render_env_editor();
                env_picker();
            });
        }
        "dup" => {
            let mut c = doc.clone();
            let nid = crate::agents::uuid();
            c["id"] = json!(nid);
            c["name"] = json!(format!("{name} copy"));
            c["cookies"] = json!([]);
            put_env(&c);
            st(|s| s.env_edit = nid);
            render_env_editor();
            env_picker();
        }
        "export" => {
            let out = model::export_environment(&doc, &unseal);
            super::write_out("Export environment", &super::file_name(&format!("{}.postman_environment", if name.is_empty() { "globals" } else { &name }), "json"), serde_json::to_string_pretty(&out).unwrap_or_default().as_bytes());
        }
        "delete" => {
            // (local: Undo puts it back with its variables and cookies, and as the one in use when it was)
            let was_active = setting("apiEnvironment").as_str() == Some(id.as_str());
            let before = doc.clone();
            app::with(|a| a.store.delete(super::ENVS, &id));
            if active_env().is_none() {
                set_setting("apiEnvironment", &json!(""));
            }
            st(|s| s.env_edit = model::GLOBALS_ID.into());
            render_env_editor();
            env_picker();
            editor::refresh_vars();
            crate::views::motion::toast_undo(&format!("Environment {name} deleted"), move || {
                put_env(&before);
                if was_active {
                    set_setting("apiEnvironment", &json!(id));
                }
                st(|s| s.env_edit = id.clone());
                render_env_editor();
                env_picker();
                editor::refresh_vars();
                crate::views::motion::toast_ok("Restored");
            });
        }
        _ => {}
    }
}

// ---------- cookies ----------

pub fn render_cookies() {
    let holder = w("api.cookies");
    if holder == R_INVALID_ID {
        return;
    }
    let doc = super::jar_doc();
    let j = Jar::from_json(&doc["cookies"]);
    let whose = if doc["id"].as_str() == Some(model::GLOBALS_ID) { "globals".to_string() } else { doc["name"].as_str().unwrap_or("").to_string() };
    ui::set_text(w("api.cookies.count"), &format!("{} · {whose}", j.cookies.len()));
    ui::clear(holder);
    if j.cookies.is_empty() {
        ui::add_xml(holder, r#"<Label Class="muted" Text="No cookies."/>"#);
    }
    for (i, c) in j.cookies.iter().enumerate() {
        let exp = c.expires.map(|e| crate::agents::iso(e * 1000)[..16].replace('T', " ")).unwrap_or_else(|| "session".into());
        let flags = format!("{}{}", if c.secure { " · Secure" } else { "" }, if c.http_only { " · HttpOnly" } else { "" });
        let value: String = c.value.chars().take(60).collect();
        ui::add_xml(
            holder,
            &format!(
                r#"<Border Class="card" Padding="8,4"><HBox Spacing="6"><VBox Slot.Fill="1" Spacing="1"><Label Class="mono" Text="{}" Wrap="true"/><Label Class="dim" TextSize="11" Text="{}"/></VBox><Button Text="&#xf1f8;" Style="Flat" Tooltip="Delete" OnClicked="api.cookie.del:{i}"/></HBox></Border>"#,
                esc(&format!("{}={value}", c.name)),
                esc(&format!("{}{} · {exp}{flags}", c.domain, c.path))
            ),
        );
    }
}
