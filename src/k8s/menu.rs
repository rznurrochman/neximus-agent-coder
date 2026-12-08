//! The menu itself: building ui/k8s.xml, the bar (kubeconfig, context, namespace), the tabs, the timers and what
//! happens when Neximus quits.
use super::state::{self, st, w, Kubeconfig};
use super::{browser, forward, helm, logs, model, shell, yaml};
use crate::app;
use crate::remote::lively;
use crate::rt;
use crate::ui::{self, esc};
use crate::views::responsive;
use crate::views::services::linux::widgets::on_combo;
use raven::*;
use serde_json::json;
use std::time::Duration;

pub const TABS: [&str; 7] = ["Cluster", "YAML", "Logs", "Terminal", "Port-forwards", "Metrics", "Helm"];
pub const T_CLUSTER: i32 = 0;
pub const T_YAML: i32 = 1;
pub const T_LOGS: i32 = 2;
pub const T_TERM: i32 = 3;
pub const T_PF: i32 = 4;
pub const T_METRICS: i32 = 5;
pub const T_HELM: i32 = 6;

pub fn show(host: Rid) {
    if !st(|s| s.built) {
        build(host);
        st(|s| s.built = true);
        detect_tools();
        reload_all();
        if let Some(t) = std::env::var("NEXIMUS_K8S_TAB").ok().and_then(|v| v.parse::<i32>().ok()) {
            select_tab(t);
        }
    } else {
        detect_tools();
        // back to the menu: a list older than the auto-refresh is loaded again
        if st(|s| s.loaded_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5))) {
            browser::refresh();
        }
    }
}

/// "+ Apply YAML" of the top bar: a new manifest in the YAML tab.
pub fn action() {
    if !st(|s| s.built) {
        return;
    }
    yaml::new_manifest();
    select_tab(T_YAML);
}

/// Stops what the menu started (port-forwards, log streams) when Neximus quits, and removes its temp files.
pub fn shutdown() {
    forward::stop_all();
    logs::stop();
    shell::stop_all();
    let _ = crate::os::fs::remove_dir_all(state::temp_dir());
}

pub fn select_tab(i: i32) {
    ui::select_tab(w("tabs"), i);
}

pub fn active_tab() -> i32 {
    unsafe { Rtab_view_get_active(w("tabs")) }
}

fn build(host: Rid) {
    crate::remote::lively::test_actions();
    let xml = crate::ui_dir().join("k8s.xml");
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&xml.to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.configs = state::load_configs());
    std::thread::spawn(state::remove_stale_temp);

    rt::on("k8s.reload", || {
        lively::busy_named("k8s.reload-btn", "", || {});
        reload_all();
    });
    // a kubeconfig dropped on the menu is added to the list; a manifest (.yaml) opens in the YAML tab
    lively::on_drop(w("root"), |d| {
        if !d.kind.is_empty() {
            return false;
        }
        if d.dropped() {
            if let Some(p) = d.paths.first().cloned() {
                rt::later(0.0, move || drop_file(&p));
            }
        }
        true
    });
    // for scripted checks (NEXIMUS_ACTIONS): a tab, a kind, a row
    rt::on_arg("k8s.tab", |i, _| select_tab(i.parse().unwrap_or(0)));
    rt::on_arg("k8s.kind", |k, _| browser::set_kind(k));
    rt::on("k8s.kc-add", add_kubeconfig);
    rt::on("k8s.kc-del", forget_kubeconfig);
    on_combo(w("kc"), |i| {
        let id = if i <= 0 { String::new() } else { st(|s| s.configs.get(i as usize - 1).map(|c| c.id.clone()).unwrap_or_default()) };
        if st(|s| s.kc == id) {
            return;
        }
        st(|s| {
            s.kc = id.clone();
            s.context.clear();
            s.remember("kubeconfig", json!(id));
        });
        reload_all();
    });
    on_combo(w("ctx"), |i| {
        let Some(c) = st(|s| s.contexts.get(i.max(0) as usize).cloned()) else { return };
        if st(|s| s.context == c.name) {
            return;
        }
        st(|s| {
            s.context = c.name.clone();
            s.ns = if c.namespace.is_empty() { "default".into() } else { c.namespace.clone() };
            let key = format!("context:{}", s.kc);
            s.remember(&key, json!(c.name));
            let ns = s.ns.clone();
            s.remember("namespace", json!(ns));
        });
        load_namespaces();
        browser::changed_scope();
    });
    on_combo(w("ns"), |i| {
        let ns = if i <= 0 { String::new() } else { st(|s| s.namespaces.get(i as usize - 1).cloned().unwrap_or_default()) };
        set_namespace(&ns);
    });
    let auto = w("auto");
    crate::views::services::linux::widgets::set_checked(auto, st(|s| s.auto));
    ui::on_check(auto, |on| st(|s| {
        s.auto = on;
        s.remember("auto", json!(on));
    }));
    ui::on_tab_changed(w("tabs"), tab_changed);
    responsive::tab_picker(w("tabpick"), w("tabs"), &TABS, 900.0);

    browser::build();
    yaml::build();
    logs::build();
    shell::build();
    forward::build();
    helm::build();

    responsive::on_width(|width| {
        if unsafe { Rwidget_is_valid(w("side")) } == 0 {
            return;
        }
        let narrow = width < responsive::PHONE;
        ui::visible(w("side"), !narrow);
        ui::visible(w("kindpick"), narrow);
        ui::visible(w("kindtitle"), !narrow);
        if st(|s| s.narrow) != narrow {
            st(|s| s.narrow = narrow);
            browser::render();
            helm::render();
            if st(|s| s.metrics_at.is_some()) {
                forward::render_metrics();
            }
        }
    });

    // the auto-refresh, the port-forwards' processes and the log viewer
    rt::every(1.0, || {
        if unsafe { Rwindow_is_valid(app::window()) } == 0 {
            return false;
        }
        forward::tick();
        if app::with(|a| a.view != "k8s") {
            return true;
        }
        shell::tick();
        let (auto, loading, at) = st(|s| (s.auto, s.loading, s.loaded_at));
        if !auto {
            return true;
        }
        match active_tab() {
            T_CLUSTER if !loading && at.is_some_and(|t| t.elapsed() >= Duration::from_secs(5)) => browser::refresh(),
            T_METRICS if st(|s| s.metrics_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(10))) => forward::load_metrics(),
            _ => {}
        }
        true
    });
    rt::every(0.3, || {
        if unsafe { Rwindow_is_valid(app::window()) } == 0 {
            return false;
        }
        logs::tick();
        true
    });
}

fn tab_changed(i: i32) {
    match i {
        T_PF => forward::load_targets(false),
        T_METRICS => forward::load_metrics(),
        T_HELM => helm::refresh_if_old(),
        T_TERM => shell::render(),
        _ => {}
    }
}

/// Finds kubectl and helm, and shows how to install the ones that are missing.
pub fn detect_tools() {
    let k = crate::agents::which("kubectl");
    let h = crate::agents::which("helm");
    let changed = st(|s| {
        let c = s.kubectl != k || s.helm != h;
        s.kubectl = k.clone();
        s.helm = h.clone();
        c
    });
    let holder = w("missing");
    ui::clear(holder);
    if k.is_none() {
        ui::add_xml(holder, &missing_card("kubectl", "kubectl is not installed: the Kubernetes menu runs it for everything (lists, logs, shells, YAML, port-forwards)."));
    } else {
        let (path, exists) = state::default_kubeconfig();
        let (kc, configs) = st(|s| (s.kc.clone(), s.configs.len()));
        if kc.is_empty() && !exists {
            ui::add_xml(
                holder,
                &format!(
                    r#"<Border Class="card" Padding="10,8"><VBox Spacing="6"><HBox Spacing="8"><Label Class="bad" Text="&#xf071;"/><Label Wrap="true" Text="{}" Slot.Fill="1"/></HBox><WrapBox Spacing="8"><Button Text="Add a kubeconfig file…" Style="Primary" OnClicked="k8s.kc-add"/></WrapBox></VBox></Border>"#,
                    esc(&format!("No kubeconfig at {path}. Add a kubeconfig file{}, or set $KUBECONFIG before starting Neximus.", if configs > 0 { " or pick one you added" } else { "" }))
                ),
            );
        }
    }
    let hh = w("h-missing");
    ui::clear(hh);
    if h.is_none() {
        ui::add_xml(hh, &missing_card("helm", "helm is not installed: the Helm tab needs it for releases, charts and repositories."));
    }
    if changed && st(|s| s.built) {
        helm::render();
    }
}

fn missing_card(dep: &str, text: &str) -> String {
    format!(
        r#"<Border Class="card" Padding="10,8"><VBox Spacing="6"><HBox Spacing="8"><Label Class="bad" Text="&#xf071;"/><Label Wrap="true" Text="{}" Slot.Fill="1"/></HBox><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/><WrapBox Spacing="8"><Button Text="How to install" Style="Primary" OnClicked="help.open:dep:{dep}"/><Button Text="Check again" OnClicked="k8s.reload"/></WrapBox></VBox></Border>"#,
        esc(text),
        esc(&crate::views::help::install_hint(dep))
    )
}

// ---------- kubeconfig, contexts, namespaces ----------

fn render_bar() {
    let (configs, kc, contexts, ctx, namespaces, ns, err) = st(|s| (s.configs.clone(), s.kc.clone(), s.contexts.clone(), s.context.clone(), s.namespaces.clone(), s.ns.clone(), s.config_error.clone()));
    let (path, _) = state::default_kubeconfig();
    let short = |p: &str| p.replace(&crate::store::home().to_string_lossy().to_string(), "~");
    let mut items = vec![format!("Default ({})", short(&path))];
    items.extend(configs.iter().map(|c| c.name.clone()));
    let sel = configs.iter().position(|c| c.id == kc).map(|i| i as i32 + 1).unwrap_or(0);
    state::combo_set(w("kc"), &items, sel);
    ui::visible(w("kc-del"), sel > 0);
    let names: Vec<String> = if contexts.is_empty() { vec!["(no context)".into()] } else { contexts.iter().map(|c| c.name.clone()).collect() };
    state::combo_set(w("ctx"), &names, contexts.iter().position(|c| c.name == ctx).unwrap_or(0) as i32);
    let mut ns_items = vec!["All namespaces".to_string()];
    let mut list = namespaces.clone();
    if !ns.is_empty() && !list.contains(&ns) {
        list.push(ns.clone());
        list.sort();
    }
    ns_items.extend(list.iter().cloned());
    st(|s| s.namespaces = list.clone());
    state::combo_set(w("ns"), &ns_items, if ns.is_empty() { 0 } else { list.iter().position(|n| *n == ns).map(|i| i as i32 + 1).unwrap_or(0) });
    let dot = w("dot");
    let (class, status) = match (&err, st(|s| s.error.is_some()), st(|s| s.loaded_at.is_some())) {
        (Some(_), _, _) => ("bad", "no kubeconfig context".to_string()),
        (None, true, _) => ("bad", "cluster error".to_string()),
        (None, false, true) => ("good", contexts.iter().find(|c| c.name == ctx).map(|c| c.cluster.clone()).unwrap_or_default()),
        _ => ("muted", String::new()),
    };
    ui::set_attr(dot, "Class", class);
    ui::set_text(w("status"), &status);
}

pub fn status(text: &str) {
    ui::set_text(w("status"), text);
}

/// Reads the kubeconfig again (contexts), then the namespaces and the list.
pub fn reload_all() {
    detect_tools();
    let Some(k) = st(|s| s.kubectl.as_ref().map(|p| super::cli::Cli { program: p.clone(), globals: super::cli::Target { kubeconfig: s.kubeconfig_path(), context: None }.kubectl() })) else {
        render_bar();
        browser::show_error(&format!("kubectl is not installed. {}", state::install_line("kubectl")));
        return;
    };
    status("reading the kubeconfig…");
    state::job(
        move || k.text(&super::cli::config_view()),
        |r| {
            match r.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string())) {
                Ok(cfg) => {
                    let (mut contexts, current) = model::contexts(&cfg);
                    // the contexts by name (natural order: "dev 2" before "dev 10")
                    contexts.sort_by(|a, b| crate::views::sort::natural_cmp(&a.name, &b.name));
                    st(|s| {
                        let key = format!("context:{}", s.kc);
                        let remembered = s.prefs.get(&key).and_then(|v| v.as_str()).map(String::from);
                        let first_time = s.prefs.get("namespace").is_none();
                        s.config_error = if contexts.is_empty() { Some("This kubeconfig has no context.".into()) } else { None };
                        let pick = [Some(s.context.clone()), remembered, Some(current.clone())].into_iter().flatten().find(|c| contexts.iter().any(|x| &x.name == c));
                        s.context = pick.or_else(|| contexts.first().map(|c| c.name.clone())).unwrap_or_default();
                        if first_time {
                            // never picked: the context's own namespace
                            s.ns = contexts.iter().find(|c| c.name == s.context).map(|c| c.namespace.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "default".into());
                        }
                        s.contexts = contexts;
                    });
                }
                Err(e) => st(|s| {
                    s.contexts.clear();
                    s.context.clear();
                    s.config_error = Some(e);
                }),
            }
            render_bar();
            if let Some(e) = st(|s| s.config_error.clone()) {
                browser::show_error(&e);
                return;
            }
            load_namespaces();
            browser::refresh();
            if active_tab() == T_HELM {
                helm::refresh();
            }
        },
    );
}

pub fn load_namespaces() {
    state::run_kubectl(super::cli::namespaces(), |r| {
        if let Ok(list) = r.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string())) {
            st(|s| s.namespaces = model::namespace_names(&list));
        }
        // a namespace list that is not allowed (RBAC) keeps the one picked
        render_bar();
    });
}

pub fn set_namespace(ns: &str) {
    if st(|s| s.ns == ns) {
        return;
    }
    st(|s| {
        s.ns = ns.to_string();
        s.remember("namespace", json!(ns));
    });
    render_bar();
    browser::changed_scope();
    match active_tab() {
        T_PF => forward::load_targets(true),
        T_METRICS => forward::load_metrics(),
        T_HELM => helm::refresh(),
        _ => {}
    }
}

fn add_kubeconfig() {
    let start = crate::store::home().join(".kube");
    let Some(path) = pick_any(&start.to_string_lossy()) else { return };
    add_kubeconfig_path(path);
}

/// A file dropped on the menu: a kubeconfig joins the list, anything else opens in the YAML tab.
fn drop_file(path: &str) {
    let text = crate::os::fs::read_to_string(path).unwrap_or_default();
    if text.contains("clusters:") && text.contains("contexts:") {
        return add_kubeconfig_path(path.to_string());
    }
    let lower = path.to_lowercase();
    if lower.ends_with(".yaml") || lower.ends_with(".yml") || lower.ends_with(".json") {
        select_tab(T_YAML);
        super::yaml::open_file(path);
    } else {
        crate::views::toast_error("Drop a kubeconfig, or a manifest (.yaml, .yml, .json) to open it in the YAML tab.");
    }
}

fn add_kubeconfig_path(path: String) {
    let text = crate::os::fs::read_to_string(&path).unwrap_or_default();
    if !(text.contains("clusters") || text.contains("contexts")) {
        ui::alert(app::window(), "Not a kubeconfig", &format!("{path} has no clusters or contexts: it does not look like a kubeconfig file."));
        return;
    }
    let file = std::path::Path::new(&path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
    let Some(name) = crate::views::prompt("Add a kubeconfig", "A name for this kubeconfig file", &file) else { return };
    let k = Kubeconfig { id: crate::agents::uuid(), name: if name.trim().is_empty() { file } else { name.trim().to_string() }, path: path.clone() };
    app::with(|a| a.store.put(state::KC_COLLECTION, &k.id, &json!({"id": k.id, "name": k.name, "path": k.path, "addedAt": crate::term::session::now_ms()})));
    st(|s| {
        s.configs = state::load_configs();
        s.kc = k.id.clone();
        s.context.clear();
        s.remember("kubeconfig", json!(k.id));
    });
    reload_all();
}

/// Takes the kubeconfig out of the list at once (the file stays); Undo puts it back and picks it again.
fn forget_kubeconfig() {
    let Some(k) = st(|s| s.configs.iter().find(|c| c.id == s.kc).cloned()) else { return };
    let Some(saved) = app::with(|a| a.store.items(state::KC_COLLECTION)).into_iter().find(|x| x["id"].as_str() == Some(k.id.as_str())) else { return };
    let id = k.id.clone();
    crate::views::motion::toast_undo(&format!("{} removed from the list (the file stays)", k.name), move || {
        app::with(|a| a.store.put(state::KC_COLLECTION, &id, &saved));
        st(|s| {
            s.configs = state::load_configs();
            s.kc = id.clone();
            s.context.clear();
            s.remember("kubeconfig", json!(id));
        });
        reload_all();
        crate::views::motion::toast_ok("Kubeconfig restored");
    });
    app::with(|a| a.store.delete(state::KC_COLLECTION, &k.id));
    st(|s| {
        s.configs = state::load_configs();
        s.kc.clear();
        s.context.clear();
        s.remember("kubeconfig", json!(""));
    });
    reload_all();
}

/// Any file (a kubeconfig has no extension).
fn pick_any(dir: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr("Kubeconfig file");
        let d = cstr(dir);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.directory = d.as_ptr();
        let path = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!path.is_empty()).then_some(path)
    }
}

/// For the command palette: a few direct ways into the menu (bound here, as the palette may open before the menu).
pub fn palette_entries() -> Vec<(String, String)> {
    rt::on_arg("k8s.go", |what, _| {
        crate::show_view("k8s");
        let what = what.to_string();
        rt::later(0.05, move || match what.as_str() {
            "yaml" => action(),
            "helm" => select_tab(T_HELM),
            "pf" => select_tab(T_PF),
            "metrics" => select_tab(T_METRICS),
            kind => {
                select_tab(T_CLUSTER);
                browser::set_kind(kind);
            }
        });
    });
    let mut v: Vec<(String, String)> = ["pods", "deployments", "services", "nodes", "events", "secrets"]
        .iter()
        .filter_map(|k| model::Res::builtin(k))
        .map(|r| (format!("Kubernetes: {}", r.label), format!("k8s.go:{}", r.resource)))
        .collect();
    v.push(("Kubernetes: apply YAML".into(), "k8s.go:yaml".into()));
    v.push(("Kubernetes: Helm releases".into(), "k8s.go:helm".into()));
    v.push(("Kubernetes: port-forwards".into(), "k8s.go:pf".into()));
    v.push(("Kubernetes: CPU and memory (kubectl top)".into(), "k8s.go:metrics".into()));
    v
}
