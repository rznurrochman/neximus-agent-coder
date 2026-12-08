//! The Helm tab: releases (`helm list`), their status, values and history, upgrade, rollback, uninstall, installing
//! a chart, and the chart repositories.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::cli::{self, Chart};
use super::model::{self, Release, Tone};
use super::state::{self, st, w};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::services::linux::widgets as lw;
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Helm {
    releases: Vec<Release>,
    shown: Vec<usize>,
    query: String,
    sel: Option<(String, String)>,
    error: Option<String>,
    loaded: Option<Instant>,
    loading: bool,
    gen: u64,
}

thread_local! {
    static H: RefCell<Helm> = RefCell::new(Helm::default());
    static TONES: RefCell<Vec<Option<Tone>>> = const { RefCell::new(Vec::new()) };
}

fn h<R>(f: impl FnOnce(&mut Helm) -> R) -> R {
    H.with(|x| f(&mut x.borrow_mut()))
}

const COLS: &[(&str, f32, f32, f32)] = &[("Release", 160.0, 1.0, 0.0), ("Namespace", 120.0, 0.0, 0.0), ("Revision", 100.0, 0.0, 1.0), ("Status", 150.0, 0.0, 0.0), ("Chart", 200.0, 0.6, 0.0), ("App version", 100.0, 0.0, 0.0), ("Updated", 145.0, 0.0, 0.0)];
const STATUS_COL: usize = 3;

pub fn build() {
    let table = w("h-table");
    lw::table_init(
        table,
        Some(Box::new(|row, col| {
            if col != STATUS_COL && !(col == 1 && st(|s| s.narrow)) {
                return None;
            }
            TONES.with(|t| t.borrow().get(row).copied().flatten()).map(super::browser::tone_rgb)
        })),
        None,
        Some(Box::new(select)),
        None,
    );
    ui::on_text_changed(w("h-search"), |q| {
        h(|x| x.query = q.to_lowercase());
        render();
    });
    ui::on_check(w("h-all"), |_| refresh());
    crate::remote::lively::table_menu(table, |x, y| {
        let Some(r) = selected() else { return };
        let items: Vec<(&str, String)> = vec![
            ("Status", "k8s.h:status".into()),
            ("Values", "k8s.h:values".into()),
            ("All values", "k8s.h:allvalues".into()),
            ("History", "k8s.h:history".into()),
            ("-", String::new()),
            ("Upgrade…", "k8s.h:upgrade".into()),
            ("Roll back…", "k8s.h:rollback".into()),
            ("Copy name", format!("k8s.copy:{}", r.name)),
            ("-", String::new()),
            ("Uninstall…", "k8s.h:uninstall".into()),
        ];
        ui::context_menu(crate::app::window(), x, y, &items);
    });
    rt::on_arg("k8s.h", |a, _| act(a));
    rt::on_arg("k8s.h-select", |n, _| {
        let row = n.parse::<i32>().unwrap_or(0);
        lw::table_select(w("h-table"), row);
        select(row);
    });
    render();
}

fn select(row: i32) {
    let key = h(|x| x.shown.get(row.max(0) as usize).and_then(|i| x.releases.get(*i)).map(|r| (r.namespace.clone(), r.name.clone())));
    if row >= 0 && key.is_some() && h(|x| x.sel != key) {
        h(|x| x.sel = key);
        render_selection();
        act("status");
    }
}

fn selected() -> Option<Release> {
    h(|x| x.sel.clone().and_then(|(ns, n)| x.releases.iter().find(|r| r.namespace == ns && r.name == n).cloned()))
}

/// Loads the releases when they are older than 15 s (the tab is shown).
pub fn refresh_if_old() {
    if h(|x| x.loaded.is_none_or(|t| t.elapsed() > Duration::from_secs(15))) {
        refresh();
    } else {
        render();
    }
}

pub fn refresh() {
    let Some(hc) = st(|s| s.helm_cli()) else {
        render();
        return;
    };
    let ns = if state::checked(w("h-all")) { String::new() } else { st(|s| s.ns.clone()) };
    let gen = h(|x| {
        x.gen += 1;
        x.loading = true;
        x.gen
    });
    ui::set_text(w("h-count"), "loading…");
    state::job(move || hc.text(&cli::helm_list(&ns)).and_then(|t| model::parse_releases(&t)), move |r| {
        if h(|x| x.gen != gen) {
            return;
        }
        h(|x| {
            x.loading = false;
            x.loaded = Some(Instant::now());
            match r {
                Ok(v) => {
                    x.releases = v;
                    x.error = None;
                }
                Err(e) => {
                    x.releases.clear();
                    x.error = Some(e);
                }
            }
        });
        render();
    });
}

pub fn render() {
    let missing = st(|s| s.helm.is_none());
    let table = w("h-table");
    let narrow = st(|s| s.narrow);
    let keep: Vec<usize> = if narrow { vec![0, STATUS_COL] } else { (0..COLS.len()).collect() };
    lw::table_columns(table, &keep.iter().map(|i| COLS[*i]).collect::<Vec<_>>());
    let (rows, tones, count, err) = h(|x| {
        let q = x.query.clone();
        x.shown = (0..x.releases.len()).filter(|i| {
            let r = &x.releases[*i];
            q.is_empty() || format!("{} {} {} {}", r.name, r.namespace, r.chart, r.status).to_lowercase().contains(&q)
        }).collect();
        let rows: Vec<Vec<String>> = x
            .shown
            .iter()
            .map(|i| {
                let r = &x.releases[*i];
                let all = [r.name.clone(), r.namespace.clone(), r.revision.to_string(), r.status.clone(), r.chart.clone(), r.app_version.clone(), r.updated.clone()];
                keep.iter().map(|c| all[*c].clone()).collect()
            })
            .collect();
        let tones: Vec<Option<Tone>> = x.shown.iter().map(|i| Some(x.releases[*i].tone())).collect();
        (rows, tones, (x.shown.len(), x.releases.len()), x.error.clone())
    });
    TONES.with(|t| *t.borrow_mut() = tones);
    lw::table_set_rows(table, rows);
    let sel = h(|x| x.sel.clone().and_then(|k| x.shown.iter().position(|i| (x.releases[*i].namespace.clone(), x.releases[*i].name.clone()) == k)));
    lw::table_select(table, sel.map(|s| s as i32).unwrap_or(-1));
    ui::set_text(w("h-count"), &if missing { String::new() } else if count.0 == count.1 { format!("{} releases", count.1) } else { format!("{} of {}", count.0, count.1) });
    let e = w("h-error");
    ui::visible(e, err.is_some() && !missing);
    ui::set_text(e, err.as_deref().unwrap_or(""));
    render_selection();
}

fn render_selection() {
    let r = selected();
    ui::visible(w("h-actions"), r.is_some());
    ui::set_text(
        w("h-sel"),
        &match &r {
            Some(r) => format!("{} in {} · {} · revision {} · {}", r.name, r.namespace, r.chart, r.revision, r.status),
            None => "Select a release for its status, values and history.".into(),
        },
    );
}

fn out(text: &str) {
    state::set_editor(w("h-out"), text, false);
}

fn act(a: &str) {
    match a {
        "refresh" => return refresh(),
        "repos" => return repos(),
        "install" => return install(),
        _ => {}
    }
    let Some(r) = selected() else { return };
    match a {
        "status" => {
            out("loading…");
            state::run_helm(cli::helm_status(&r.name, &r.namespace), |o| out(&o.unwrap_or_else(|e| e)));
        }
        "values" | "allvalues" => {
            out("loading…");
            state::run_helm(cli::helm_values(&r.name, &r.namespace, a == "allvalues"), |o| out(&o.map(|t| if t.trim().is_empty() || t.trim() == "null" { "No values were given (the chart's defaults are used): All values shows them.".into() } else { t }).unwrap_or_else(|e| e)));
        }
        "history" => {
            out("loading…");
            state::run_helm(cli::helm_history(&r.name, &r.namespace), |o| out(&o.and_then(|t| model::parse_history(&t)).map(|h| model::history_text(&h)).unwrap_or_else(|e| e)));
        }
        "upgrade" => upgrade(&r),
        "rollback" => rollback(&r),
        "uninstall" => {
            if !ui::confirm(app::window(), "Uninstall release", &format!("Uninstall {} from {}? Every resource of the release is deleted (persistent volume claims may stay).", r.name, r.namespace)) {
                return;
            }
            state::run_helm(cli::helm_uninstall(&r.name, &r.namespace), |o| match o {
                Ok(t) => {
                    out(&t);
                    crate::views::toast(t.lines().next().unwrap_or("Uninstalled"));
                    h(|x| x.sel = None);
                    refresh();
                }
                Err(e) => {
                    out(&e);
                    crate::views::toast_error("helm uninstall failed");
                }
            });
        }
        _ => {}
    }
}

/// Runs a change (upgrade, install, rollback): its output in the pane, the list again after.
fn run_change(args: Vec<String>, what: &'static str) {
    out(&format!("{what}…"));
    state::run_helm(args, move |o| match o {
        Ok(t) => {
            out(&t);
            crate::views::toast(&format!("{what}: done"));
            refresh();
        }
        Err(e) => {
            out(&e);
            crate::views::toast_error(&format!("{what} failed"));
        }
    });
}

/// The fields of the install / upgrade dialog.
struct Form {
    release: String,
    chart: String,
    namespace: String,
    version: String,
    file: String,
    inline: String,
    reuse: bool,
    create_ns: bool,
}

fn chart_dialog(title: &str, upgrade: bool, f: Form) -> Option<Form> {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}" Height="{height}">
  <VBox Spacing="8">
    <Label Text="{title}" TextSize="16"/>
    <ScrollBox Slot.Fill="1"><VBox Spacing="6" Slot.Padding="0,0,10,0">
      <Label Class="dim" Text="Release name"/>
      <TextInput Name="k8s.hd-release" Text="{release}"{ro}/>
      <Label Class="dim" Text="Chart: repo/chart (see Repositories), a local folder or .tgz, or an oci:// URL"/>
      <HBox Spacing="6"><TextInput Name="k8s.hd-chart" Text="{chart}" Slot.Fill="1"/><Button Name="k8s.hd-search" Text="Search…" Tooltip="helm search repo"/></HBox>
      <ComboBox Name="k8s.hd-found" Visibility="Collapsed"/>
      <Label Class="dim" Text="Namespace"/>
      <TextInput Name="k8s.hd-ns" Text="{ns}"{ro}/>
      <Checkbox Name="k8s.hd-createns" Text="Create the namespace when it does not exist" Checked="{create}" Visibility="{show_create}"/>
      <Label Class="dim" Text="Chart version (empty: the latest)"/>
      <TextInput Name="k8s.hd-version" Text="{version}"/>
      <Label Class="dim" Text="Values file (optional)"/>
      <HBox Spacing="6"><TextInput Name="k8s.hd-file" Text="{file}" Slot.Fill="1"/><Button Name="k8s.hd-browse" Text="File…"/></HBox>
      <Checkbox Name="k8s.hd-reuse" Text="Reuse the release's values (--reuse-values), then apply the ones below" Checked="{reuse}" Visibility="{show_reuse}"/>
      <Label Class="dim" Text="Values (YAML, applied after the file)"/>
      <TextEditor Name="k8s.hd-inline" LineNumbers="true" TabSize="2" TabSpaces="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Height="200"/>
    </VBox></ScrollBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="k8s.hd-cancel" Text="Cancel"/><Button Name="k8s.hd-ok" Text="{ok}" Style="Primary"/></HBox>
  </VBox>
</Border>"#,
        width = lw::fit_width(620.0),
        height = lw::fit_height(720.0),
        title = esc(title),
        release = esc(&f.release),
        chart = esc(&f.chart),
        ns = esc(&f.namespace),
        version = esc(&f.version),
        file = esc(&f.file),
        ro = if upgrade { r#" ReadOnly="true""# } else { "" },
        create = f.create_ns,
        show_create = if upgrade { "Collapsed" } else { "Visible" },
        reuse = f.reuse,
        show_reuse = if upgrade { "Visible" } else { "Collapsed" },
        ok = if upgrade { "Upgrade" } else { "Install" },
    );
    let result: Rc<RefCell<Option<Form>>> = Rc::new(RefCell::new(None));
    let r2 = result.clone();
    let inline = f.inline.clone();
    lw::run(&xml, move |c| {
        let ed = find(c, "k8s.hd-inline");
        state::use_yaml(ed);
        state::set_editor(ed, &inline, false);
        lw::on_click(find(c, "k8s.hd-cancel"), move || lw::close(c, 0));
        lw::on_click(find(c, "k8s.hd-browse"), move || {
            if let Some(p) = state::pick_file("A values file", None) {
                ui::set_input_text(find(c, "k8s.hd-file"), &p);
            }
        });
        let found: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let f2 = found.clone();
        lw::on_combo(find(c, "k8s.hd-found"), move |i| {
            if let Some(n) = f2.borrow().get(i.max(0) as usize) {
                ui::set_input_text(find(c, "k8s.hd-chart"), n);
            }
        });
        lw::on_click(find(c, "k8s.hd-search"), move || {
            let q = ui::input_text(find(c, "k8s.hd-chart"));
            let q = q.rsplit('/').next().unwrap_or("").to_string();
            let found = found.clone();
            state::run_helm(cli::helm_search(&q), move |o| {
                let hits = o.map(|t| model::parse_search(&t)).unwrap_or_default();
                if unsafe { Rwidget_is_valid(c) } == 0 {
                    return;
                }
                let combo = find(c, "k8s.hd-found");
                if hits.is_empty() {
                    crate::views::toast_error("No chart found in your repositories (add one with Repositories…, then update them).");
                    return;
                }
                *found.borrow_mut() = hits.iter().map(|x| x.0.clone()).collect();
                let labels: Vec<String> = hits.iter().map(|x| format!("{}  {} (app {})", x.0, x.1, x.2)).collect();
                state::combo_set(combo, &labels, 0);
                ui::visible(combo, true);
                ui::set_input_text(find(c, "k8s.hd-chart"), &hits[0].0);
            });
        });
        lw::on_click(find(c, "k8s.hd-ok"), move || {
            let get = |n: &str| ui::input_text(find(c, n)).trim().to_string();
            *r2.borrow_mut() = Some(Form {
                release: get("k8s.hd-release"),
                chart: get("k8s.hd-chart"),
                namespace: get("k8s.hd-ns"),
                version: get("k8s.hd-version"),
                file: get("k8s.hd-file"),
                inline: ui::editor_text(find(c, "k8s.hd-inline")),
                reuse: state::checked(find(c, "k8s.hd-reuse")),
                create_ns: state::checked(find(c, "k8s.hd-createns")),
            });
            lw::close(c, 1);
        });
    });
    let r = result.borrow_mut().take();
    r
}

/// The values of a form as files for helm: the file given, then the inline YAML written to a private temp file.
fn values_files(f: &Form) -> Result<Vec<String>, String> {
    let mut v = Vec::new();
    if !f.file.is_empty() {
        if !std::path::Path::new(&f.file).nx_is_file() {
            return Err(format!("{} does not exist.", f.file));
        }
        v.push(f.file.clone());
    }
    let inline = f.inline.lines().filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join("\n");
    if !inline.trim().is_empty() {
        model::check_yaml(&f.inline).map_err(|e| format!("The values do not parse as YAML: {e}"))?;
        v.push(state::write_temp(&format!("values-{}.yaml", crate::agents::uuid()), &f.inline)?);
    }
    Ok(v)
}

fn upgrade(r: &Release) {
    let r = r.clone();
    // the values given so far, to edit
    out("loading the release's values…");
    state::run_helm(cli::helm_values(&r.name, &r.namespace, false), move |o| {
        let current = o.ok().filter(|t| t.trim() != "null").unwrap_or_default();
        out("");
        let form = Form {
            release: r.name.clone(),
            chart: r.chart_name(),
            namespace: r.namespace.clone(),
            version: String::new(),
            file: String::new(),
            inline: if current.trim().is_empty() { "# values to set, e.g.\n# replicaCount: 2\n".into() } else { current },
            reuse: false,
            create_ns: false,
        };
        let Some(f) = chart_dialog(&format!("Upgrade {}", r.name), true, form) else { return };
        if f.chart.is_empty() {
            crate::views::toast_error("Type the chart (e.g. bitnami/nginx).");
            return;
        }
        let values = match values_files(&f) {
            Ok(v) => v,
            Err(e) => return crate::views::toast_error(&e),
        };
        let c = Chart { release: f.release, chart: f.chart, namespace: f.namespace, version: f.version, values, reuse_values: f.reuse, create_namespace: false };
        run_change(cli::helm_upgrade(&c), "Upgrade");
    });
}

fn install() {
    if st(|s| s.helm.is_none()) {
        crate::views::toast_error(&format!("helm is not installed. {}", state::install_line("helm")));
        return;
    }
    let ns = st(|s| if s.ns.is_empty() { "default".to_string() } else { s.ns.clone() });
    let form = Form { release: String::new(), chart: String::new(), namespace: ns, version: String::new(), file: String::new(), inline: "# values to set, e.g.\n# replicaCount: 2\n".into(), reuse: false, create_ns: true };
    let Some(f) = chart_dialog("Install a chart", false, form) else { return };
    if !model::valid_name(&f.release) {
        crate::views::toast_error("The release name must be lowercase letters, digits, '-' or '.', at most 53 characters.");
        return;
    }
    if f.chart.is_empty() || f.namespace.is_empty() {
        crate::views::toast_error("Type the chart and the namespace.");
        return;
    }
    let values = match values_files(&f) {
        Ok(v) => v,
        Err(e) => return crate::views::toast_error(&e),
    };
    let c = Chart { release: f.release, chart: f.chart, namespace: f.namespace, version: f.version, values, reuse_values: false, create_namespace: f.create_ns };
    run_change(cli::helm_install(&c), "Install");
}

fn rollback(r: &Release) {
    let r = r.clone();
    out("loading the history…");
    state::run_helm(cli::helm_history(&r.name, &r.namespace), move |o| {
        let revs = match o.and_then(|t| model::parse_history(&t)) {
            Ok(v) => v,
            Err(e) => return out(&e),
        };
        out(&model::history_text(&revs));
        let older: Vec<model::Revision> = revs.iter().rev().filter(|x| x.revision != r.revision).cloned().collect();
        if older.is_empty() {
            crate::views::toast_error("This release has no other revision to go back to.");
            return;
        }
        let labels: Vec<String> = older.iter().map(|x| format!("{} · {} · {} · {}", x.revision, x.chart, x.updated, x.status)).collect();
        let xml = format!(
            r#"<Border Class="dialog panel" Padding="18" Width="{}">
  <VBox Spacing="10">
    <Label Text="Roll back {}" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="Now at revision {}. Pick the revision to go back to: helm makes a new revision with its chart and values."/>
    <ComboBox Name="k8s.hr-rev"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="k8s.hr-cancel" Text="Cancel"/><Button Name="k8s.hr-ok" Text="Roll back" Style="Primary"/></HBox>
  </VBox>
</Border>"#,
            lw::fit_width(460.0),
            esc(&r.name),
            r.revision
        );
        let pick: Rc<RefCell<Option<u32>>> = Rc::new(RefCell::new(None));
        let p2 = pick.clone();
        let revs2 = older.clone();
        lw::run(&xml, move |c| {
            let combo = find(c, "k8s.hr-rev");
            state::combo_set(combo, &labels, 0);
            lw::on_click(find(c, "k8s.hr-cancel"), move || lw::close(c, 0));
            lw::on_click(find(c, "k8s.hr-ok"), move || {
                *p2.borrow_mut() = revs2.get(state::combo_get(combo).max(0) as usize).map(|x| x.revision);
                lw::close(c, 1);
            });
        });
        let Some(rev) = *pick.borrow() else { return };
        if !ui::confirm(app::window(), "Roll back", &format!("Roll {} back to revision {rev}?", r.name)) {
            return;
        }
        run_change(cli::helm_rollback(&r.name, &r.namespace, rev), "Rollback");
    });
}

// ---------- repositories ----------

fn repos() {
    if st(|s| s.helm.is_none()) {
        crate::views::toast_error(&format!("helm is not installed. {}", state::install_line("helm")));
        return;
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}" Height="{}">
  <VBox Spacing="10">
    <WrapBox Spacing="8"><Label Text="Chart repositories" TextSize="16" Slot.VAlign="Center"/><Button Name="k8s.hp-update" Text="&#xf021; Update all" Tooltip="helm repo update: the latest chart lists"/></WrapBox>
    <ScrollBox Slot.Fill="1"><VBox Name="k8s.hp-list" Spacing="6" Slot.Padding="0,0,8,0"/></ScrollBox>
    <Label Class="dim" Text="Add a repository"/>
    <WrapBox Spacing="6"><TextInput Name="k8s.hp-name" Placeholder="Name, e.g. bitnami" Width="150"/><TextInput Name="k8s.hp-url" Placeholder="https://charts.bitnami.com/bitnami" Width="290"/><Button Name="k8s.hp-add" Text="Add" Style="Primary"/></WrapBox>
    <Label Name="k8s.hp-msg" Class="muted" Wrap="true" Text=""/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="k8s.hp-close" Text="Close"/></HBox>
  </VBox>
</Border>"#,
        lw::fit_width(560.0),
        lw::fit_height(520.0)
    );
    lw::run(&xml, |c| {
        let fill: Rc<dyn Fn()> = Rc::new(move || {
            let list = find(c, "k8s.hp-list");
            state::run_helm(cli::helm_repo_list(), move |o| {
                if unsafe { Rwidget_is_valid(list) } == 0 {
                    return;
                }
                ui::clear(list);
                let repos = o.map(|t| model::parse_repos(&t)).unwrap_or_default();
                if repos.is_empty() {
                    ui::add_xml(list, r#"<Label Class="dim" Wrap="true" Text="No repository yet. Add one below (for example bitnami, https://charts.bitnami.com/bitnami)."/>"#);
                }
                for (name, url) in repos {
                    let item = ui::add_xml(list, &format!(r#"<Border Class="card" Padding="8"><WrapBox Spacing="8"><Label Text="{}" TextSize="14" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/><Button Name="rm" Text="&#xf1f8; Remove" Class="danger"/></WrapBox></Border>"#, esc(&name), esc(&url)));
                    let n = name.clone();
                    lw::on_click(find(item, "rm"), move || {
                        if !ui::confirm(app::window(), "Remove repository", &format!("Remove the chart repository {n}? Releases installed from it keep running.")) {
                            return;
                        }
                        state::run_helm(cli::helm_repo_remove(&n), move |o| {
                            match o {
                                Ok(t) => crate::views::toast(t.trim()),
                                Err(e) => crate::views::toast_error(&e),
                            }
                            if unsafe { Rwidget_is_valid(item) } != 0 {
                                ui::visible(item, false);
                            }
                        });
                    });
                }
            });
        });
        fill();
        lw::on_click(find(c, "k8s.hp-close"), move || lw::close(c, 0));
        lw::on_click(find(c, "k8s.hp-update"), move || {
            let msg = find(c, "k8s.hp-msg");
            ui::set_text(msg, "updating…");
            state::run_helm(cli::helm_repo_update(), move |o| {
                if unsafe { Rwidget_is_valid(msg) } != 0 {
                    ui::set_text(msg, o.unwrap_or_else(|e| e).trim());
                }
            });
        });
        let f2 = fill.clone();
        lw::on_click(find(c, "k8s.hp-add"), move || {
            let name = ui::input_text(find(c, "k8s.hp-name")).trim().to_string();
            let url = ui::input_text(find(c, "k8s.hp-url")).trim().to_string();
            if !model::valid_name(&name) || !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("oci://")) {
                crate::views::toast_error("Give a name (lowercase letters, digits, '-') and an http(s):// URL.");
                return;
            }
            let msg = find(c, "k8s.hp-msg");
            ui::set_text(msg, "adding…");
            let f3 = f2.clone();
            state::run_helm(cli::helm_repo_add(&name, &url), move |o| {
                if unsafe { Rwidget_is_valid(msg) } == 0 {
                    return;
                }
                ui::set_text(msg, o.unwrap_or_else(|e| e).trim());
                ui::set_input_text(find(c, "k8s.hp-name"), "");
                ui::set_input_text(find(c, "k8s.hp-url"), "");
                f3();
            });
        });
    });
}
