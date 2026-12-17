//! The Dependencies tab of Help: the items grouped by function (status, version, the version policy, what they are
//! for, a checkbox), the presets that tick items, the checklist of an item's options (PHP's extensions), and the
//! installs. One item or the whole selection becomes ONE plan (deps::plan: missing requirements first, sudo asked
//! once) that runs in one terminal inside Neximus; when it ends, everything is checked again.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use helpcore::deps::{Install, Plan, PRESETS};
use std::path::PathBuf;

/// The run id of "Install the selected" (an item's own install uses its key).
const BULK: &str = "_plan";

/// An install started here: the items its plan installs, when it started, its script file and its title.
pub(super) struct Run {
    keys: Vec<String>,
    seq: u64,
    file: Option<PathBuf>,
    title: String,
    /// its end was handled (script removed, everything checked again)
    ended: bool,
}

/// The installs started here: (run id, title, item keys, terminal). Background tasks lists them.
pub(crate) fn dep_runs() -> Vec<(String, String, Vec<String>, Arc<Session>)> {
    let mut v: Vec<(String, String, Vec<String>, Arc<Session>)> = st(|s| s.installers.iter().map(|(id, sess)| {
        let r = s.runs.get(id);
        (id.clone(), r.map(|r| r.title.clone()).unwrap_or_default(), r.map(|r| r.keys.clone()).unwrap_or_default(), sess.clone())
    }).collect());
    v.sort_by(|a, b| a.3.started_at.cmp(&b.3.started_at));
    v
}

fn live(s: &Session) -> bool {
    s.is_live() && s.state() != State::Exited
}

fn checked(cb: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(cb) != 0 }
}

fn valid(w: Rid) -> bool {
    w != R_INVALID_ID && unsafe { Rwidget_is_valid(w) } != 0
}

/// A label without its parenthesis ("Android SDK (command-line tools, …)" → "Android SDK"), for lists.
fn short(label: &str) -> &str {
    label.split(" (").next().unwrap_or(label)
}

fn short_of(key: &str) -> String {
    deps::dep(key).map(|d| short(d.label).to_string()).unwrap_or_else(|| key.to_string())
}

pub(super) fn status_text(d: &Dep, s: &Status, l: &str) -> (&'static str, &'static str, String) {
    match s.state {
        DepState::Ok => ("\u{2713}", "good", if s.version.is_empty() { t(l, "dep.ok").to_string() } else { s.version.clone() }),
        DepState::Warn => ("\u{25d0}", "dim", t(l, "dep.relogin").to_string()),
        DepState::Unknown => ("\u{2026}", "muted", t(l, if headless() { "deps.headless" } else { "dep.unknown" }).to_string()),
        DepState::Missing => {
            let why = match (&d.check, s.note.as_str()) {
                // the checks of their own (src/help/deps/policy.rs): there, but not usable yet
                (_, "incomplete") => t(l, "dep.incomplete"),
                (_, "noavd") => t(l, "dep.noavd"),
                (_, "nosdk") => t(l, "dep.nosdk"),
                (_, "incomplete-wine") => t(l, "dep.wine.incomplete"),
                (deps::Check::Service(_), _) => t(l, "dep.missing.service"),
                (deps::Check::Group(_), _) => t(l, "dep.missing.group"),
                (deps::Check::Kvm, "nokvm") => t(l, "dep.nokvm"),
                (deps::Check::Kvm, _) => t(l, "dep.noaccess"),
                _ => t(l, "dep.missing"),
            };
            let why = if s.note == "nosdk" && !s.version.is_empty() { format!("{why} ({})", s.version) } else { why.to_string() };
            ("\u{2717}", "bad", why)
        }
    }
}

/// The install that covers `key` (its own, or a plan with it): (run id, running, exit code). A running one first,
/// otherwise the latest.
pub(super) fn installer_state(key: &str) -> Option<(String, bool, Option<i32>)> {
    st(|s| {
        let mut best: Option<(u64, (String, bool, Option<i32>))> = None;
        for (id, sess) in &s.installers {
            let run = s.runs.get(id);
            if id != key && !run.is_some_and(|r| r.keys.iter().any(|k| k == key)) {
                continue;
            }
            let item = (id.clone(), live(sess), *sess.exit_code.lock());
            if item.1 {
                return Some(item);
            }
            let seq = run.map(|r| r.seq).unwrap_or(0);
            if best.as_ref().is_none_or(|b| seq >= b.0) {
                best = Some((seq, item));
            }
        }
        best.map(|b| b.1)
    })
}

/// A narrow window (the layout of the tutorials switches at the same width).
fn narrow() -> bool {
    st(|s| s.narrow).unwrap_or_else(|| crate::views::settings::local::widgets::window_size().0 < NARROW)
}

fn is_script(d: &Dep) -> bool {
    matches!(d.install, Install::Script(_))
}

/// The ticked options of an item (none chosen yet: its defaults).
fn opts_of(key: &str) -> Vec<String> {
    let Some(o) = deps::dep(key).and_then(|d| d.options) else { return Vec::new() };
    st(|s| s.opts.get(key).cloned()).unwrap_or_else(|| o.defaults())
}

/// The options of `keys` for plan(): each item with a checklist gets its ticked options.
fn options_map(keys: &[&str]) -> HashMap<String, Vec<String>> {
    keys.iter().filter(|k| deps::dep(k).is_some_and(|d| d.options.is_some())).map(|k| (k.to_string(), opts_of(k))).collect()
}

/// The ticked options that the installed item does not have yet (PHP: extensions missing from `php -m`).
fn extra_opts(key: &str) -> Vec<String> {
    let installed = st(|s| s.status.get(key).is_some_and(|x| x.state.installed()));
    if !installed || key != "php" {
        return Vec::new();
    }
    let have = st(|s| s.php_ext.clone());
    if have.is_empty() {
        return Vec::new();
    }
    opts_of(key).into_iter().filter(|o| !have.get(o).copied().unwrap_or(false)).collect()
}

/// The checklist under an item (PHP's extensions): ticked = installed with it; with PHP there, which ones it has
/// and a button that adds the ticked ones it lacks.
fn options_xml(d: &Dep, s: &Status, l: &str) -> String {
    let Some(o) = d.options else { return String::new() };
    let ticked = opts_of(d.key);
    let have = if s.state.installed() && d.key == "php" { st(|x| x.php_ext.clone()) } else { HashMap::new() };
    let title = if have.is_empty() {
        fill(t(l, "ext.title"), &[("label", o.label[li(l)])])
    } else {
        let n = o.items.iter().filter(|i| have.get(i.0).copied().unwrap_or(false)).count();
        fill(t(l, "ext.title.php"), &[("label", o.label[li(l)]), ("n", &n.to_string()), ("all", &o.items.len().to_string())])
    };
    let mut boxes = String::new();
    for (k, label, _) in o.items {
        let on = ticked.iter().any(|x| x == k);
        let mark = if have.get(*k).copied().unwrap_or(false) { "  \u{2713}" } else { "" };
        let tip = if mark.is_empty() { String::new() } else { t(l, "ext.installed").to_string() };
        boxes += &format!(r#"<Checkbox Name="help.opt:{key}:{k}" Text="{text}" Checked="{on}" Tooltip="{tip}" OnChanged="help.opt:{key}:{k}"/>"#, key = d.key, text = esc(&format!("{label}{mark}")), tip = esc(&tip));
    }
    let extra = extra_opts(d.key);
    let add = format!(
        r#"<Button Name="help.opt-add:{key}" Text="{}" Style="Primary" OnClicked="help.opt-add:{key}" Visibility="{}" Slot.HAlign="Left"/>"#,
        esc(&fill(t(l, "ext.add"), &[("n", &extra.len().to_string())])),
        if extra.is_empty() { "Collapsed" } else { "Visible" },
        key = d.key
    );
    format!(r#"<Border Class="chip" Padding="10,6"><VBox Spacing="6"><Label Class="dim" Wrap="true" Text="{}"/><WrapBox Spacing="10">{boxes}</WrapBox>{add}</VBox></Border>"#, esc(&title))
}

/// The script of an item, shown under it (script items: the installer that resolves the version at run time).
fn script_xml(key: &str) -> String {
    let Some(d) = deps::dep(key) else { return String::new() };
    let Some(c) = deps::install_cmd(d, &distro_info()) else { return String::new() };
    format!(r#"<Border Class="chip" Padding="8,6"><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/></Border>"#, esc(&c.script))
}

/// One dependency as a card: checkbox, status, version policy, what it is for, the menus, the command (or the
/// script), the steps after, the options, the buttons. `compact` (the welcome screen): status, use and buttons only.
pub(super) fn dep_row(d: &Dep, s: &Status, l: &str, compact: bool) -> String {
    let distro = st(|x| x.distro.clone()).unwrap_or_else(|| distro::parse(""));
    let (icon, cls, state) = status_text(d, s, l);
    let cmd = deps::install_cmd(d, &distro);
    let inst = installer_state(d.key);
    let needs = matches!(s.state, DepState::Missing | DepState::Warn);
    let script = is_script(d);
    let mut buttons = String::new();
    if let Some(c) = &cmd {
        if let Some((run, true, _)) = &inst {
            buttons += &format!(r#"<Button Text="{}" OnClicked="help.inst-show:{run}"/>"#, esc(t(l, "btn.show")));
        } else if s.state == DepState::Missing {
            let verb = if matches!(d.check, deps::Check::Service(_) | deps::Check::Group(_) | deps::Check::Kvm) { "btn.run" } else { "btn.install" };
            buttons += &format!(r#"<Button Text="{}" Style="Primary" Tooltip="{}" OnClicked="help.install:{}"/>"#, esc(t(l, verb)), esc(&c.shown), d.key);
        }
        if let Some((run, false, _)) = &inst {
            buttons += &format!(r#"<Button Text="{}" Style="Flat" OnClicked="help.inst-show:{run}"/>"#, esc(t(l, "btn.log")));
        }
        if script && !compact {
            let open = st(|x| x.scripts_open.contains(d.key));
            buttons += &format!(r#"<Button Name="help.script-btn:{k}" Text="{}" Style="Flat" OnClicked="help.script:{k}"/>"#, esc(t(l, if open { "dep.script.hide" } else { "dep.script" })), k = d.key);
        }
        if !compact || needs {
            let label = t(l, if script { "btn.copy-script" } else { "btn.copy" });
            buttons += &format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="help.copy:{}"/>"#, esc(label), esc(&c.shown), d.key);
        }
    }
    // the Android items open the SDK Manager (its packages: platforms, images, build-tools, NDK...)
    if matches!(d.key, "android-sdk" | "android-emulator") {
        buttons += &format!(r#"<Button Text="{}" Tooltip="{}" OnClicked="help.sdk"/>"#, esc(t(l, "sdk.open")), esc(t(l, "sdk.open.tip")));
    }
    let failed = inst.as_ref().and_then(|i| if i.1 || s.state == DepState::Ok { None } else { i.2.filter(|c| *c != 0) });
    let failed = failed.map(|c| format!(r#"<Label Class="bad" Text="{}" Slot.VAlign="Center"/>"#, esc(&fill(t(l, "inst.failed"), &[("code", &c.to_string())])))).unwrap_or_default();
    let selected = st(|x| x.highlighted.as_deref() == Some(d.key));
    let sel = if selected { " selected" } else { "" };
    let found_at = if s.note.starts_with('/') { fill(t(l, "dep.found-at"), &[("p", &s.note)]) } else { String::new() };
    let check = if compact {
        String::new()
    } else {
        let on = st(|x| x.selected.iter().any(|k| k == d.key));
        format!(r#"<Checkbox Name="help.sel:{k}" Checked="{on}" Tooltip="{}" OnChanged="help.sel:{k}" Slot.VAlign="Center"/>"#, esc(t(l, "dep.select")), k = d.key)
    };
    let (label, state, tip) = (esc(d.label), esc(&state), esc(&found_at));
    let scls = if s.state == DepState::Ok { "mono" } else { cls };
    let rest = if narrow() {
        // a phone: the name wraps and the state goes under it (a WrapBox does not wrap a long label)
        format!(r#"<VBox Spacing="2" Slot.Fill="1"><Label Text="{label}" TextSize="14" Wrap="true"/><Label Class="{scls}" Text="{state}" Tooltip="{tip}" Wrap="true"/>{failed}</VBox>"#)
    } else {
        format!(r#"<WrapBox Spacing="8" Slot.Fill="1" Slot.VAlign="Center"><Label Text="{label}" TextSize="14" Slot.VAlign="Center"/><Label Class="{scls}" Text="{state}" Tooltip="{tip}" Slot.VAlign="Center"/>{failed}</WrapBox>"#)
    };
    let head = format!(r#"<HBox Spacing="8">{check}<Label Class="{cls}" Text="{icon}" Slot.VAlign="Center"/>{rest}</HBox>"#);
    // the version is installed but older than the policy (older than the LTS, past its end of life, STS missing)
    let policy = match (&s.policy, s.state) {
        (Some(p), DepState::Ok) => format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("\u{f071}  {}", p.text()[li(l)]))),
        _ => String::new(),
    };
    let uses = esc(d.uses[li(l)]);
    if compact {
        return format!(r#"<Border Class="card{sel}" Padding="10,6"><VBox Spacing="4">{head}{policy}<Label Class="dim" Wrap="true" Text="{uses}"/><WrapBox Spacing="6">{buttons}</WrapBox></VBox></Border>"#);
    }
    let menus: Vec<&str> = d.menus.iter().map(|m| menu_title(m)).filter(|m| !m.is_empty()).collect();
    let mut body = policy;
    body += &format!(r#"<Label Class="dim" Wrap="true" Text="{uses}"/>"#);
    let lts = d.lts[li(l)];
    if !lts.is_empty() {
        body += &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&fill(t(l, "dep.lts"), &[("t", lts)])));
    }
    if !menus.is_empty() {
        body += &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&fill(t(l, "dep.menus"), &[("m", &menus.join(", "))])));
    }
    if needs {
        match &cmd {
            // a script item: what it does in one line (the script itself is under "Script")
            Some(c) if script => body += &format!(r#"<Border Class="chip" Padding="8,4"><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/></Border>"#, esc(&c.shown)),
            Some(c) => body += &format!(r#"<Border Class="chip" Padding="8,4"><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/></Border>"#, esc(&format!("$ {}", c.shown))),
            None => {
                let names = deps::package_names(d);
                let text = if names.is_empty() { t(l, "dep.nocmd.none").to_string() } else { fill(t(l, "dep.nocmd"), &[("p", &names)]) };
                body += &format!(r#"<Label Class="muted" Wrap="true" Selectable="true" Text="{}"/>"#, esc(&text));
            }
        }
        let post = d.post[li(l)];
        if !post.is_empty() {
            body += &format!(r#"<Label Class="muted" Wrap="true" Markdown="true" Text="{}"/>"#, esc(&fill(t(l, "dep.after"), &[("t", post)])));
        }
    }
    body += &options_xml(d, s, l);
    if script {
        let inner = if st(|x| x.scripts_open.contains(d.key)) { script_xml(d.key) } else { String::new() };
        body += &format!(r#"<VBox Name="help.script-box:{}">{inner}</VBox>"#, d.key);
    }
    format!(r#"<Border Name="help.dep:{key}" Class="card{sel}" Padding="10,8"><VBox Spacing="4">{head}{body}<WrapBox Spacing="6">{buttons}</WrapBox></VBox></Border>"#, key = d.key)
}

pub(super) fn render_deps() {
    let list = w("help.deps.list");
    if list == R_INVALID_ID {
        return;
    }
    let l = lang();
    render_progress();
    let machine = match st(|s| s.distro.clone()) {
        Some(d) => {
            let mut m = fill(t(&l, "deps.machine"), &[("pretty", &d.pretty), ("family", d.family.label()), ("manager", d.family.manager())]);
            if d.family == Family::Arch {
                m += " · ";
                m += &match &d.aur_helper {
                    Some(h) => fill(t(&l, "deps.aur"), &[("h", h)]),
                    None => t(&l, "deps.noaur").to_string(),
                };
            }
            if d.family == Family::Unknown {
                m += "\n";
                m += t(&l, "deps.unknown");
            }
            m
        }
        None if headless() => t(&l, "deps.headless").to_string(),
        None => t(&l, "deps.checking").to_string(),
    };
    ui::set_text(w("help.deps.machine"), &machine);
    let status = st(|s| s.status.clone());
    let count = |x: DepState| DEPS.iter().filter(|d| status.get(d.key).is_some_and(|s| s.state == x)).count();
    let summary = if status.is_empty() { String::new() } else { fill(t(&l, "deps.summary"), &[("ok", &count(DepState::Ok).to_string()), ("missing", &count(DepState::Missing).to_string()), ("warn", &count(DepState::Warn).to_string())]) };
    ui::set_text(w("help.deps.summary"), &summary);
    render_presets(&l);
    update_bulk();
    let only_missing = unsafe { Rcheckbox_is_checked(w("help.deps.missing")) } != 0;
    // the first check: shimmering rows until it answers
    if status.is_empty() && st(|s| s.checking) {
        return crate::views::motion::skeleton(list, 5);
    }
    ui::clear(list);
    for (g, en, id) in GROUPS {
        let all: Vec<&Dep> = DEPS.iter().filter(|d| d.group == *g).collect();
        let items: Vec<&Dep> = all.iter().copied().filter(|d| !only_missing || status.get(d.key).is_none_or(|s| s.state != DepState::Ok)).collect();
        if items.is_empty() {
            continue;
        }
        let ok = all.iter().filter(|d| status.get(d.key).is_some_and(|s| s.state.installed())).count();
        let missing = all.iter().filter(|d| status.get(d.key).is_some_and(|s| s.state == DepState::Missing)).count();
        let tag = if status.is_empty() {
            String::new()
        } else {
            format!(r#"<Label Class="{}" Text="{}" Slot.VAlign="Center"/>"#, if missing > 0 { "bad" } else { "good" }, esc(&fill(t(&l, "deps.group"), &[("ok", &ok.to_string()), ("missing", &missing.to_string())])))
        };
        ui::add_xml(list, &format!(r#"<WrapBox Spacing="10" Slot.Padding="2,10,0,2"><Label Text="{}" TextSize="15" Slot.VAlign="Center"/>{tag}</WrapBox>"#, esc(if l == "id" { id } else { en })));
        for d in items {
            let s = status.get(d.key).cloned().unwrap_or_default();
            ui::add_xml(list, &dep_row(d, &s, &l, false));
        }
    }
    crate::views::rowfx::wire_rows(list, "help.dep:", dep_menu);
}

/// The presets bar: each preset ticks its items (added to the selection), "Clear" unticks everything.
fn render_presets(l: &str) {
    let bar = w("help.deps.presets");
    if bar == R_INVALID_ID {
        return;
    }
    ui::clear(bar);
    // each one a child of the bar itself, so that it wraps on a narrow window
    ui::add_xml(bar, &format!(r#"<Label Class="dim" Text="{}" Slot.VAlign="Center"/>"#, esc(t(l, "deps.presets"))));
    for (k, en, id) in PRESETS {
        ui::add_xml(bar, &format!(r#"<Button Text="{}" OnClicked="help.preset:{k}"/>"#, esc(if l == "id" { id } else { en })));
    }
    ui::add_xml(bar, &format!(r#"<Button Text="{}" OnClicked="help.sel-clear"/>"#, esc(t(l, "deps.clear"))));
    let dry = w("help.deps.dry");
    let on = dry_run();
    ui::set_text(dry, if on { t(l, "deps.dry") } else { "" });
    ui::visible(dry, on);
}

fn dry_run() -> bool {
    std::env::var("NEXIMUS_DEPS_DRY_RUN").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// The text of "Install the selected (N)", or "the installer is running" while a plan runs.
fn update_bulk() {
    let b = w("help.deps.bulk");
    if b == R_INVALID_ID {
        return;
    }
    let l = lang();
    let running = st(|s| s.installers.get(BULK).is_some_and(|x| live(x)));
    let n = st(|s| s.selected.len());
    if running {
        ui::set_text(b, t(&l, "deps.bulk.running"));
        ui::set_attr(b, "Enabled", "true");
    } else {
        ui::set_text(b, &fill(t(&l, "deps.bulk"), &[("n", &n.to_string())]));
        ui::set_attr(b, "Enabled", if n > 0 { "true" } else { "false" });
    }
}

/// The checkboxes as the selection says (after a preset, Clear, a right-click).
fn sync_checks() {
    let selected = st(|s| s.selected.clone());
    for d in DEPS {
        let cb = w(&format!("help.sel:{}", d.key));
        if cb == R_INVALID_ID {
            continue;
        }
        let on = selected.iter().any(|k| k == d.key);
        if checked(cb) != on {
            unsafe { Rcheckbox_set_checked(cb, on as i32) };
        }
    }
    update_bulk();
}

fn set_selected(key: &str, on: bool) {
    if deps::dep(key).is_none() {
        return;
    }
    st(|s| {
        s.selected.retain(|k| k != key);
        if on {
            s.selected.push(key.to_string());
        }
    });
}

/// A preset: its items that are not installed join the selection ("missing": every missing item).
fn preset(key: &str) {
    let l = lang();
    let Some((_, en, id)) = PRESETS.iter().find(|p| p.0 == key) else { return };
    let status = st(|s| s.status.clone());
    let keys: Vec<&'static str> = if key == "missing" { DEPS.iter().filter(|d| status.get(d.key).is_some_and(|s| s.state == DepState::Missing)).map(|d| d.key).collect() } else { deps::preset_keys(key) };
    let pick: Vec<&str> = keys.into_iter().filter(|k| !status.get(*k).is_some_and(|s| s.state.installed())).collect();
    for k in &pick {
        if !st(|s| s.selected.iter().any(|x| x == k)) {
            set_selected(k, true);
        }
    }
    sync_checks();
    let name = if l == "id" { id } else { en };
    if pick.is_empty() {
        crate::views::toast(&fill(t(&l, "deps.ticked.none"), &[("p", name)]));
    } else {
        crate::views::toast(&fill(t(&l, "deps.ticked"), &[("p", name), ("n", &pick.len().to_string())]));
    }
}

/// An option of an item's checklist was (un)ticked: the "Add extensions (N)" button follows.
fn set_opt(item: &str, opt: &str, on: bool) {
    let Some(o) = deps::dep(item).and_then(|d| d.options) else { return };
    if !o.items.iter().any(|i| i.0 == opt) {
        return;
    }
    let mut v = opts_of(item);
    v.retain(|x| x != opt);
    if on {
        v.push(opt.to_string());
    }
    // checklist order
    let v: Vec<String> = o.items.iter().map(|i| i.0.to_string()).filter(|k| v.contains(k)).collect();
    st(|s| s.opts.insert(item.to_string(), v));
    let cb = w(&format!("help.opt:{item}:{opt}"));
    if cb != R_INVALID_ID && checked(cb) != on {
        unsafe { Rcheckbox_set_checked(cb, on as i32) };
    }
    let b = w(&format!("help.opt-add:{item}"));
    if b != R_INVALID_ID {
        let n = extra_opts(item).len();
        ui::set_text(b, &fill(tr("ext.add"), &[("n", &n.to_string())]));
        ui::visible(b, n > 0);
    }
}

/// Shows or hides the script under a script item.
fn toggle_script(key: &str) {
    let open = st(|s| {
        if !s.scripts_open.remove(key) {
            s.scripts_open.insert(key.to_string());
            true
        } else {
            false
        }
    });
    let host = w(&format!("help.script-box:{key}"));
    if host != R_INVALID_ID {
        ui::clear(host);
        if open {
            ui::add_xml(host, &script_xml(key));
        }
    }
    ui::set_text(w(&format!("help.script-btn:{key}")), tr(if open { "dep.script.hide" } else { "dep.script" }));
}

/// The right-click menu of a dependency: what its buttons do.
fn dep_menu(key: &str) -> crate::views::rowfx::Items {
    use crate::views::rowfx::{item, sep};
    let Some(d) = deps::dep(key) else { return Vec::new() };
    let l = lang();
    let s = st(|x| x.status.get(key).cloned()).unwrap_or_default();
    let cmd = deps::install_cmd(d, &distro_info());
    let inst = installer_state(key);
    let on = st(|x| x.selected.iter().any(|k| k == key));
    let mut items = vec![item(d.label, String::new()), sep()];
    items.push(item(&format!("{} {}", if on { "\u{2611}" } else { "\u{2610}" }, t(&l, "dep.select")), format!("help.sel:{key}")));
    if let Some(c) = &cmd {
        match &inst {
            Some((run, true, _)) => items.push(item(t(&l, "btn.show"), format!("help.inst-show:{run}"))),
            _ if s.state == DepState::Missing => {
                let verb = if matches!(d.check, deps::Check::Service(_) | deps::Check::Group(_) | deps::Check::Kvm) { "btn.run" } else { "btn.install" };
                items.push(item(t(&l, verb), format!("help.install:{key}")));
            }
            _ => {}
        }
        if let Some((run, false, _)) = &inst {
            items.push(item(t(&l, "btn.log"), format!("help.inst-show:{run}")));
        }
        if is_script(d) {
            items.push(item(t(&l, "btn.copy-script"), format!("help.copy:{key}")));
        } else {
            items.push(item(&format!("{}: {}", t(&l, "btn.copy"), c.shown), format!("help.copy:{key}")));
        }
    } else {
        items.push(item(&deps::package_names(d), String::new()));
    }
    items.push(sep());
    items.push(item(t(&l, "deps.again"), "help.check".to_string()));
    items
}

/// Copies the command of an item, or its whole script for a script item.
fn copy(key: &str) {
    let Some(d) = deps::dep(key) else { return };
    if let Some(c) = deps::install_cmd(d, &distro_info()) {
        ui::clipboard_set(if is_script(d) { &c.script } else { &c.shown });
        crate::views::toast(tr(if is_script(d) { "copied.script" } else { "copied" }));
    }
}

// ---------- plans and installers ----------

/// The plan of `keys` on this machine, with the statuses of the last check.
fn make_plan(keys: &[&str], options: &HashMap<String, Vec<String>>) -> Plan {
    let status = st(|s| s.status.clone());
    deps::plan(keys, options, &distro_info(), &status)
}

/// The confirmation of a plan: its steps in order (requirements marked), what is skipped, what this distro cannot
/// install, whether sudo is asked, and the script. True when the user chose Install.
fn plan_dialog_xml(p: &Plan, title: &str, l: &str, extra: &str) -> String {
    let mut rows = String::new();
    for (i, s) in p.steps.iter().enumerate() {
        let mut tags = String::new();
        if s.added_by_requirement {
            let by: Vec<String> = p.steps.iter().filter(|x| x.requires.contains(&s.key)).map(|x| short(&x.label).to_string()).collect();
            let text = if by.is_empty() { t(l, "plan.added").replace(" {d}", "") } else { fill(t(l, "plan.added"), &[("d", &by.join(", "))]) };
            tags += &format!(r#"<Border Class="chip" Padding="8,1"><Label Class="dim" Text="{}"/></Border>"#, esc(&text));
        }
        if s.needs_sudo {
            tags += r#"<Border Class="chip" Padding="8,1"><Label Class="warn" Text="sudo"/></Border>"#;
        }
        rows += &format!(
            r#"<HBox Spacing="8"><Label Class="mono" Text="{n}." MinWidth="22"/><VBox Spacing="2" Slot.Fill="1"><Label Text="{label}" Wrap="true"/>{tags}</VBox></HBox>"#,
            n = i + 1,
            label = esc(&s.label),
            tags = if tags.is_empty() { String::new() } else { format!(r#"<WrapBox Spacing="6">{tags}</WrapBox>"#) }
        );
    }
    let labels = |keys: &[String]| keys.iter().map(|k| short_of(k)).collect::<Vec<_>>().join(", ");
    let mut notes = String::new();
    if p.steps.is_empty() {
        notes += &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(t(l, "plan.nothing")));
    }
    if !p.skipped.is_empty() {
        notes += &format!(r#"<Label Class="good" Wrap="true" Text="{}"/>"#, esc(&format!("\u{2713}  {}", fill(t(l, "plan.skipped"), &[("l", &labels(&p.skipped))]))));
    }
    if !p.unavailable.is_empty() {
        notes += &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&format!("\u{2717}  {}", fill(t(l, "plan.unavailable"), &[("l", &labels(&p.unavailable))]))));
    }
    if !p.unknown.is_empty() {
        notes += &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&fill(t(l, "plan.unknown"), &[("l", &p.unknown.join(", "))])));
    }
    if !p.steps.is_empty() {
        notes += &if p.needs_sudo {
            format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("\u{f023}  {}", t(l, "plan.sudo"))))
        } else {
            format!(r#"<Label Class="good" Wrap="true" Text="{}"/>"#, esc(t(l, "plan.nosudo")))
        };
        notes += &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(t(l, "plan.after")));
    }
    if dry_run() {
        notes += &format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(t(l, "deps.dry")));
    }
    let mut order = if p.steps.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Wrap="true" Text="{}"/><VBox Spacing="6">{rows}</VBox>"#, esc(t(l, "plan.order"))) };
    if !extra.is_empty() {
        order = format!(r#"<Label Wrap="true" Text="{}"/>{order}"#, esc(extra));
    }
    let script = if p.steps.is_empty() {
        String::new()
    } else {
        format!(r#"<Expander Title="{}" Expanded="false"><Border Class="chip" Padding="8,6" Slot.Padding="0,6,0,0"><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/></Border></Expander>"#, esc(t(l, "plan.script")), esc(&p.script))
    };
    let go = if p.steps.is_empty() { "false" } else { "true" };
    format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{w}">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="17" Wrap="true"/>
    <ScrollBox MaxHeight="{h}"><VBox Spacing="8" Slot.Padding="0,0,10,0">{order}{notes}{script}</VBox></ScrollBox>
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="{cancel}" OnClicked="dialog.cancel"/><Button Text="{copy}" Style="Flat" OnClicked="help.plan-copy" Enabled="{go}"/><Button Name="help.plan.go" Text="{install}" Style="Primary" OnClicked="dialog.ok" Enabled="{go}"/></WrapBox>
  </VBox>
</Border>"#,
        w = crate::remote::dialogs::width(640.0),
        h = crate::remote::dialogs::height(720.0) - 130.0,
        title = esc(title),
        cancel = esc(t(l, "plan.cancel")),
        copy = esc(t(l, "btn.copy-script")),
        install = esc(t(l, "btn.install")),
    )
}

fn confirm_plan(p: &Plan, title: &str, extra: &str) -> bool {
    st(|s| s.plan_script = p.script.clone());
    let (r, _) = crate::views::run_dialog(&plan_dialog_xml(p, title, &lang(), extra));
    r == 1 && !p.steps.is_empty()
}

/// "Install the selected": the selection (catalog order) as one plan, confirmed, in one terminal.
fn bulk() {
    if st(|s| s.installers.get(BULK).is_some_and(|x| live(x))) {
        return show_term(BULK);
    }
    let selected = st(|s| s.selected.clone());
    let keys: Vec<&str> = DEPS.iter().map(|d| d.key).filter(|k| selected.iter().any(|x| x == k)).collect();
    if keys.is_empty() {
        return;
    }
    let p = make_plan(&keys, &options_map(&keys));
    let title = fill(tr("plan.title"), &[("n", &p.steps.len().to_string())]);
    if confirm_plan(&p, &title, "") {
        start_run(BULK, &p, &fill(tr("inst.title.n"), &[("n", &p.steps.len().to_string())]));
    }
}

/// An item's own Install: its plan (with the requirements it lacks); one plain step runs at once, more ask first.
fn install(key: &str) {
    let Some(d) = deps::dep(key) else { return };
    if let Some((run, true, _)) = installer_state(key) {
        return show_term(&run);
    }
    let p = make_plan(&[key], &options_map(&[key]));
    let title = fill(tr("inst.title"), &[("label", short(d.label))]);
    let plain = p.steps.len() == 1 && p.unavailable.is_empty() && p.unknown.is_empty() && p.skipped.is_empty();
    if plain || confirm_plan(&p, &fill(tr("plan.title"), &[("n", &p.steps.len().to_string())]), "") {
        start_run(key, &p, &title);
    }
}

/// Other menus' installs (the AVD Manager's "Install Android SDK + emulator"): these items as one plan, confirmed
/// like "Install the selected", in one terminal here. A run of the same items that is still going is shown instead.
pub(super) fn install_keys(keys: Vec<String>, title: String) {
    let id = keys.join("+");
    if st(|s| s.installers.get(&id).is_some_and(|x| live(x))) {
        return show_term(&id);
    }
    let refs: Vec<&str> = keys.iter().map(|k| k.as_str()).filter(|k| deps::dep(k).is_some()).collect();
    if refs.is_empty() {
        return;
    }
    let p = make_plan(&refs, &options_map(&refs));
    if p.steps.is_empty() {
        return crate::views::toast(tr("plan.nothing"));
    }
    if confirm_plan(&p, &fill(tr("plan.title"), &[("n", &p.steps.len().to_string())]), "") {
        start_run(&id, &p, &title);
    }
}

/// PHP is there and more extensions are ticked: its step again (forced) with the ticked extensions.
fn add_options(key: &str) {
    if let Some((run, true, _)) = installer_state(key) {
        return show_term(&run);
    }
    let mut opts = options_map(&[key]);
    opts.insert("_force".into(), vec![key.to_string()]);
    let p = make_plan(&[key], &opts);
    let labels: Vec<&str> = deps::dep(key).and_then(|d| d.options).map(|o| o.items.iter().filter(|i| extra_opts(key).iter().any(|x| x == i.0)).map(|i| short(i.1)).collect()).unwrap_or_default();
    if confirm_plan(&p, tr("plan.title.ext"), &fill(tr("ext.adds"), &[("l", &labels.join(", "))])) {
        start_run(key, &p, tr("plan.title.ext"));
    }
}

/// Where the script of a run is written: the private runtime folder, else the temporary one.
fn script_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.nx_is_dir()).unwrap_or_else(std::env::temp_dir)
}

/// Runs a plan's script in a terminal inside Neximus (`bash -l FILE`: the login shell's PATH, nvm and the like).
fn start_run(id: &str, p: &Plan, title: &str) {
    if p.steps.is_empty() {
        return;
    }
    let Some(bash) = crate::agents::which("bash") else { return crate::views::toast_error(tr("inst.nobash")) };
    let seq = st(|s| {
        s.next_run += 1;
        s.next_run
    });
    let file = script_dir().join(format!("neximus-deps-{}-{seq}.sh", std::process::id()));
    if let Err(e) = write_private(&file, &p.script) {
        return crate::views::toast_error(&fill(tr("inst.error"), &[("e", &e.to_string())]));
    }
    let steps: Vec<String> = p.steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, short(&s.label))).collect();
    let banner = format!("\x1b[1m{title}\x1b[0m\r\n\x1b[90m{}\r\n$ bash -l {}\x1b[0m\r\n", steps.join("  "), file.display());
    let (program, args) = crate::views::settings::local::env::clean_launch(&bash, vec!["-l".into(), file.to_string_lossy().into_owned()]);
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: vec![], banner };
    match Session::spawn(launch, 120, 30) {
        Ok(s) => {
            let old = st(|x| {
                x.installers.insert(id.to_string(), s);
                x.runs.insert(id.to_string(), Run { keys: p.steps.iter().map(|s| s.key.clone()).collect(), seq, file: Some(file), title: title.to_string(), ended: false })
            });
            if let Some(f) = old.and_then(|r| r.file) {
                let _ = crate::os::fs::remove_file(f);
            }
            show_term(id);
            render_start();
            render_deps();
        }
        Err(e) => {
            let _ = crate::os::fs::remove_file(&file);
            crate::views::toast_error(&fill(tr("inst.error"), &[("e", &e)]))
        }
    }
}

/// A file only the user can read (the script may name paths of the home folder).
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())
}

pub(super) fn show_term(id: &str) {
    st(|s| s.inst_shown = Some(id.to_string()));
    if root() == R_INVALID_ID {
        return;
    }
    let title = st(|s| s.runs.get(id).map(|r| r.title.clone())).unwrap_or_else(|| fill(tr("inst.title"), &[("label", deps::dep(id).map(|d| d.label).unwrap_or(id))]));
    ui::visible(w("help.inst"), true);
    ui::set_text(w("help.inst.title"), &title);
    let (term, session) = st(|s| (s.term.clone(), s.installers.get(id).cloned()));
    inst_state_label();
    if let Some(t) = term {
        t.attach(session);
        t.focus();
    }
}

fn inst_state_label() {
    let Some(k) = st(|s| s.inst_shown.clone()) else { return };
    let l = lang();
    let state = st(|s| s.installers.get(&k).map(|x| (live(x), *x.exit_code.lock())));
    let text = match state {
        Some((true, _)) => t(&l, "inst.running").to_string(),
        Some((false, Some(c))) if c != 0 => fill(t(&l, "inst.failed"), &[("code", &c.to_string())]),
        Some((false, _)) => t(&l, "inst.done").to_string(),
        None => String::new(),
    };
    ui::set_text(w("help.inst.state"), &text);
    ui::visible(w("help.inst.stop"), state.is_some_and(|i| i.0));
}

pub(super) fn hide_term() {
    st(|s| s.inst_shown = None);
    if let Some(t) = st(|s| s.term.clone()) {
        t.attach(None);
    }
    ui::visible(w("help.inst"), false);
}

/// Checks everything again, after the check in progress when there is one.
fn recheck_all(then: Box<dyn FnOnce()>) {
    if st(|s| s.checking) {
        st(|s| s.after_check.push(Box::new(move || check(Some(then)))));
    } else {
        check(Some(then));
    }
}

/// Every half second: an install that ended removes its script, everything is checked again, a toast tells the
/// result and the installed items leave the selection.
pub(super) fn installers_tick() {
    let sig = st(|s| {
        let mut v: Vec<String> = s.installers.iter().map(|(k, x)| format!("{k}:{}:{}", s.runs.get(k).map(|r| r.seq).unwrap_or(0), if live(x) { "live" } else { "done" })).collect();
        v.sort();
        v.join(",")
    });
    let was = st(|s| std::mem::replace(&mut s.inst_sig, sig.clone()));
    if was == sig {
        return;
    }
    // every run that is over and not handled yet (one that ends within a tick is never seen running)
    let ended: Vec<String> = st(|s| {
        let St { installers, runs, .. } = s;
        let mut v = Vec::new();
        for (id, sess) in installers.iter() {
            if let Some(r) = runs.get_mut(id).filter(|r| !r.ended && !live(sess)) {
                r.ended = true;
                v.push(id.clone());
            }
        }
        v
    });
    inst_state_label();
    update_bulk();
    render_deps();
    render_start();
    for id in ended {
        let (keys, file) = st(|s| s.runs.get_mut(&id).map(|r| (r.keys.clone(), r.file.take()))).unwrap_or_else(|| (vec![id.clone()], None));
        if let Some(f) = file {
            let _ = crate::os::fs::remove_file(f);
        }
        recheck_all(Box::new(move || {
            let status = st(|s| s.status.clone());
            let (ok, still): (Vec<String>, Vec<String>) = keys.iter().cloned().partition(|k| status.get(k).is_some_and(|x| x.state.installed()));
            st(|s| s.selected.retain(|k| !ok.contains(k)));
            sync_checks();
            if keys.len() == 1 {
                let label = short_of(&keys[0]);
                if still.is_empty() {
                    crate::views::toast(&fill(tr("inst.ok"), &[("label", &label)]));
                } else {
                    crate::views::toast_error(&fill(tr("inst.still"), &[("label", &label)]));
                }
            } else if still.is_empty() {
                crate::views::toast(&fill(tr("inst.ok.n"), &[("ok", &ok.len().to_string()), ("n", &keys.len().to_string())]));
            } else {
                let l: Vec<String> = still.iter().map(|k| short_of(k)).collect();
                crate::views::toast_error(&fill(tr("inst.still.n"), &[("l", &l.join(", "))]));
            }
        }));
    }
}

/// The actions of the tab (bound once, with the rest of Help's).
pub(super) fn bind_actions() {
    rt::on_arg("help.install", |key, _| {
        let key = key.to_string();
        // after the click: the confirmation is a modal dialog
        rt::later(0.0, move || install(&key));
    });
    rt::on_arg("help.copy", |key, _| copy(key));
    rt::on_arg("help.inst-show", |key, _| show_term(key));
    rt::on("help.inst-stop", || {
        if let Some(s) = st(|s| s.inst_shown.clone().and_then(|k| s.installers.get(&k).cloned())) {
            s.stop();
        }
    });
    rt::on("help.inst-close", hide_term);
    // a checkbox (its state), or the right-click menu / a scripted action (a toggle)
    rt::on_arg("help.sel", |key, sender| {
        let on = if valid(sender) { checked(sender) } else { !st(|s| s.selected.iter().any(|k| k == key)) };
        set_selected(key, on);
        if valid(sender) {
            update_bulk();
        } else {
            sync_checks();
        }
    });
    rt::on_arg("help.preset", |key, _| preset(key));
    rt::on("help.sel-clear", || {
        st(|s| s.selected.clear());
        sync_checks();
    });
    rt::on("help.bulk", || {
        rt::later(0.0, bulk);
    });
    rt::on_arg("help.opt", |arg, sender| {
        let Some((item, opt)) = arg.split_once(':') else { return };
        let on = if valid(sender) { checked(sender) } else { !opts_of(item).iter().any(|o| o == opt) };
        set_opt(item, opt, on);
    });
    rt::on_arg("help.opt-add", |key, _| {
        let key = key.to_string();
        rt::later(0.0, move || add_options(&key));
    });
    rt::on_arg("help.script", |key, _| toggle_script(key));
    rt::on("help.plan-copy", || {
        let s = st(|s| s.plan_script.clone());
        if !s.is_empty() {
            ui::clipboard_set(&s);
            crate::views::toast(tr("copied.script"));
        }
    });
}

/// The headless self-check (NEXIMUS_HELP_CHECK): a plan of every preset with PHP's options, its dialog built once
/// (so that Raven reports an XML mistake), a selection and a script shown in the list.
pub(super) fn self_check() {
    let mut keys: Vec<&str> = Vec::new();
    for (p, _, _) in PRESETS {
        for k in deps::preset_keys(p) {
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
    }
    let p = make_plan(&keys, &options_map(&keys));
    for l in ["en", "id"] {
        let r = widget_from_xml(&plan_dialog_xml(&p, &fill(t(l, "plan.title"), &[("n", &p.steps.len().to_string())]), l, t(l, "plan.title.ext")));
        println!("help: plan dialog ({l}): {}", if r == R_INVALID_ID { "XML ERROR" } else { "ok" });
        if r != R_INVALID_ID {
            unsafe { Rwidget_destroy(r) };
        }
    }
    let empty = widget_from_xml(&plan_dialog_xml(&Plan::default(), "-", "en", ""));
    if empty != R_INVALID_ID {
        unsafe { Rwidget_destroy(empty) };
    }
    println!(
        "help: plan of the presets: {} steps ({} added by requirements), sudo {}, {} skipped, {} unavailable, script {} bytes",
        p.steps.len(),
        p.steps.iter().filter(|s| s.added_by_requirement).count(),
        p.needs_sudo,
        p.skipped.len(),
        p.unavailable.len(),
        p.script.len()
    );
    for k in ["php", "flutter"] {
        set_selected(k, true);
    }
    st(|s| s.scripts_open.insert("flutter".into()));
    set_opt("php", "redis", true);
    render_deps();
    st(|s| {
        s.selected.clear();
        s.scripts_open.clear();
        s.opts.clear();
    });
    render_deps();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_labels() {
        assert_eq!(short("Android SDK (command-line tools, platform-tools)"), "Android SDK");
        assert_eq!(short("Git"), "Git");
    }

    /// Every text this tab and the rest of Help ask for exists in both languages.
    #[test]
    fn texts_exist() {
        let re = regex::Regex::new(r#"\b(?:t\((?:l|&l), |tr\()"([a-z0-9.\-]+)""#).unwrap();
        for src in [include_str!("help_deps.rs"), include_str!("help.rs"), include_str!("help_sdk.rs")] {
            for c in re.captures_iter(src) {
                assert!(!t("en", &c[1]).is_empty() && !t("id", &c[1]).is_empty(), "missing text {}", &c[1]);
            }
        }
    }
}
