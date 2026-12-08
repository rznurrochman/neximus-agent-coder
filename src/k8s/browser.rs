//! The Cluster tab: the kinds on the side, the table of the chosen kind (from `kubectl get -o json`, with
//! `kubectl top` in the CPU / Memory columns of pods and nodes), and the selected object's details and actions.
use super::cli;
use super::menu::{self, T_YAML};
use super::model::{self, Metrics, Res, Row, Tone};
use super::state::{self, st, w, Detail, TONES};
use super::bulk::{self as kbulk, has_bulk, id_of};
use super::{forward, logs, shell, yaml};
use crate::views::bulk;
use crate::app;
use crate::rt;
use crate::ui::{self, esc};
use crate::remote::lively;
use crate::views::services::linux::widgets::{self as lw, on_combo};
use raven::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// The items of the side list: the built-in kinds, then the custom resources opened from the CRDs.
fn kinds() -> Vec<Res> {
    let mut v: Vec<Res> = model::KINDS.iter().filter_map(|k| Res::builtin(k.0)).collect();
    v.extend(st(|s| s.customs.clone()));
    v
}

fn kind_label(r: &Res) -> String {
    if r.custom() {
        format!("◆ {}", r.label)
    } else {
        r.label.clone()
    }
}

fn render_kinds() {
    let list = w("kinds");
    let ks = kinds();
    let cur = st(|s| s.res.resource.clone());
    let sel = ks.iter().position(|k| k.resource == cur).map(|i| i as i32).unwrap_or(-1);
    unsafe {
        Rlist_view_clear_items(list);
        for k in &ks {
            Rlist_view_add_item(list, cstr(&kind_label(k)).as_ptr());
        }
        Rlist_view_set_selected(list, sel);
    }
    let labels: Vec<String> = ks.iter().map(|k| format!("{} ({})", kind_label(k), model::KINDS.iter().find(|x| x.0 == k.resource).map(|x| x.4).unwrap_or("Custom"))).collect();
    state::combo_set(w("kindpick"), &labels, sel.max(0));
}

pub fn build() {
    render_kinds();
    crate::views::on_list_select(w("kinds"), |i| {
        if let Some(r) = kinds().get(i.max(0) as usize).cloned() {
            choose(r);
        }
    });
    on_combo(w("kindpick"), |i| {
        if let Some(r) = kinds().get(i.max(0) as usize).cloned() {
            choose(r);
        }
    });
    ui::on_text_changed(w("search"), |q| {
        st(|s| s.query = q.to_lowercase());
        render();
    });
    let table = w("table");
    lw::table_init(
        table,
        Some(Box::new(|row, col| {
            // the check column of the bulk selection comes first
            if col == 0 && st(|s| has_bulk(&s.res)) {
                return bulk::check_rgb(kbulk::KEY, row);
            }
            TONES.with(|t| t.borrow().get(row).and_then(|r| r.iter().find(|x| x.0 == col).map(|x| x.1)).map(tone_rgb))
        })),
        Some(Box::new(|col, desc| {
            st(|s| s.sort = if col < 0 { None } else { Some((col as usize, desc)) });
            render();
        })),
        Some(Box::new(|row| {
            if !bulk::table_click(kbulk::KEY) {
                select_row(row);
            }
        })),
        Some(Box::new(|row| {
            if !bulk::table_toggled() {
                activate_row(row);
            }
        })),
    );
    lively::table_menu(table, |x, y| {
        let Some((res, _)) = target() else { return };
        let detail = st(|s| s.detail.clone());
        let items: Vec<(String, String)> = actions_of(&res, &detail).into_iter().map(|(label, act, _, _)| (label, act)).collect();
        let name = st(|s| s.selected_row().map(|r| r.name.clone())).unwrap_or_default();
        let mut refs: Vec<(&str, String)> = Vec::new();
        for (l, a) in &items {
            if a == "yaml" {
                refs.push(("Copy name", format!("k8s.copy:{name}")));
                refs.push(("-", String::new()));
            }
            refs.push((l.as_str(), format!("k8s.act:{a}")));
        }
        ui::context_menu(app::window(), x, y, &refs);
    });
    // the bulk selection: a check column, the bar above the table (after the menu: it keeps working)
    kbulk::register(&st(|s| s.res.clone()));
    bulk::table(kbulk::KEY, table);
    bulk::keys(kbulk::KEY, w("listsec"));
    rt::on_arg("k8s.act", |a, _| act(a));
    rt::on_arg("k8s.copy", |t, _| {
        ui::clipboard_set(t);
        crate::views::toast("Copied");
    });
    rt::on_arg("k8s.select", |n, _| {
        let row = n.parse::<i32>().unwrap_or(0);
        lw::table_select(w("table"), row);
        select_row(row);
    });
    render();
}

pub fn tone_rgb(t: Tone) -> (f32, f32, f32) {
    lw::status_rgb(match t {
        Tone::Good => "good",
        Tone::Bad => "bad",
        Tone::Warn => "warn",
        Tone::Muted => "muted",
    })
}

fn choose(r: Res) {
    if st(|s| s.res == r) {
        return;
    }
    kbulk::register(&r);
    bulk::clear(kbulk::KEY);
    st(|s| {
        s.res = r.clone();
        s.rows.clear();
        s.sel = None;
        s.sort = None;
        s.detail = Detail::None;
        s.error = None;
        if !r.custom() {
            s.remember("kind", json!(r.resource));
        }
    });
    render_kinds();
    render();
    refresh();
}

/// Shows a kind by its resource name (the command palette).
pub fn set_kind(resource: &str) {
    if let Some(r) = Res::builtin(resource) {
        choose(r);
    }
}

/// The context or the namespace changed: the list is loaded again, the selection goes.
pub fn changed_scope() {
    bulk::clear(kbulk::KEY);
    st(|s| {
        s.rows.clear();
        s.sel = None;
        s.detail = Detail::None;
        s.metrics = Metrics::default();
        s.metrics_at = None;
    });
    render();
    refresh();
}

pub fn show_error(e: &str) {
    st(|s| {
        s.error = Some(e.to_string());
        s.loading = false;
    });
    render();
    if lively::is_busy("k8s.reload-btn") {
        lively::busy_done("k8s.reload-btn", false);
    }
}

/// Loads the list of the current kind (and `kubectl top` for pods and nodes, at most every 15 s).
pub fn refresh() {
    let Some(k) = st(|s| s.kubectl_cli()) else {
        show_error(&format!("kubectl is not installed. {}", state::install_line("kubectl")));
        return;
    };
    if st(|s| s.config_error.is_some() || s.context.is_empty() && s.contexts.is_empty()) {
        if lively::is_busy("k8s.reload-btn") {
            lively::busy_done("k8s.reload-btn", false);
        }
        return;
    }
    let (res, ns, gen, top_due) = st(|s| {
        s.gen += 1;
        s.loading = true;
        let due = (s.res.is("pods") || s.res.is("nodes")) && s.metrics_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(15));
        (s.res.clone(), s.ns.clone(), s.gen, due)
    });
    if st(|s| s.rows.is_empty()) {
        ui::set_text(w("count"), "loading…");
    }
    update_skeleton();
    state::job(
        move || {
            let list = k.text(&cli::get_list(&res.resource, &ns, res.namespaced)).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| format!("kubectl gave no JSON: {e}")));
            let metrics = top_due.then(|| fetch_metrics(&k, &ns, res.is("pods"), res.is("nodes")));
            (list, metrics)
        },
        move |(list, metrics)| {
            if st(|s| s.gen != gen) {
                return;
            }
            st(|s| {
                s.loading = false;
                s.loaded_at = Some(Instant::now());
                if let Some(m) = metrics {
                    if m.pods_asked {
                        s.metrics.pods = m.pods;
                    }
                    if !m.nodes.is_empty() {
                        s.metrics.nodes = m.nodes;
                    }
                    s.metrics.error = m.error;
                    s.metrics_at = Some(Instant::now());
                }
                match list {
                    Ok(v) => {
                        let all = s.ns.is_empty();
                        s.rows = model::rows(&s.res, &v, all, &s.metrics, model::now());
                        s.error = None;
                    }
                    Err(e) => {
                        s.rows.clear();
                        s.error = Some(e);
                    }
                }
            });
            render();
            menu_status();
            update_selection(false);
            if lively::is_busy("k8s.reload-btn") {
                lively::busy_done("k8s.reload-btn", st(|s| s.error.is_none()));
            }
        },
    );
}

fn menu_status() {
    let (err, cluster, at) = st(|s| (s.error.is_some(), s.contexts.iter().find(|c| c.name == s.context).map(|c| c.cluster.clone()).unwrap_or_default(), s.loaded_at));
    ui::set_attr(w("dot"), "Class", if err { "bad" } else if at.is_some() { "good" } else { "muted" });
    menu::status(&if err { "cluster error".to_string() } else { cluster });
}

pub struct Fetched {
    pub pods: std::collections::HashMap<(String, String), (u64, u64)>,
    pub nodes: std::collections::HashMap<String, model::NodeUse>,
    pub error: Option<String>,
    pub pods_asked: bool,
}

/// `kubectl top` for pods and / or nodes (off the UI thread).
pub fn fetch_metrics(k: &cli::Cli, ns: &str, pods: bool, nodes: bool) -> Fetched {
    let mut f = Fetched { pods: Default::default(), nodes: Default::default(), error: None, pods_asked: pods };
    if pods {
        match k.text(&cli::top_pods(ns)) {
            Ok(t) => f.pods = model::parse_top_pods(&t, ns.is_empty(), ns),
            Err(e) => f.error = Some(e),
        }
    }
    if nodes && f.error.is_none() {
        match k.text(&cli::top_nodes()) {
            Ok(t) => f.nodes = model::parse_top_nodes(&t),
            Err(e) => f.error = Some(e),
        }
    }
    f
}

/// Which columns a phone shows: the name, the status (or the first other column) and the age.
pub(super) fn narrow_cols(cols: &[(&'static str, f32, f32, f32)]) -> Vec<usize> {
    let mut keep = vec![0];
    let status = cols.iter().position(|c| c.0 == "Status").or_else(|| cols.iter().enumerate().skip(1).find(|(_, c)| c.0 != "Namespace" && c.0 != "Age").map(|(i, _)| i));
    keep.extend(status);
    if let Some(a) = cols.iter().position(|c| c.0 == "Age") {
        keep.push(a);
    }
    keep
}

/// "3d4h" -> seconds, "120m" -> number... for sorting cells.
pub(super) fn sort_key(cell: &str) -> (u8, f64, String) {
    let c = cell.trim_start_matches(['█', '░', ' ']);
    // memory (512Mi, 1.5Gi) by bytes
    if ["Ki", "Mi", "Gi", "Ti"].iter().any(|u| c.ends_with(u)) && c.starts_with(|x: char| x.is_ascii_digit()) {
        return (0, model::parse_mem(c) as f64, String::new());
    }
    let mut total = 0.0;
    let mut num = String::new();
    let mut is_dur = !c.is_empty();
    for ch in c.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else if let Some(m) = match ch {
            's' => Some(1.0),
            'm' => Some(60.0),
            'h' => Some(3600.0),
            'd' => Some(86400.0),
            'y' => Some(31536000.0),
            _ => None,
        } {
            total += num.parse::<f64>().unwrap_or(0.0) * m;
            num.clear();
        } else {
            is_dur = false;
            break;
        }
    }
    if is_dur && num.is_empty() {
        return (0, total, String::new());
    }
    let lead: String = c.chars().take_while(|x| x.is_ascii_digit() || *x == '.').collect();
    if !lead.is_empty() {
        return (0, lead.parse().unwrap_or(0.0), c.to_lowercase());
    }
    (1, 0.0, c.to_lowercase())
}

/// Draws the table from the state: filter, sort, the columns that fit.
pub fn render() {
    let (res, all, narrow, error, loading, has_rows) = st(|s| (s.res.clone(), s.ns.is_empty(), s.narrow, s.error.clone(), s.loading, !s.rows.is_empty()));
    ui::set_text(w("kindtitle"), &res.label);
    let cols = model::columns(&res, all);
    let keep: Vec<usize> = if narrow { narrow_cols(&cols) } else { (0..cols.len()).collect() };
    let table = w("table");
    // a phone: the name takes what the others leave, the others are kept small
    let mut shown_cols: Vec<(&str, f32, f32, f32)> = keep.iter().map(|i| cols[*i]).map(|c| if narrow { (c.0, if c.0 == "Name" { 120.0 } else if c.0 == "Age" { 56.0 } else { 104.0 }, if c.0 == "Name" { 1.0 } else { 0.0 }, c.3) } else { c }).collect();
    // the check column of the bulk selection (shown column n is column n - 1 of `keep`)
    let check = has_bulk(&res);
    let off = check as usize;
    if check {
        shown_cols.insert(0, bulk::CHECK_COLUMN);
    }
    lw::table_columns(table, &shown_cols);
    let (mut rows, tones, count, ids, all_rows) = st(|s| {
        let q = s.query.clone();
        let mut idx: Vec<usize> = (0..s.rows.len()).filter(|i| q.is_empty() || q.split_whitespace().all(|w| s.rows[*i].haystack().contains(w))).collect();
        if let Some((col, desc)) = s.sort {
            if let Some(&c) = col.checked_sub(off).and_then(|c| keep.get(c)) {
                idx.sort_by(|a, b| {
                    let ka = sort_key(s.rows[*a].cells.get(c).map(|x| x.as_str()).unwrap_or(""));
                    let kb = sort_key(s.rows[*b].cells.get(c).map(|x| x.as_str()).unwrap_or(""));
                    ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
                });
                if desc {
                    idx.reverse();
                }
            }
        }
        s.shown = idx.clone();
        let rows: Vec<Vec<String>> = idx.iter().map(|i| keep.iter().map(|c| s.rows[*i].cells.get(*c).cloned().unwrap_or_default()).collect()).collect();
        let tones: Vec<Vec<(usize, Tone)>> = idx.iter().map(|i| s.rows[*i].tones.iter().filter_map(|(c, t)| keep.iter().position(|k| k == c).map(|p| (p + off, *t))).collect()).collect();
        let ids: Vec<String> = idx.iter().map(|i| id_of(&s.rows[*i].namespace, &s.rows[*i].name)).collect();
        let all_rows: Vec<(String, String)> = s.rows.iter().map(|r| id_of(&r.namespace, &r.name)).map(|i| (i.clone(), i)).collect();
        (rows, tones, (idx.len(), s.rows.len()), ids, all_rows)
    });
    TONES.with(|t| *t.borrow_mut() = tones);
    // the bulk selection (outside the state: its actions read it)
    bulk::update(kbulk::KEY, if check { all_rows } else { Vec::new() }, if check { ids.clone() } else { Vec::new() });
    if check {
        for (r, id) in rows.iter_mut().zip(&ids) {
            r.insert(0, bulk::check_cell(kbulk::KEY, id));
        }
    }
    bulk::draw_bar(kbulk::KEY, w("bulk"));
    ui::visible(w("bulk"), check && !ids.is_empty());
    lw::table_set_rows(table, rows);
    // keep the selected row selected
    let sel = st(|s| s.sel.clone().and_then(|k| s.shown.iter().position(|i| s.rows[*i].key() == k)));
    lw::table_select(table, sel.map(|x| x as i32).unwrap_or(-1));
    let count_text = if loading && !has_rows {
        "loading…".to_string()
    } else if count.0 == count.1 {
        format!("{} {}", count.1, if count.1 == 1 { "object" } else { "objects" })
    } else {
        format!("{} of {}", count.0, count.1)
    };
    ui::set_text(w("count"), &count_text);
    update_skeleton();
    let el = w("error");
    match error {
        Some(e) => {
            ui::set_text(el, &e);
            ui::visible(el, true);
        }
        None => {
            let m = st(|s| (s.res.is("pods") || s.res.is("nodes")).then(|| s.metrics.error.clone()).flatten());
            ui::set_text(el, m.as_deref().unwrap_or(""));
            ui::set_attr(el, "Class", if m.is_some() { "dim" } else { "bad" });
            ui::visible(el, m.is_some());
        }
    }
}

/// Placeholders over the table while its first rows come.
fn update_skeleton() {
    let wait = st(|s| s.loading && s.rows.is_empty() && s.error.is_none());
    let skel = w("skel");
    if wait != (unsafe { Rwidget_get_child_count(skel) } > 0) {
        if wait {
            crate::views::motion::skeleton(skel, 5);
        } else {
            ui::clear(skel);
        }
        ui::visible(skel, wait);
    }
}

fn select_row(row: i32) {
    let key = st(|s| s.shown.get(row.max(0) as usize).and_then(|i| s.rows.get(*i)).map(|r| r.key()));
    if row < 0 || key.is_none() {
        return;
    }
    if st(|s| s.sel == key) {
        return;
    }
    st(|s| {
        s.sel = key;
        s.detail = match s.res.resource.as_str() {
            "secrets" => Detail::Secret(false),
            "configmaps" => Detail::Data,
            "events" => Detail::Data,
            _ => Detail::Describe,
        };
    });
    update_selection(true);
}

fn activate_row(row: i32) {
    select_row(row);
    let Some(r) = st(|s| s.selected_row().cloned()) else { return };
    match st(|s| s.res.resource.clone()).as_str() {
        "pods" => logs::open(&r),
        "customresourcedefinitions" => browse_crd(&r.raw),
        "namespaces" => {
            menu::set_namespace(&r.name);
            set_kind("pods");
        }
        _ => {}
    }
}

/// The objects of a CRD, as a kind of the side list.
fn browse_crd(crd: &Value) {
    let group = crd["spec"]["group"].as_str().unwrap_or("");
    let plural = crd["spec"]["names"]["plural"].as_str().unwrap_or("");
    let kind = crd["spec"]["names"]["kind"].as_str().unwrap_or("");
    if plural.is_empty() {
        return;
    }
    let r = Res { resource: format!("{plural}.{group}"), kind: kind.to_string(), label: kind.to_string(), namespaced: crd["spec"]["scope"].as_str() == Some("Namespaced") };
    st(|s| {
        if !s.customs.iter().any(|c| c.resource == r.resource) {
            s.customs.push(r.clone());
        }
    });
    render_kinds();
    choose(r);
}

/// The actions of the selected object and its detail. `load`: fetch the detail again (a new selection).
fn update_selection(load: bool) {
    let row = st(|s| s.selected_row().cloned());
    let actions = w("actions");
    ui::clear(actions);
    let Some(r) = row else {
        if st(|s| s.sel.is_some()) {
            // the object is gone (deleted)
            st(|s| s.sel = None);
            ui::set_text(w("sel"), "The selected object is gone.");
        }
        return;
    };
    let res = st(|s| s.res.clone());
    let what = if r.namespace.is_empty() { format!("{} {}", res.kind, r.name) } else { format!("{} {}/{}", res.kind, r.namespace, r.name) };
    ui::set_text(w("sel"), &what);
    ui::add_xml(actions, &buttons(&res, &st(|s| s.detail.clone())));
    if load {
        load_detail();
    }
}

fn btn(label: &str, act: &str, tip: &str, class: &str) -> String {
    // named: the changes spin while kubectl works (src/remote/lively.rs)
    format!(r#"<Button Name="k8s.ab:{act}" Text="{}" Tooltip="{}" OnClicked="k8s.act:{act}"{}/>"#, esc(label), esc(tip), if class.is_empty() { String::new() } else { format!(r#" Class="{class}""#) })
}

fn buttons(res: &Res, detail: &Detail) -> String {
    let mut b = String::from(r#"<WrapBox Spacing="6">"#);
    for (label, act, tip, class) in actions_of(res, detail) {
        b += &btn(&label, &act, &tip, &class);
    }
    b += "</WrapBox>";
    b
}

/// The actions of an object of this kind: (label, action, tooltip, class), for its buttons and its menu.
fn actions_of(res: &Res, detail: &Detail) -> Vec<(String, String, String, String)> {
    let mut out: Vec<(String, String, String, String)> = Vec::new();
    let mut b = BtnList(&mut out);
    let r = res.resource.as_str();
    if r != "events" {
        b.add("Describe", "describe", "kubectl describe", "");
        b.add("Events", "events", "The events of this object", "");
    }
    match r {
        "pods" => {
            b.add("\u{f15c} Logs", "logs", "Logs of a container (follow, previous, search)", "");
            b.add("\u{f120} Shell", "shell", "A shell in a container, in the Terminal tab", "");
            b.add("Port-forward…", "forward", "Forward a local port to this pod", "");
        }
        "deployments" | "statefulsets" => {
            b.add("Scale…", "scale", "Number of replicas", "");
            b.add("\u{f021} Restart", "restart", "kubectl rollout restart", "");
            b.add("Rollout status", "rstatus", "", "");
            b.add("History", "rhistory", "kubectl rollout history", "");
            b.add("Undo…", "undo", "kubectl rollout undo", "");
        }
        "daemonsets" => {
            b.add("\u{f021} Restart", "restart", "kubectl rollout restart", "");
            b.add("Rollout status", "rstatus", "", "");
            b.add("History", "rhistory", "", "");
            b.add("Undo…", "undo", "", "");
        }
        "replicasets" => b.add("Scale…", "scale", "", ""),
        "services" => b.add("Port-forward…", "forward", "Forward a local port to this service", ""),
        "secrets" => {
            b.add("Data", "data", "The keys, values hidden", "");
            let revealed = matches!(detail, Detail::Secret(true));
            b.add(if revealed { "\u{f070} Hide values" } else { "\u{f06e} Reveal values" }, "reveal", "Decoded from base64", "");
        }
        "configmaps" => b.add("Data", "data", "", ""),
        "customresourcedefinitions" => b.add("Browse objects", "browse", "The objects of this kind", ""),
        "namespaces" => b.add("Use this namespace", "usens", "", ""),
        _ => {}
    }
    if r != "events" {
        b.add("\u{f040} YAML", "yaml", "View and edit as YAML", "");
        b.add("\u{f1f8} Delete", "delete", "", "danger");
    }
    out
}

struct BtnList<'a>(&'a mut Vec<(String, String, String, String)>);

impl BtnList<'_> {
    fn add(&mut self, label: &str, act: &str, tip: &str, class: &str) {
        self.0.push((label.to_string(), act.to_string(), tip.to_string(), class.to_string()));
    }
}

/// The (resource, name, namespace) of the selected object.
fn target() -> Option<(Res, Row)> {
    st(|s| s.selected_row().cloned().map(|r| (s.res.clone(), r)))
}

fn set_detail(text: &str) {
    state::set_editor(w("detail"), text, false);
}

fn load_detail() {
    let Some((res, r)) = target() else { return };
    let detail = st(|s| s.detail.clone());
    match detail {
        Detail::None => set_detail(""),
        Detail::Describe => {
            set_detail("loading…");
            state::run_kubectl(cli::describe(&res.resource, &r.name, &r.namespace), |out| set_detail(&out.unwrap_or_else(|e| e)));
        }
        Detail::Events => {
            set_detail("loading…");
            state::run_kubectl(cli::object_events(&res.kind, &r.name, &r.namespace), |out| {
                set_detail(&out.and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())).map(|v| model::events_text(&v, model::now())).unwrap_or_else(|e| e));
            });
        }
        Detail::Data => set_detail(&match res.resource.as_str() {
            "configmaps" => model::configmap_text(&r.raw),
            "events" => {
                let e = model::event_info(&r.raw, model::now());
                format!("{} {} on {}\n\n{}\n\nSeen {} time(s), last {} ago.", e.typ, e.reason, e.object, r.raw["message"].as_str().unwrap_or(""), e.count, e.last)
            }
            _ => String::new(),
        }),
        Detail::Secret(reveal) => set_detail(&model::secret_text(&r.raw, reveal)),
        Detail::Output(t) => set_detail(&t),
    }
}

fn show_detail(d: Detail) {
    st(|s| s.detail = d);
    update_selection(true);
}

/// A change of the selected object (kubectl), its button spinning meanwhile; the list again after.
fn change_busy(args: Vec<String>, act: &str, working: &str) {
    let name = format!("k8s.ab:{act}");
    lively::busy_named(&name, working, || {});
    state::run_kubectl(args, move |r| {
        lively::busy_done(&name, r.is_ok());
        match r {
            Ok(out) => {
                crate::views::motion::toast_ok(out.lines().find(|l| !l.trim().is_empty()).unwrap_or("Done").trim());
                refresh();
            }
            Err(e) => crate::views::toast_error(&e),
        }
    });
}

fn act(a: &str) {
    let Some((res, r)) = target() else { return };
    let ns = r.namespace.clone();
    match a {
        "describe" => show_detail(Detail::Describe),
        "events" => show_detail(Detail::Events),
        "data" => show_detail(if res.is("secrets") { Detail::Secret(false) } else { Detail::Data }),
        "reveal" => {
            let on = !matches!(st(|s| s.detail.clone()), Detail::Secret(true));
            show_detail(Detail::Secret(on));
        }
        "logs" => logs::open(&r),
        "shell" => shell::open(&r),
        "forward" => forward::ask(&res, &r),
        "yaml" => {
            yaml::load_resource(&res.resource, &res.kind, &r.name, &ns);
            menu::select_tab(T_YAML);
        }
        "browse" => browse_crd(&r.raw),
        "usens" => {
            menu::set_namespace(&r.name);
            set_kind("pods");
        }
        "delete" => {
            let what = if ns.is_empty() { format!("{} {}", res.kind, r.name) } else { format!("{} {} in {}", res.kind, r.name, ns) };
            let extra = match res.resource.as_str() {
                "namespaces" => "\n\nEverything in this namespace is deleted with it.",
                "persistentvolumeclaims" | "persistentvolumes" => "\n\nIts data may be deleted too (reclaim policy Delete).",
                "pods" => "\n\nA pod of a Deployment, StatefulSet or Job is replaced by a new one.",
                _ => "",
            };
            if !ui::confirm(app::window(), &format!("Delete {}", res.kind), &format!("Delete {what}?{extra}")) {
                return;
            }
            change_busy(cli::delete(&res.resource, &r.name, &ns), "delete", "Deleting…");
        }
        "scale" => {
            let cur = r.raw["spec"]["replicas"].as_i64().unwrap_or(1);
            let Some(v) = crate::views::prompt(&format!("Scale {} {}", res.kind, r.name), "Number of replicas (0 stops every pod)", &cur.to_string()) else { return };
            let Ok(n) = v.trim().parse::<u32>() else {
                crate::views::toast_error("The number of replicas must be a whole number, 0 or more.");
                return;
            };
            if n == 0 && !ui::confirm(app::window(), "Scale to 0", &format!("Scale {} {} to 0 replicas? Every pod of it stops.", res.kind, r.name)) {
                return;
            }
            change_busy(cli::scale(&res.resource, &r.name, &ns, n), "scale", "Scaling…");
        }
        "restart" => {
            if !ui::confirm(app::window(), "Rollout restart", &format!("Restart every pod of {} {}, one after the other (kubectl rollout restart)?", res.kind, r.name)) {
                return;
            }
            change_busy(cli::rollout("restart", &res.resource, &r.name, &ns, 0), "restart", "Restarting…");
        }
        "rstatus" | "rhistory" => {
            let sub = if a == "rstatus" { "status" } else { "history" };
            set_detail("loading…");
            state::run_kubectl(cli::rollout(sub, &res.resource, &r.name, &ns, 0), |out| {
                let t = out.unwrap_or_else(|e| e);
                st(|s| s.detail = Detail::Output(t.clone()));
                set_detail(&t);
            });
        }
        "undo" => {
            let Some(v) = crate::views::prompt(&format!("Undo the rollout of {}", r.name), "Revision to go back to (empty: the previous one). History lists them.", "") else { return };
            let rev = v.trim().parse::<u32>().unwrap_or(0);
            if !v.trim().is_empty() && rev == 0 {
                crate::views::toast_error("A revision is a number.");
                return;
            }
            let to = if rev == 0 { "the previous revision".to_string() } else { format!("revision {rev}") };
            if !ui::confirm(app::window(), "Rollout undo", &format!("Roll {} {} back to {to}?", res.kind, r.name)) {
                return;
            }
            change_busy(cli::rollout("undo", &res.resource, &r.name, &ns, rev), "undo", "Rolling back…");
        }
        _ => {}
    }
}
