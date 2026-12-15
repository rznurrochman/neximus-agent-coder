//! The "Setup VPS" tab of the SSH menu (ui/vps.xml): pick a server (saved or new) and templates, fill in their
//! options, preview every command (secrets masked), run it live in a terminal of Neximus step by step, or export it.
//! After a run: the server is saved (SSH, Files, SSH Keys, Docker, Sites/Proxy and Monitor read "servers"), added to
//! Monitor, and a report is kept with the run. UI thread only; SSH work runs on threads (crate::remote::background).
use super::distro::{Family, FAMILIES};
use super::plan::{self, Context, Plan};
use super::runner::{self, Detected, NewLogin, Run, RunStatus, RunStep, Status, Target};
use super::template::{self, StepKind, Template, Var, VarKind};
use super::{builtin, editor, export, report, RUNS, TEMPLATES};
use crate::app;
use crate::remote::{self, dialogs, server, ssh::ConnectError};
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Default)]
struct P {
    built: bool,
    page: i32,
    /// ssh servers of the target combo (index + 1)
    servers: Vec<Value>,
    target_sel: i32,
    detected: Option<(String, Detected)>,
    detecting: bool,
    chosen: Vec<String>,
    values: BTreeMap<String, String>,
    /// typed secrets (plain, in memory only until a run encrypts them)
    secrets: BTreeMap<String, String>,
    /// public key line -> private key file of this machine
    key_files: HashMap<String, String>,
    form_keys: Vec<(String, Var)>,
    plan: Option<Plan>,
    run: Option<Run>,
    session: Option<Arc<Session>>,
    term: Option<Rc<TermView>>,
    busy: bool,
    cancel: Arc<AtomicBool>,
    open_step: Option<usize>,
    report_id: Option<String>,
    revealed: BTreeSet<String>,
    editing: Option<Template>,
    narrow: Option<bool>,
}

thread_local! {
    static ST: RefCell<P> = RefCell::new(P::default());
}

fn st<R>(f: impl FnOnce(&mut P) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

pub(super) fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

/// Status colours for the light and the dark theme (CSS light-dark()).
pub(super) fn tone(kind: &str) -> &'static str {
    let dark = ui::app_is_dark();
    match kind {
        "good" => if dark { "#34D399" } else { "#059669" },
        "bad" => if dark { "#FF5470" } else { "#E11D48" },
        "warn" => if dark { "#FBBF24" } else { "#B45309" },
        "info" => if dark { "#6EA2FF" } else { "#2F6BFF" },
        "dim" => if dark { "#A3B2CC" } else { "#3B4964" },
        _ => if dark { "#64748F" } else { "#687792" },
    }
}

fn now() -> String {
    crate::agents::chrono_now()
}

// ---------- templates ----------

/// The built-in templates, then the custom ones ("vps_templates").
pub fn templates() -> Vec<Template> {
    let mut all = builtin::all();
    for v in app::with(|a| a.store.items(TEMPLATES)) {
        if let Ok(mut t) = serde_json::from_value::<Template>(v) {
            t.builtin = false;
            all.push(t);
        }
    }
    all
}

fn chosen_templates() -> Vec<Template> {
    let ids = st(|s| s.chosen.clone());
    // in the order of the list (built-in first), so hardening's variables come first
    templates().into_iter().filter(|t| ids.contains(&t.id)).collect()
}

// ---------- the target ----------

fn ssh_servers() -> Vec<Value> {
    remote::servers().into_iter().filter(server::is_ssh).collect()
}

fn fill_targets(select_id: Option<&str>) {
    let servers = ssh_servers();
    let mut items = vec!["New host (IP, user, password or key)...".to_string()];
    items.extend(servers.iter().map(|s| format!("{} ({})", server::name(s), server::target(s)).replace('|', "/")));
    let sel = select_id.and_then(|id| servers.iter().position(|s| server::id(s) == id)).map(|i| i as i32 + 1).unwrap_or_else(|| st(|s| s.target_sel).min(servers.len() as i32));
    dialogs::set_combo_items(w("vps.target"), &items, sel);
    st(|s| {
        s.servers = servers;
        s.target_sel = sel;
    });
    sync_target();
}

/// The target of the form.
fn target() -> Result<Target, String> {
    let (sel, servers) = st(|s| (s.target_sel, s.servers.clone()));
    if sel > 0 {
        let s = servers.get(sel as usize - 1).ok_or("Server not found.")?;
        let t = server::target_of(s).ok();
        return Ok(Target {
            server_id: server::id(s),
            name: server::name(s),
            host: server::s(s, "host").to_string(),
            port: server::port(s).or(t.as_ref().map(|t| t.port)).unwrap_or(22),
            user: t.map(|t| t.username).unwrap_or_else(|| server::s(s, "username").to_string()),
            identity_file: server::s(s, "identityFile").to_string(),
            password_enc: server::s(s, "passwordEnc").to_string(),
            known_host_key: server::s(s, "knownHostKey").to_string(),
        });
    }
    let host = ui::input_text(w("vps.nh.host")).trim().to_string();
    if host.is_empty() {
        return Err("Type the host of the new server (or pick a saved one).".into());
    }
    let check = server::normalize(&json!({"host": host, "port": ui::input_text(w("vps.nh.port")), "username": ui::input_text(w("vps.nh.user")), "identityFile": ui::input_text(w("vps.nh.key"))}), None)?;
    let password = ui::input_text(w("vps.nh.password"));
    let user = if server::s(&check, "username").is_empty() { "root".to_string() } else { server::s(&check, "username").to_string() };
    let port = server::port(&check).unwrap_or(22);
    let key = format!("new|{host}|{port}|{user}");
    let known = st(|s| s.detected.as_ref().filter(|(k, _)| *k == key).map(|(_, d)| d.fingerprint.clone())).unwrap_or_default();
    Ok(Target {
        server_id: String::new(),
        name: host.clone(),
        host,
        port,
        user,
        identity_file: server::s(&check, "identityFile").to_string(),
        password_enc: if password.is_empty() { String::new() } else { crate::secrets::protect(&password)? },
        known_host_key: known,
    })
}

fn target_key(t: &Target) -> String {
    if t.server_id.is_empty() {
        format!("new|{}|{}|{}", t.host, t.port, t.user)
    } else {
        format!("srv|{}|{}|{}", t.server_id, t.port, t.user)
    }
}

fn sync_target() {
    let sel = st(|s| s.target_sel);
    ui::visible(w("vps.newhost"), sel == 0);
    let note = if sel == 0 {
        "A new host: Neximus logs in with this password or key (a fresh VPS usually gives root and a password). It is saved in the SSH menu after a successful run."
    } else {
        "A saved server of the SSH menu: Neximus logs in with its saved settings."
    };
    ui::set_text(w("vps.target-note"), note);
    render_distro();
}

fn current_detection() -> Option<Detected> {
    let key = target().ok().map(|t| target_key(&t))?;
    st(|s| s.detected.as_ref().filter(|(k, _)| *k == key).map(|(_, d)| d.clone()))
}

/// The family the commands are for: the one picked, else the detected one.
fn family() -> Result<Family, String> {
    let i = dialogs::combo_selected(w("vps.family"));
    if i > 0 {
        return Ok(FAMILIES[(i - 1) as usize]);
    }
    match current_detection() {
        Some(d) => d.family,
        None => Err("Detect the distro first (or pick its family for an export).".into()),
    }
}

fn render_distro() {
    let label = w("vps.distro");
    let (text, kind) = if st(|s| s.detecting) {
        ("detecting...".to_string(), "warn")
    } else {
        match current_detection() {
            Some(d) => match &d.family {
                Ok(f) => (format!("\u{f00c} {} · {} · as {}", d.os.label(), f.short(), d.user), "good"),
                Err(e) => (format!("\u{f071} {e}"), "bad"),
            },
            None => ("distro not detected".into(), "muted"),
        }
    };
    ui::set_text(label, &text);
    ui::set_attr(label, "Color", tone(kind));
}

fn detect() {
    detect_with(None);
}

fn detect_with(trust: Option<String>) {
    let t = match target() {
        Ok(t) => t,
        Err(e) => return toast_error(&e),
    };
    st(|s| s.detecting = true);
    render_distro();
    let key = target_key(&t);
    let t2 = t.clone();
    remote::background(
        move || runner::detect(&t2, trust),
        move |r| {
            st(|s| s.detecting = false);
            match r {
                Ok(d) => {
                    if !t.server_id.is_empty() && t.known_host_key != d.fingerprint && !d.fingerprint.is_empty() {
                        remote::ssh::remember_host_key(&t.server_id, &d.fingerprint);
                    }
                    if d.user != "root" && !d.sudo {
                        toast_error(&format!("{} is not root and the server has no sudo: the steps cannot run.", d.user));
                    }
                    st(|s| s.detected = Some((key, d)));
                }
                Err(ConnectError::HostKey(k)) => {
                    if dialogs::confirm_host_key(&k) {
                        return detect_with(Some(k.fingerprint));
                    }
                }
                Err(e) => toast_error(&e.to_string()),
            }
            render_distro();
        },
    );
}

// ---------- the form ----------

fn render_template_choices() {
    let chosen = st(|s| s.chosen.clone());
    let box_ = w("vps.templates");
    ui::clear(box_);
    for t in templates() {
        let on = chosen.contains(&t.id);
        let short: String = t.description.chars().take(110).collect::<String>() + if t.description.chars().count() > 110 { "..." } else { "" };
        ui::add_xml(
            box_,
            &format!(
                r#"<Border Class="card{sel}" Padding="10" MinWidth="230" MaxWidth="420" Tooltip="{desc}"><VBox Spacing="4"><HBox Spacing="6"><Checkbox Name="vps.tc.{id}" Text="{name}" Checked="{on}" Slot.Fill="1"/>{tag}</HBox><Label Class="muted" Wrap="true" Text="{short}"/></VBox></Border>"#,
                sel = if on { " selected" } else { "" },
                id = esc(&t.id),
                name = esc(&t.name),
                desc = esc(&t.description),
                tag = if t.builtin { String::new() } else { r#"<Label Class="dim" Text="custom" Slot.VAlign="Center"/>"#.to_string() },
                short = esc(&format!("{} steps · {short}", t.steps.len())),
            ),
        );
        let id = t.id.clone();
        ui::on_check(w(&format!("vps.tc.{id}")), move |on| {
            read_form();
            st(|s| {
                s.chosen.retain(|x| *x != id);
                if on {
                    s.chosen.push(id.clone());
                }
            });
            // not from inside the callback of the checkbox the rebuild deletes
            rt::later(0.0, || {
                render_template_choices();
                render_form();
            });
        });
    }
}

fn var_row(v: &Var, value: &str, secret_set: bool, keys: &[remote::keys::KeyInfo]) -> String {
    let k = esc(&v.key);
    let label = esc(&v.label);
    let help = if v.help.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&v.help)) };
    match v.kind {
        VarKind::Bool => format!(r#"<VBox Name="vps.r.{k}" Spacing="2" MinWidth="280" MaxWidth="520"><Checkbox Name="vps.v.{k}" Text="{label}" Checked="{}"/>{help}</VBox>"#, template::truthy(value)),
        VarKind::Choice => {
            let sel = v.options.iter().position(|o| o == value).unwrap_or(0);
            format!(r#"<VBox Name="vps.r.{k}" Spacing="3" MinWidth="220" MaxWidth="420"><Label Class="dim" Text="{label}"/><ComboBox Name="vps.v.{k}" Items="{}" Selected="{sel}"/>{help}</VBox>"#, esc(&v.options.join("|")))
        }
        VarKind::Lines => format!(r#"<VBox Name="vps.r.{k}" Spacing="3" MinWidth="300"><Label Class="dim" Wrap="true" Text="{label}"/><TextEditor Name="vps.v.{k}" Height="84" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Text="{}"/>{help}</VBox>"#, esc(value)),
        VarKind::Secret => format!(r#"<VBox Name="vps.r.{k}" Spacing="3" MinWidth="240" MaxWidth="420"><Label Class="dim" Text="{label}"/><TextInput Name="vps.v.{k}" Password="true" Placeholder="{}"/>{help}</VBox>"#, if secret_set { "typed (hidden)" } else { "generated when empty" }),
        VarKind::Key => {
            let items = std::iter::once(if keys.is_empty() { "No public keys in ~/.ssh (make one in SSH Keys)".to_string() } else { "Pick one of your keys...".to_string() })
                .chain(keys.iter().map(|x| format!("{} · {}{}", x.name, x.label, if x.comment.is_empty() { String::new() } else { format!(" · {}", x.comment) }).replace('|', "/")))
                .collect::<Vec<_>>()
                .join("|");
            format!(r#"<VBox Name="vps.r.{k}" Spacing="3" MinWidth="300"><Label Class="dim" Text="{label}"/><ComboBox Name="vps.k.{k}" Items="{}" Selected="0"/><TextInput Name="vps.v.{k}" Text="{}" Placeholder="ssh-ed25519 AAAA... you@laptop"/>{help}</VBox>"#, esc(&items), esc(value))
        }
        VarKind::File => format!(r#"<VBox Name="vps.r.{k}" Spacing="3" MinWidth="300"><Label Class="dim" Text="{label}"/><HBox Spacing="4"><TextInput Name="vps.v.{k}" Text="{}" Placeholder="~/project/docker-compose.yml" Slot.Fill="1"/><Button Text="Browse..." OnClicked="vps.file:{k}"/></HBox>{help}</VBox>"#, esc(value)),
        _ => format!(r#"<VBox Name="vps.r.{k}" Spacing="3" MinWidth="200" MaxWidth="420"><Label Class="dim" Text="{label}"/><TextInput Name="vps.v.{k}" Text="{}" Placeholder="{}"/>{help}</VBox>"#, esc(value), esc(&v.default)),
    }
}

/// The options of the chosen templates, a card each (a variable shared by two templates shows once).
fn render_form() {
    let ts = chosen_templates();
    let vars = plan::merged_vars(&ts);
    let keys: Vec<remote::keys::KeyInfo> = remote::keys::list(&[]).unwrap_or_default().into_iter().filter(|k| k.public_key.is_some()).collect();
    let mut key_files = HashMap::new();
    for k in &keys {
        if let (Some(p), true) = (&k.public_key, k.has_private) {
            key_files.insert(p.clone(), k.path.clone());
        }
    }
    let (values, secrets) = st(|s| (s.values.clone(), s.secrets.clone()));
    let form = w("vps.form");
    ui::clear(form);
    if ts.is_empty() {
        ui::add_xml(form, r#"<Label Class="dim" Wrap="true" Text="Pick a template above to see its options." Slot.Padding="4"/>"#);
    }
    for t in &ts {
        let mine: Vec<&Var> = vars.iter().filter(|(tid, _)| *tid == t.id).map(|(_, v)| v).collect();
        let row = |v: &&Var| var_row(v, values.get(&v.key).map(String::as_str).unwrap_or(&v.default), secrets.get(&v.key).is_some_and(|x| !x.is_empty()), &keys);
        // lines, keys and files take the whole width; the others wrap
        let wide = |v: &&&Var| matches!(v.kind, VarKind::Lines | VarKind::Key | VarKind::File);
        let small: String = mine.iter().filter(|v| !wide(v)).map(row).collect();
        let large: String = mine.iter().filter(|v| wide(v)).map(row).collect();
        let body = if mine.is_empty() { r#"<Label Class="muted" Text="No options."/>"#.to_string() } else { format!(r#"<WrapBox Spacing="12">{small}</WrapBox>{large}"#) };
        ui::add_xml(form, &format!(r#"<Border Class="card" Padding="12"><VBox Spacing="8"><Label Text="{}" TextSize="15"/>{body}</VBox></Border>"#, esc(&t.name)));
    }
    for (_, v) in &vars {
        let input = w(&format!("vps.v.{}", v.key));
        match v.kind {
            VarKind::Bool => ui::on_check(input, |_| form_changed()),
            VarKind::Choice => dialogs::on_combo(input, |_| form_changed()),
            VarKind::Lines => ui::on_editor_changed(input, form_changed),
            VarKind::Key => {
                ui::on_text_changed(input, |_| form_changed());
                let list: Vec<String> = keys.iter().map(|k| k.public_key.clone().unwrap_or_default()).collect();
                dialogs::on_combo(w(&format!("vps.k.{}", v.key)), move |i| {
                    if let Some(line) = (i > 0).then(|| list.get(i as usize - 1)).flatten() {
                        ui::set_input_text(input, line);
                        form_changed();
                    }
                });
            }
            _ => ui::on_text_changed(input, |_| form_changed()),
        }
    }
    st(|s| {
        s.form_keys = vars.clone();
        s.key_files = key_files;
    });
    form_changed();
}

/// Reads the fields into the state (values and secrets).
fn read_form() {
    let vars = st(|s| s.form_keys.clone());
    for (_, v) in vars {
        let input = w(&format!("vps.v.{}", v.key));
        if input == R_INVALID_ID {
            continue;
        }
        let value = match v.kind {
            VarKind::Bool => dialogs::checked(input).to_string(),
            VarKind::Choice => v.options.get(dialogs::combo_selected(input).max(0) as usize).cloned().unwrap_or_default(),
            VarKind::Lines => ui::editor_text(input),
            VarKind::Secret => {
                let t = ui::input_text(input);
                if !t.is_empty() {
                    st(|s| s.secrets.insert(v.key.clone(), t));
                }
                continue;
            }
            _ => ui::input_text(input).trim().to_string(),
        };
        st(|s| s.values.insert(v.key.clone(), value));
    }
}

/// Shows the options whose condition holds.
fn form_changed() {
    read_form();
    let (vars, mut values) = st(|s| (s.form_keys.clone(), s.values.clone()));
    for (_, v) in &vars {
        values.entry(v.key.clone()).or_insert_with(|| v.default.clone());
    }
    plan::derive(&mut values, &vars, &Context::default(), None);
    for (_, v) in &vars {
        if !v.when.is_empty() {
            ui::visible(w(&format!("vps.r.{}", v.key)), template::eval_when(&v.when, &values));
        }
    }
}

/// The values of the form, with the content of the files (base64), for a plan.
fn given_values() -> Result<BTreeMap<String, String>, String> {
    read_form();
    let (mut values, vars) = st(|s| (s.values.clone(), s.form_keys.clone()));
    for (_, v) in vars.iter().filter(|(_, v)| v.kind == VarKind::File) {
        let path = values.get(&v.key).cloned().unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        let p = server::expand_home(&path);
        let meta = crate::os::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        if meta.len() > 256 * 1024 {
            return Err(format!("{} is larger than 256 KB.", p.display()));
        }
        use base64::Engine;
        let bytes = crate::os::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        values.insert(format!("{}_b64", v.key), base64::engine::general_purpose::STANDARD.encode(bytes));
    }
    Ok(values)
}

fn context() -> Context {
    match target() {
        Ok(t) => Context { host: t.host, current_port: t.port, login_user: current_detection().map(|d| d.user).unwrap_or(t.user) },
        Err(_) => Context { host: String::new(), current_port: 22, login_user: "root".into() },
    }
}

fn secrets_given() -> BTreeSet<String> {
    st(|s| s.secrets.iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| k.clone()).collect())
}

/// The plan of the form for `family`, or the errors.
fn make_plan(family: Family) -> Result<Plan, Vec<String>> {
    let ts = chosen_templates();
    if ts.is_empty() {
        return Err(vec!["Pick at least one template.".into()]);
    }
    let given = given_values().map_err(|e| vec![e])?;
    let mut errs = Vec::new();
    for (_, v) in plan::merged_vars(&ts).iter().filter(|(_, v)| v.kind == VarKind::Secret) {
        if let Some(x) = st(|s| s.secrets.get(&v.key).cloned()) {
            if let Err(e) = plan::check_value(v, &x) {
                errs.push(e);
            }
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    plan::prepare(&ts, &given, &secrets_given(), &context(), family)
}

fn show_errors(errs: &[String]) {
    let l = w("vps.errors");
    ui::set_text(l, &errs.iter().map(|e| format!("\u{f071} {e}")).collect::<Vec<_>>().join("\n"));
    ui::visible(l, !errs.is_empty());
}

// ---------- pages ----------

pub fn set_page(page: i32) {
    if page == 0 {
        fill_targets(None);
    }
    st(|s| s.page = page);
    unsafe { Rswitcher_set_index(w("vps.pages"), page) };
    for (name, p) in [("vps.nav.setup", 0), ("vps.nav.run", 2), ("vps.nav.templates", 4), ("vps.nav.runs", 5)] {
        let on = p == page || (page == 1 && p == 0) || (page == 3 && p == 5) || (page == 6 && p == 4);
        ui::set_attr(w(name), "Style", if on { "Default" } else { "Flat" });
    }
    match page {
        2 => render_run(),
        3 => render_report(),
        4 => render_templates(),
        5 => render_runs(),
        6 => render_editor(),
        _ => {}
    }
    let sub = st(|s| s.run.as_ref().filter(|r| r.status == RunStatus::Running).map(|r| format!("running: {}", r.title))).unwrap_or_default();
    ui::set_text(w("vps.subtitle"), &sub);
}

// ---------- preview ----------

fn preview() {
    let f = match family() {
        Ok(f) => f,
        Err(e) => return show_errors(&[e]),
    };
    match make_plan(f) {
        Err(e) => show_errors(&e),
        Ok(p) => {
            show_errors(&[]);
            st(|s| s.plan = Some(p));
            render_preview();
            set_page(1);
        }
    }
}

fn mono_block(text: &str) -> String {
    format!(r#"<Label Class="mono" Wrap="true" Selectable="true" Text="{}"/>"#, esc(text))
}

fn render_preview() {
    let Some(p) = st(|s| s.plan.clone()) else { return };
    let list = w("vps.pv.list");
    ui::clear(list);
    let fam = p.family.map(|f| f.label()).unwrap_or("");
    let det = current_detection();
    ui::set_text(w("vps.pv.title"), &format!("Dry run: {} steps for {fam}", p.steps.len()));
    let can_run = det.as_ref().is_some_and(|d| d.family.as_ref().ok() == p.family.as_ref());
    dialogs::enable(w("vps.pv.run"), can_run && !st(|s| s.busy));
    let mut head = String::new();
    if !can_run {
        head.push_str(r#"<Label Class="muted" Wrap="true" Text="Detect the distro of a server to run this live; exports work without one."/>"#);
    }
    for wn in &p.warnings {
        head.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, tone("warn"), esc(&format!("\u{f071} {wn}"))));
    }
    let mut ports: Vec<String> = Vec::new();
    for s in &p.steps {
        for x in &s.ports {
            if !ports.contains(x) {
                ports.push(x.clone());
            }
        }
    }
    head.push_str(&format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&format!("Commands run as root (with sudo when you log in as another user); a step is skipped when its check says it is done. Passwords show as {}. Firewall ports: {}.", template::MASK, if ports.is_empty() { "none".to_string() } else { ports.join(", ") }))));
    if !p.not_applicable.is_empty() {
        head.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Not needed on this distro: {}.", p.not_applicable.join(", ")))));
    }
    ui::add_xml(list, &format!(r#"<VBox Spacing="4">{head}</VBox>"#));
    let names: HashMap<String, String> = templates().into_iter().map(|t| (t.id, t.name)).collect();
    for (i, s) in p.steps.iter().enumerate() {
        let body = match s.kind {
            StepKind::TestLogin => r#"<Label Class="dim" Wrap="true" Text="Neximus opens a new SSH connection with the new user and key (and port). Only when it works does the next step lock SSH down; otherwise the run stops here."/>"#.to_string(),
            _ => {
                let mut b = format!(r#"<Label Class="muted" Text="$"/>{}"#, mono_block(&plan::masked(&s.cmd, &p.secrets)));
                if !s.check.is_empty() {
                    b.push_str(&format!(r#"<Label Class="muted" Text="Already done when:"/>{}"#, mono_block(&plan::masked(&s.check, &p.secrets))));
                }
                if !s.rollback.is_empty() {
                    b.push_str(&format!(r#"<Label Class="muted" Text="Rollback:"/>{}"#, mono_block(&plan::masked(&s.rollback, &p.secrets))));
                }
                b
            }
        };
        let note = if s.note.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&s.note)) };
        let kind = match s.kind {
            StepKind::TestLogin => format!(r#"<Label Text="safety check" Color="{}" Slot.VAlign="Center"/>"#, tone("info")),
            StepKind::Lockdown => format!(r#"<Label Text="lock-down" Color="{}" Slot.VAlign="Center"/>"#, tone("warn")),
            _ => String::new(),
        };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10"><VBox Spacing="4"><WrapBox Spacing="8"><Label Text="{n}." Class="dim" Slot.VAlign="Center"/><Label Text="{name}" Wrap="true" Slot.VAlign="Center"/>{kind}<Label Class="muted" Text="{tpl}" Slot.VAlign="Center"/></WrapBox>{note}{body}</VBox></Border>"#,
                n = i + 1,
                name = esc(&s.name),
                tpl = esc(names.get(&s.template).map(String::as_str).unwrap_or("")),
            ),
        );
    }
}

// ---------- export ----------

fn export_menu() {
    let r = dialogs::ask("Export", "A bash script that detects the distro and skips what is done, a cloud-init user-data file for a new server, or an Ansible playbook with its inventory.", None, &[("bash script", "bash", "Primary"), ("cloud-init", "cloud-init", ""), ("Ansible", "ansible", "")]);
    if let Some((kind, _)) = r {
        export_as(&kind);
    }
}

fn export_as(kind: &str) {
    let ts = chosen_templates();
    if ts.is_empty() {
        return show_errors(&["Pick at least one template.".into()]);
    }
    // every family (the script detects the distro), or only the one picked
    let fams: Vec<Family> = if dialogs::combo_selected(w("vps.family")) > 0 { vec![family().unwrap_or(Family::Debian)] } else { FAMILIES.to_vec() };
    let mut plans = Vec::new();
    for f in fams {
        match make_plan(f) {
            Ok(p) => plans.push((f, p)),
            Err(e) => {
                set_page(0);
                return show_errors(&e);
            }
        }
    }
    show_errors(&[]);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
  <VBox Spacing="10">
    <Label Text="Export: {}" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="Passwords are not written in the file: the script reads them from NX_... variables or generates them on the server (/root/neximus-credentials); the playbook asks for them."/>
    <Checkbox Name="vps.ex.reveal" Text="Write the passwords in the file in plain text"/>
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="Cancel" OnClicked="rd:"/><Button Text="Copy" OnClicked="rd:copy"/><Button Text="Save to a file..." Style="Primary" OnClicked="rd:save"/></WrapBox>
  </VBox>
</Border>"#,
        dialogs::width(460.0),
        esc(kind)
    );
    let choice: Rc<RefCell<Option<(String, bool)>>> = Rc::new(RefCell::new(None));
    let c2 = choice.clone();
    dialogs::run(&xml, move |v, c| {
        if v.is_empty() {
            return dialogs::close(c, 0);
        }
        *c2.borrow_mut() = Some((v.to_string(), dialogs::checked(find(c, "vps.ex.reveal"))));
        dialogs::close(c, 1);
    });
    let Some((action, reveal)) = choice.borrow_mut().take() else { return };
    // the passwords to write: the typed ones, and new ones for the empty (kept, so a later run uses the same)
    let reveal_map = reveal.then(|| {
        let keys: BTreeSet<String> = plans.iter().flat_map(|(_, p)| p.secrets.iter().cloned()).collect();
        st(|s| {
            for k in &keys {
                s.secrets.entry(k.clone()).or_insert_with(runner::generate_password);
            }
            s.secrets.clone()
        })
    });
    let t = target().ok();
    let labels: BTreeMap<String, String> = plan::merged_vars(&ts).into_iter().filter(|(_, v)| v.kind == VarKind::Secret).map(|(_, v)| (v.key.clone(), v.label.clone())).collect();
    let meta = export::Meta {
        title: format!("VPS setup: {}", ts.iter().map(|t| t.name.clone()).collect::<Vec<_>>().join(" + ")),
        generated_at: now(),
        host: t.as_ref().map(|t| t.host.clone()).unwrap_or_default(),
        port: t.as_ref().map(|t| t.port).unwrap_or(22),
        user: t.as_ref().map(|t| t.user.clone()).unwrap_or_else(|| "root".into()),
        secret_labels: labels,
    };
    let (text, name, extra) = match kind {
        "cloud-init" => (export::cloud_init(&plans, &meta, reveal_map.as_ref()), "user-data.yaml", None),
        "ansible" => {
            let a = export::ansible(&plans, &meta, reveal_map.as_ref());
            (a.playbook, "playbook.yml", Some(a.inventory))
        }
        _ => (export::bash(&plans, &meta, reveal_map.as_ref()), "neximus-setup.sh", None),
    };
    if action == "copy" {
        let all = match &extra {
            Some(inv) => format!("{text}\n# ---- inventory.ini ----\n{}", inv.lines().map(|l| format!("# {l}")).collect::<Vec<_>>().join("\n")),
            None => text,
        };
        ui::clipboard_set(&all);
        return toast(&format!("{name} copied"));
    }
    let start = crate::store::home().to_string_lossy().into_owned();
    let Some(path) = dialogs::save_file(&format!("Save the {kind} export"), &start, name) else { return };
    let r = (|| -> Result<String, String> {
        write_private(&path, &text, kind == "bash")?;
        if let Some(inv) = &extra {
            let p = std::path::Path::new(&path).with_file_name("inventory.ini");
            write_private(&p.to_string_lossy(), inv, false)?;
            return Ok(format!("Saved {path} and {}", p.display()));
        }
        Ok(format!("Saved {path}"))
    })();
    match r {
        Ok(m) => toast(&m),
        Err(e) => toast_error(&e),
    }
}

/// Writes a file readable by this user only (it may hold passwords).
fn write_private(path: &str, text: &str, exec: bool) -> Result<(), String> {
    use std::io::Write;
    use crate::os::posix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).map_err(|e| format!("{path}: {e}"))?;
    f.write_all(text.as_bytes()).map_err(|e| format!("{path}: {e}"))?;
    let _ = crate::os::fs::set_permissions(path, crate::os::fs::Permissions::from_mode(if exec { 0o700 } else { 0o600 }));
    Ok(())
}

// ---------- the live run ----------

fn save_run() {
    let r = st(|s| {
        if let Some(r) = s.run.as_mut() {
            r.updated_at = now();
        }
        s.run.clone()
    });
    if let Some(r) = r {
        app::with(|a| a.store.put(RUNS, &r.id, &r.to_json()));
    }
}

fn with_run<R>(f: impl FnOnce(&mut Run) -> R) -> Option<R> {
    st(|s| s.run.as_mut().map(f))
}

/// Starts a run from the preview: the secrets are encrypted into it, then the terminal opens and the first step runs.
fn start_run() {
    if st(|s| s.busy || s.run.as_ref().is_some_and(|r| r.status == RunStatus::Running)) {
        return toast_error("A run is in progress: pause or finish it first.");
    }
    let Some(p) = st(|s| s.plan.clone()) else { return };
    let Some(det) = current_detection() else { return toast_error("Detect the distro first.") };
    let Ok(family) = det.family.clone() else { return toast_error("This distro is not supported.") };
    if p.family != Some(family) {
        return toast_error("The preview is for another distro family: preview again.");
    }
    let mut t = match target() {
        Ok(t) => t,
        Err(e) => return toast_error(&e),
    };
    t.known_host_key = det.fingerprint.clone();
    t.user = det.user.clone();
    let ts = chosen_templates();
    let vars = plan::merged_vars(&ts);
    let mut secrets = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for k in &p.secrets {
        let used = p.steps.iter().any(|s| template::var_names(&s.cmd).contains(k) || template::var_names(&s.check).contains(k));
        let test_pw = k == "user_password" && p.steps.iter().any(|s| s.kind == StepKind::TestLogin);
        if !used && !test_pw {
            continue;
        }
        let plain = st(|s| s.secrets.get(k).cloned()).filter(|v| !v.is_empty()).unwrap_or_else(runner::generate_password);
        match crate::secrets::protect(&plain) {
            Ok(enc) => {
                secrets.insert(k.clone(), enc);
            }
            Err(e) => return toast_error(&format!("Could not encrypt a password: {e}")),
        }
        labels.insert(k.clone(), vars.iter().find(|(_, v)| v.key == *k).map(|(_, v)| v.label.clone()).unwrap_or_else(|| k.clone()));
    }
    let v = |k: &str| p.values.get(k).cloned().unwrap_or_default();
    let new_login = p.steps.iter().any(|s| s.kind == StepKind::TestLogin).then(|| NewLogin {
        user: v("user"),
        port: v("ssh_port").parse().unwrap_or(t.port),
        private_key: st(|s| s.key_files.get(&v("pubkey")).cloned()).unwrap_or_default(),
    });
    let run = Run {
        id: crate::agents::uuid(),
        created_at: now(),
        updated_at: now(),
        title: format!("{} · {}", if t.name.is_empty() { &t.host } else { &t.name }, ts.iter().map(|x| x.name.clone()).collect::<Vec<_>>().join(" + ")),
        template_names: ts.iter().map(|x| x.name.clone()).collect(),
        template_ids: ts.iter().map(|x| x.id.clone()).collect(),
        family: Some(family),
        distro: det.os.label(),
        original: t.clone(),
        target: t,
        new_login,
        values: p.values.clone(),
        secrets,
        secret_labels: labels,
        steps: p.steps.iter().map(|s| RunStep { step: s.clone(), ..Default::default() }).collect(),
        status: RunStatus::Running,
        ..Default::default()
    };
    st(|s| {
        s.run = Some(run);
        s.open_step = None;
        s.secrets.clear();
    });
    save_run();
    set_page(2);
    connect_terminal();
    rt::later(1.0, advance);
}

/// Opens (again) the terminal of the run: the system's ssh to the target.
fn connect_terminal() {
    let Some(r) = st(|s| s.run.clone()) else { return };
    if let Some(old) = st(|s| s.session.take()) {
        old.stop();
    }
    let mut srv = r.target.server_json();
    // the host key was checked (and confirmed) over libssh2 when the distro was detected
    srv["args"] = json!("-o StrictHostKeyChecking=accept-new -o ServerAliveInterval=30");
    let password = if r.target.password_enc.is_empty() { None } else { crate::secrets::unprotect(&r.target.password_enc).ok() };
    match remote::ssh::terminal_launch(&srv, password.as_deref()) {
        Err(e) => toast_error(&e),
        Ok((program, args, env)) => {
            let banner = format!("\x1b[90m[neximus] VPS setup on {}: the steps start here; type your sudo password if it asks.\x1b[0m\r\n", r.target.label());
            match Session::spawn(Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env, banner }, 120, 32) {
                Ok(sess) => {
                    if let Some(t) = st(|s| s.term.clone()) {
                        t.attach(Some(sess.clone()));
                        t.focus();
                    }
                    st(|s| s.session = Some(sess));
                }
                Err(e) => toast_error(&e),
            }
        }
    }
    render_run();
}

fn session_live() -> bool {
    st(|s| s.session.as_ref().is_some_and(|x| x.is_live()))
}

fn plain_secrets(r: &Run) -> Result<BTreeMap<String, String>, String> {
    r.secrets.iter().map(|(k, v)| crate::secrets::unprotect(v).map(|p| (k.clone(), p)).map_err(|e| format!("{k}: {e}"))).collect()
}

fn fail_step(idx: usize, msg: String) {
    with_run(|r| {
        r.steps[idx].status = Status::Failed;
        r.steps[idx].error = msg.clone();
        r.status = RunStatus::Failed;
        r.message = msg;
    });
    save_run();
    render_run();
}

/// Runs the next step that is not done, unless the run is paused or a step is running.
fn advance() {
    if st(|s| s.busy) {
        return;
    }
    let Some(r) = st(|s| s.run.clone()) else { return };
    if r.status != RunStatus::Running {
        return render_run();
    }
    let Some(idx) = r.next_index() else { return finish() };
    let step = r.steps[idx].clone();
    if step.step.kind == StepKind::Lockdown && !r.login_tested(idx) {
        return fail_step(idx, "Stopped before the lock-down: the new SSH login was not tested successfully in this run. Nothing was locked down.".into());
    }
    let secrets = match plain_secrets(&r) {
        Ok(s) => s,
        Err(e) => return fail_step(idx, format!("A password of this run cannot be decrypted: {e}")),
    };
    if step.step.kind != StepKind::TestLogin && !session_live() {
        with_run(|r| r.status = RunStatus::Paused);
        save_run();
        render_run();
        return toast_error("The terminal is not connected: click Connect terminal, then Continue.");
    }
    with_run(|r| {
        let s = &mut r.steps[idx];
        s.status = Status::Running;
        s.attempts += 1;
        s.started_at = now();
        s.error.clear();
        r.message.clear();
    });
    st(|s| {
        s.busy = true;
        s.cancel = Arc::new(AtomicBool::new(false));
    });
    save_run();
    render_run();
    let target = r.target.clone();
    if step.step.kind == StepKind::TestLogin {
        let Some(new) = r.new_login.clone() else {
            st(|s| s.busy = false);
            return fail_step(idx, "No new login to test (no user in the hardening).".into());
        };
        let pw = secrets.get("user_password").cloned();
        remote::background(move || runner::test_login(&target, &new, pw), move |res| step_done(idx, res.map(|m| (runner::Outcome::Code(0), m))));
        return;
    }
    let session = st(|s| s.session.clone()).expect("a live session");
    let cancel = st(|s| s.cancel.clone());
    let (cmd, check, masks) = runner::fill(&step.step, &secrets);
    let nonce = runner::nonce();
    let script = runner::step_script(&nonce, idx, &step.step.name, &cmd, &check);
    let as_root = target.user == "root";
    remote::background(
        move || -> Result<(runner::Outcome, String), String> {
            let path = runner::upload(&target, &format!("{nonce}-{idx}.sh"), &script)?;
            let (o, log) = runner::run_in_terminal(session.as_ref(), &path, as_root, &nonce, idx, &cancel)?;
            Ok((o, template::mask_values(&log, &masks)))
        },
        move |res| step_done(idx, res),
    );
}

fn step_done(idx: usize, res: Result<(runner::Outcome, String), String>) {
    st(|s| s.busy = false);
    let mut ok = false;
    let mut lockdown_done = false;
    with_run(|r| {
        let s = &mut r.steps[idx];
        s.finished_at = now();
        match res {
            Ok((runner::Outcome::Skip, log)) => {
                s.status = Status::AlreadyDone;
                s.log = log;
                ok = true;
            }
            Ok((runner::Outcome::Code(0), log)) => {
                s.status = Status::Done;
                s.log = log;
                ok = true;
            }
            Ok((runner::Outcome::Code(c), log)) => {
                s.status = Status::Failed;
                s.error = format!("exit code {c}");
                s.log = log;
            }
            Err(e) => {
                s.status = Status::Failed;
                s.error = e;
            }
        }
        if ok && s.step.kind == StepKind::Lockdown {
            lockdown_done = true;
        }
        if !ok {
            r.status = RunStatus::Failed;
            r.message = match s.step.kind {
                StepKind::TestLogin => format!("{} SSH was NOT locked down. Fix it (key, port, firewall) and Retry, or Skip the test (the lock-down is skipped with it).", s.error),
                StepKind::Lockdown => format!("The lock-down failed ({}). The old sshd config is in /etc/ssh/sshd_config.neximus-bak: open the step and use Roll back if you cannot log in as before.", s.error),
                StepKind::Shell => format!("\"{}\" failed ({}). Retry it, skip it, or come back later (Runs).", s.step.name, s.error),
            };
        }
    });
    if lockdown_done {
        // from now on Neximus logs in as the new user, on the new port
        with_run(|r| {
            if let Some(n) = r.new_login.clone() {
                let lockdown = template::truthy(r.values.get("ssh_lockdown").map(String::as_str).unwrap_or(""));
                r.target.port = n.port;
                // key-only SSH: log in as the new user from now on (a port change alone keeps the login)
                if lockdown {
                    r.target.user = n.user;
                    r.target.identity_file = n.private_key;
                    r.target.password_enc.clear();
                }
            }
        });
    }
    save_run();
    render_run();
    if ok {
        rt::later(0.3, advance);
    }
}

/// After the last step: save the server, add it to Monitor, keep the report.
fn finish() {
    let Some(r) = st(|s| s.run.clone()) else { return };
    let (_, failed, _, _) = r.counts();
    let mut after = Vec::new();
    let t = &r.target;
    let existing = (!t.server_id.is_empty()).then(|| remote::find_server(&t.server_id)).flatten();
    let hostname = r.values.get("hostname").cloned().filter(|h| !h.is_empty() && r.uses("hardening"));
    let input = json!({
        "protocol": "ssh", "host": t.host, "port": if t.port == 22 { String::new() } else { t.port.to_string() }, "username": t.user,
        "identityFile": t.identity_file,
        "name": existing.as_ref().map(server::name).or(hostname).unwrap_or_else(|| t.host.clone()),
        "color": existing.as_ref().map(server::color).unwrap_or_else(|| server::DEFAULT_COLOR.to_string()),
        "args": existing.as_ref().map(|e| server::s(e, "args").to_string()).unwrap_or_default(),
        "remoteCommand": existing.as_ref().map(|e| server::s(e, "remoteCommand").to_string()).unwrap_or_default(),
        "remotePath": existing.as_ref().map(|e| server::s(e, "remotePath").to_string()).unwrap_or_default(),
    });
    let saved_id = match server::normalize(&input, existing.as_ref()) {
        Ok(mut v) => {
            v["passwordEnc"] = json!(t.password_enc);
            v["knownHostKey"] = json!(t.known_host_key);
            if let (Some(Value::Object(old)), Value::Object(new)) = (existing.as_ref(), &mut v) {
                for (k, x) in old {
                    new.entry(k.clone()).or_insert_with(|| x.clone());
                }
            }
            let id = server::id(&v);
            app::with(|a| a.store.put("servers", &id, &v));
            after.push(format!("{} the server \"{}\" ({}) in the SSH menu: it shows in SSH, Files, SSH Keys, Docker (remote host), Sites / Proxy / Firewall and Monitor.", if existing.is_some() { "Updated" } else { "Saved" }, server::name(&v), server::target(&v)));
            Some(id)
        }
        Err(e) => {
            after.push(format!("The server could not be saved: {e}"));
            None
        }
    };
    if let Some(id) = &saved_id {
        crate::views::services::linux::monitor::set_monitored(id, true);
        after.push("Monitoring is on for it in Monitor (history and alerts).".into());
        if r.uses("docker") {
            after.push("Docker was installed: pick the server as the host in the Docker menu.".into());
        }
        if r.uses("web") {
            after.push("A web stack was set up: pick the server in Sites and Proxy to manage its sites and certificates.".into());
        }
    }
    with_run(|r| {
        r.after.extend(after);
        r.finished_at = now();
        r.status = if failed > 0 { RunStatus::Failed } else { RunStatus::Done };
        if let Some(id) = &saved_id {
            r.target.server_id = id.clone();
        }
        r.message = if failed > 0 { "Finished with failed steps: see the report.".into() } else { "Finished: see the report.".into() };
    });
    save_run();
    toast("VPS setup finished");
    let id = st(|s| s.run.as_ref().map(|r| r.id.clone()));
    st(|s| s.report_id = id);
    set_page(3);
}

fn run_action(a: &str) {
    match a {
        "pause" => {
            with_run(|r| r.status = RunStatus::Paused);
            save_run();
            toast("Paused after the current step");
        }
        "continue" => {
            if !session_live() {
                connect_terminal();
            }
            with_run(|r| r.status = RunStatus::Running);
            save_run();
            rt::later(1.0, advance);
        }
        "retry" => {
            with_run(|r| {
                if let Some(i) = r.next_index() {
                    r.steps[i].status = Status::Pending;
                }
                r.status = RunStatus::Running;
            });
            save_run();
            if !session_live() {
                connect_terminal();
                rt::later(1.0, advance);
            } else {
                advance();
            }
        }
        "skip" => {
            let kind = st(|s| s.run.as_ref().and_then(|r| r.next_index().map(|i| r.steps[i].step.kind)));
            if kind == Some(StepKind::TestLogin) && !ui::confirm(app::window(), "Skip the login test?", "Without a working new login, the lock-down step does not run either: it is skipped too.") {
                return;
            }
            with_run(|r| {
                if let Some(i) = r.next_index() {
                    r.steps[i].status = Status::Skipped;
                    r.steps[i].finished_at = now();
                    if r.steps[i].step.kind == StepKind::TestLogin {
                        for s in r.steps[i..].iter_mut().filter(|s| s.step.kind == StepKind::Lockdown) {
                            s.status = Status::Skipped;
                            s.error = "skipped: the new login was not tested".into();
                        }
                    }
                }
                r.status = RunStatus::Running;
            });
            save_run();
            advance();
        }
        "stop" => {
            st(|s| s.cancel.store(true, Ordering::Relaxed));
            with_run(|r| r.status = RunStatus::Paused);
            save_run();
        }
        "reconnect" => connect_terminal(),
        "sudo" => {
            let pw = st(|s| s.run.as_ref().and_then(|r| r.secrets.get("user_password").cloned()));
            match pw.map(|p| crate::secrets::unprotect(&p)) {
                Some(Ok(p)) => {
                    ui::clipboard_set(&p);
                    toast("The new user's password is copied (paste it with Ctrl+Shift+V)");
                }
                _ => toast_error("This run has no password of the new user."),
            }
        }
        "report" => {
            let id = st(|s| s.run.as_ref().map(|r| r.id.clone()));
            st(|s| s.report_id = id);
            set_page(3);
        }
        _ => {}
    }
    render_run();
}

/// Runs the rollback command of a step in the terminal (after a confirmation).
fn rollback(idx: usize) {
    let Some(r) = st(|s| s.run.clone()) else { return };
    let Some(step) = r.steps.get(idx).cloned() else { return };
    if step.step.rollback.trim().is_empty() {
        return;
    }
    if st(|s| s.busy) {
        return toast_error("A step is running.");
    }
    if !session_live() {
        return toast_error("The terminal is not connected: click Connect terminal first.");
    }
    if !ui::confirm(app::window(), "Roll back?", &format!("Run the rollback of \"{}\" on {}?\n\n{}", step.step.name, r.target.label(), step.step.rollback)) {
        return;
    }
    let session = st(|s| s.session.clone()).expect("a live session");
    let secrets = plain_secrets(&r).unwrap_or_default();
    let keys: BTreeSet<String> = secrets.keys().cloned().collect();
    let cmd = template::fill_secrets(&step.step.rollback, &keys, &|k| secrets.get(k).cloned().unwrap_or_default());
    let nonce = runner::nonce();
    let n = 9000 + idx;
    let script = runner::step_script(&nonce, n, &format!("rollback of {}", step.step.name), &cmd, "");
    let target = r.target.clone();
    let as_root = target.user == "root";
    let cancel = Arc::new(AtomicBool::new(false));
    st(|s| s.busy = true);
    remote::background(
        move || -> Result<(runner::Outcome, String), String> {
            let path = runner::upload(&target, &format!("{nonce}-rb.sh"), &script)?;
            runner::run_in_terminal(session.as_ref(), &path, as_root, &nonce, n, &cancel)
        },
        move |res| {
            st(|s| s.busy = false);
            let (ok, msg) = match res {
                Ok((runner::Outcome::Code(0), _)) => (true, format!("Rolled back: {}", step.step.name)),
                Ok((o, _)) => (false, format!("The rollback of {} failed ({o:?}).", step.step.name)),
                Err(e) => (false, format!("The rollback of {} failed: {e}", step.step.name)),
            };
            with_run(|r| {
                r.after.push(msg.clone());
                if ok {
                    r.steps[idx].status = Status::Skipped;
                    r.steps[idx].error = "rolled back".into();
                }
            });
            save_run();
            if ok { toast(&msg) } else { toast_error(&msg) }
            render_run();
        },
    );
}

fn render_run() {
    if !st(|s| s.built) {
        return;
    }
    let r = st(|s| s.run.clone());
    let (busy, live, open) = (st(|s| s.busy), session_live(), st(|s| s.open_step));
    ui::visible(w("vps.term-empty"), !live);
    let Some(r) = r else {
        ui::set_text(w("vps.run.title"), "No run");
        ui::set_text(w("vps.run.status"), "start one from the preview, or resume one in Runs");
        ui::set_attr(w("vps.run.status"), "Color", tone("muted"));
        ui::clear(w("vps.run.actions"));
        ui::clear(w("vps.run.steps"));
        ui::set_text(w("vps.run.message"), "");
        return;
    };
    ui::set_text(w("vps.run.title"), &r.title);
    let (ok, failed, skipped, pending) = r.counts();
    let (label, kind) = match r.status {
        RunStatus::Running if busy => ("running", "warn"),
        RunStatus::Running => ("running", "info"),
        RunStatus::Paused => ("paused", "dim"),
        RunStatus::Failed => ("stopped at a failure", "bad"),
        RunStatus::Done => ("done", "good"),
        RunStatus::Ready => ("ready", "dim"),
    };
    let status_label = w("vps.run.status");
    ui::set_text(status_label, &format!("{label} · {ok} ✓ · {failed} ✗ · {skipped} skipped · {pending} to go"));
    ui::set_attr(status_label, "Color", tone(kind));
    let msg = w("vps.run.message");
    let sudo_hint = if r.target.user != "root" && r.status == RunStatus::Running { format!("Logged in as {}: if sudo asks, type the password in the terminal. ", r.target.user) } else { String::new() };
    ui::set_text(msg, &format!("{sudo_hint}{}", r.message));
    ui::set_attr(msg, "Color", tone(if r.status == RunStatus::Failed { "bad" } else { "dim" }));
    let next = r.next_index();
    let b = |text: &str, act: &str, style: &str, on: bool, tip: &str| format!(r#"<Button Text="{}" Style="{style}" Enabled="{on}" Tooltip="{}" OnClicked="vps.run.{act}"/>"#, esc(text), esc(tip));
    let mut a = String::new();
    match r.status {
        RunStatus::Running => {
            a.push_str(&b("\u{f04c} Pause", "pause", "Default", true, "Stop after the current step"));
            a.push_str(&b("\u{f04d} Stop waiting", "stop", "Flat", busy, "Stop waiting for the current step (it may still run in the terminal)"));
        }
        RunStatus::Done => {}
        _ => {
            if let Some(i) = next {
                if r.steps[i].status == Status::Failed {
                    a.push_str(&b("\u{f01e} Retry step", "retry", "Primary", !busy, "Run the failed step again"));
                    a.push_str(&b("\u{f051} Skip step", "skip", "Default", !busy, "Mark it skipped and go on"));
                } else {
                    a.push_str(&b("\u{f04b} Continue", "continue", "Primary", !busy, "Run the next steps"));
                    a.push_str(&b("\u{f051} Skip step", "skip", "Flat", !busy, "Skip the next step"));
                }
            }
        }
    }
    a.push_str(&b(if live { "\u{f021} Reconnect" } else { "\u{f0c1} Connect terminal" }, "reconnect", "Flat", !busy, "Open the terminal session again"));
    if r.secrets.contains_key("user_password") {
        a.push_str(&b("\u{f084} Copy sudo password", "sudo", "Flat", true, "The password of the new user (for sudo prompts)"));
    }
    a.push_str(&b("\u{f15c} Report", "report", "Flat", true, "The setup report"));
    let actions = w("vps.run.actions");
    ui::clear(actions);
    ui::add_xml(actions, &format!(r#"<WrapBox Spacing="6">{a}</WrapBox>"#));
    let list = w("vps.run.steps");
    ui::clear(list);
    let secrets = r.secret_keys();
    for (i, s) in r.steps.iter().enumerate() {
        let status = if s.status == Status::Running && !busy { Status::Pending } else { s.status };
        let mut detail = String::new();
        if open == Some(i) {
            if !s.error.is_empty() {
                detail.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, tone("bad"), esc(&s.error)));
            }
            if s.step.kind != StepKind::TestLogin {
                detail.push_str(&mono_block(&plan::masked(&s.step.cmd, &secrets)));
            }
            if !s.log.is_empty() {
                let tail: Vec<&str> = s.log.lines().rev().take(60).collect::<Vec<_>>().into_iter().rev().collect();
                detail.push_str(&format!(r#"<Label Class="muted" Text="Output (last {} lines)"/>{}"#, tail.len(), mono_block(&tail.join("\n"))));
            }
            if !s.step.rollback.is_empty() && matches!(s.status, Status::Done | Status::Failed) {
                detail.push_str(&format!(r#"<WrapBox Spacing="6"><Button Text="&#xf0e2; Roll back" Class="danger" Tooltip="Run its rollback command" OnClicked="vps.rollback:{i}"/><Button Text="Copy rollback" Style="Flat" OnClicked="vps.copy-rollback:{i}"/></WrapBox>"#));
            }
        }
        let tries = if s.attempts > 1 { format!(" · try {}", s.attempts) } else { String::new() };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card{sel}" Padding="8"><VBox Spacing="4"><HBox Spacing="8"><Label Text="{icon}" Color="{color}" TextSize="15" Slot.VAlign="Center"/><Button Text="{name}" Style="Flat" Tooltip="Show its command and output" OnClicked="vps.step:{i}" Slot.Fill="1"/><Label Text="{label}{tries}" Color="{color}" Slot.VAlign="Center"/></HBox>{detail}</VBox></Border>"#,
                sel = if Some(i) == next && r.status != RunStatus::Done { " selected" } else { "" },
                icon = status.icon(),
                color = tone(status.tone()),
                name = esc(&format!("{}. {}", i + 1, s.step.name)),
                label = status.label(),
            ),
        );
    }
}

// ---------- runs and reports ----------

fn all_runs() -> Vec<Run> {
    let mut v: Vec<Run> = app::with(|a| a.store.items(RUNS)).iter().filter_map(Run::from_json).collect();
    v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    v
}

/// The sort dropdowns of the runs and of the templates (src/views/sort.rs). The runs keep "Newest" until another
/// order is picked (they were shown newest first before): the first order of a list is its default.
const SORT_RUNS: &str = "vps.runs";
const SORT_RUNS_MODES: [Mode; 6] = [Mode::Newest, Mode::Oldest, Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Status];
const SORT_TPL: &str = "vps.templates";
const SORT_TPL_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Kind];

fn add_sort_dropdowns() {
    sort::add_to_with(w("vps.runs.sortbox"), SORT_RUNS, &SORT_RUNS_MODES, &[(Mode::LastUsed, "Last activity"), (Mode::Status, "Status")], render_runs);
    sort::add_to_with(w("vps.tpl.sortbox"), SORT_TPL, &SORT_TPL_MODES, &[(Mode::LastUsed, "Last edited"), (Mode::Newest, "Newest added"), (Mode::Kind, "Custom first")], render_templates);
}

fn render_runs() {
    let list = w("vps.runs.list");
    ui::clear(list);
    let mut runs = all_runs();
    let keys = sort::Keys::new(|r: &Run| r.title.clone())
        .used(|r: &Run| sort::time_of(&json!(r.updated_at)))
        .created(|r: &Run| sort::time_of(&json!(r.created_at)))
        .status(|r: &Run| {
            match r.status {
                RunStatus::Running => "0",
                RunStatus::Paused => "1",
                RunStatus::Failed => "2",
                RunStatus::Ready => "3",
                RunStatus::Done => "4",
            }
            .to_string()
        });
    sort::apply(&mut runs, sort::mode(SORT_RUNS, &SORT_RUNS_MODES), &keys);
    let current = st(|s| s.run.as_ref().map(|r| r.id.clone()));
    if runs.is_empty() {
        ui::add_xml(list, r#"<Label Class="dim" Wrap="true" Text="No runs yet. Preview a setup and click Run live over SSH."/>"#);
    }
    for r in runs {
        let (ok, failed, skipped, pending) = r.counts();
        let (label, kind) = match r.status {
            RunStatus::Done => ("done", "good"),
            RunStatus::Failed => ("failed", "bad"),
            _ => ("paused", "warn"),
        };
        let resume = if r.status != RunStatus::Done { format!(r#"<Button Text="&#xf04b; Resume" Style="Primary" OnClicked="vps.resume:{}"/>"#, esc(&r.id)) } else { String::new() };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card{sel}" Padding="10"><VBox Spacing="4"><WrapBox Spacing="8"><Label Text="{title}" TextSize="14" Slot.VAlign="Center"/><Label Text="{label}" Color="{color}" Slot.VAlign="Center"/></WrapBox><Label Class="dim" Wrap="true" Text="{info}"/><WrapBox Spacing="6">{resume}<Button Text="Open" OnClicked="vps.open-run:{id}"/><Button Text="Report" Style="Flat" OnClicked="vps.report:{id}"/><Button Text="Delete" Style="Flat" Class="danger" OnClicked="vps.delete-run:{id}"/></WrapBox></VBox></Border>"#,
                sel = if current.as_deref() == Some(r.id.as_str()) { " selected" } else { "" },
                title = esc(&r.title),
                color = tone(kind),
                info = esc(&format!("{} · {} · {} · {ok} done, {failed} failed, {skipped} skipped, {pending} to go", r.created_at, r.target.label(), r.distro)),
                id = esc(&r.id),
            ),
        );
    }
}

fn open_run(id: &str, resume: bool) {
    if st(|s| s.busy) {
        return toast_error("A step is running.");
    }
    let Some(r) = all_runs().into_iter().find(|r| r.id == id) else { return };
    let same = st(|s| s.run.as_ref().is_some_and(|x| x.id == r.id));
    if !same {
        if let Some(old) = st(|s| s.session.take()) {
            old.stop();
        }
        if let Some(t) = st(|s| s.term.clone()) {
            t.attach(None);
        }
        st(|s| {
            s.run = Some(r);
            s.open_step = None;
        });
    }
    set_page(2);
    if resume {
        run_action("continue");
    }
}

fn render_report() {
    let id = st(|s| s.report_id.clone()).or_else(|| st(|s| s.run.as_ref().map(|r| r.id.clone())));
    let run = id.and_then(|id| all_runs().into_iter().find(|r| r.id == id));
    let creds = w("vps.rp.creds");
    ui::clear(creds);
    let Some(r) = run else {
        ui::set_text(w("vps.rp.md"), "No report yet: it is made by a run.");
        return;
    };
    ui::set_text(w("vps.rp.md"), &report::markdown(&r));
    let revealed = st(|s| s.revealed.clone());
    let mut rows = String::from(r#"<Label Text="Credentials" TextSize="15"/>"#);
    if r.secrets.is_empty() {
        rows.push_str(r#"<Label Class="dim" Text="No passwords in this run."/>"#);
    }
    for (k, enc) in &r.secrets {
        let shown = revealed.contains(&format!("{}:{k}", r.id));
        let value = if shown { crate::secrets::unprotect(enc).unwrap_or_else(|e| e) } else { template::MASK.to_string() };
        rows.push_str(&format!(
            r#"<WrapBox Spacing="8"><Label Text="{}" MinWidth="200" Slot.VAlign="Center"/><Label Class="mono" Selectable="true" Text="{}" Slot.VAlign="Center"/><Button Text="{}" Style="Flat" OnClicked="vps.reveal:{k}"/><Button Text="Copy" Style="Flat" OnClicked="vps.copy-secret:{k}"/></WrapBox>"#,
            esc(r.secret_labels.get(k).unwrap_or(k)),
            esc(&value),
            if shown { "Hide" } else { "Reveal" },
        ));
    }
    ui::add_xml(creds, &format!(r#"<VBox Spacing="6">{rows}</VBox>"#));
    st(|s| s.report_id = Some(r.id.clone()));
}

fn report_run() -> Option<Run> {
    let id = st(|s| s.report_id.clone())?;
    all_runs().into_iter().find(|r| r.id == id)
}

// ---------- templates ----------

fn render_templates() {
    let list = w("vps.tpl.list");
    ui::clear(list);
    // (no creation date: "Newest added" is the order they were saved in, the built-in ones first)
    let mut all = templates();
    let keys = sort::Keys::new(|t: &Template| t.name.clone()).used(|t: &Template| sort::time_of(&json!(t.updated_at))).kind(|t: &Template| if t.builtin { "1".into() } else { "0".into() });
    sort::apply(&mut all, sort::mode(SORT_TPL, &SORT_TPL_MODES), &keys);
    for t in all {
        let id = esc(&t.id);
        let actions = if t.builtin {
            format!(r#"<Button Text="&#xf0c5; Duplicate and edit" OnClicked="vps.tpl.dup:{id}"/><Button Text="Export JSON" Style="Flat" OnClicked="vps.tpl.export:{id}"/>"#)
        } else {
            format!(r#"<Button Text="&#xf040; Edit" Style="Primary" OnClicked="vps.tpl.edit:{id}"/><Button Text="Duplicate" Style="Flat" OnClicked="vps.tpl.dup:{id}"/><Button Text="Export JSON" Style="Flat" OnClicked="vps.tpl.export:{id}"/><Button Text="Delete" Style="Flat" Class="danger" OnClicked="vps.tpl.delete:{id}"/>"#)
        };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10"><VBox Spacing="4"><WrapBox Spacing="8"><Label Text="{}" TextSize="14" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Slot.VAlign="Center"/></WrapBox><Label Class="muted" Wrap="true" Text="{}"/><WrapBox Spacing="6">{actions}</WrapBox></VBox></Border>"#,
                esc(&t.name),
                esc(&format!("{} · {} steps · {} variables", if t.builtin { "built-in" } else { "custom" }, t.steps.len(), t.vars.len())),
                esc(&t.description),
            ),
        );
    }
}

fn save_template(t: &Template) {
    let mut t = t.clone();
    t.builtin = false;
    t.updated_at = now();
    let v = serde_json::to_value(&t).unwrap_or(Value::Null);
    app::with(|a| a.store.put(TEMPLATES, &t.id, &v));
}

fn duplicate(id: &str) {
    let all = templates();
    let Some(t) = all.iter().find(|t| t.id == id).cloned() else { return };
    let names: Vec<String> = all.into_iter().map(|t| t.name).collect();
    let mut copy = t.clone();
    copy.id = format!("custom-{}", runner::nonce());
    copy.builtin = false;
    copy.based_on = if t.builtin { t.id.clone() } else { t.based_on.clone() };
    let mut n = format!("{} (copy)", t.name);
    let mut i = 2;
    while names.contains(&n) {
        n = format!("{} (copy {i})", t.name);
        i += 1;
    }
    copy.name = n;
    save_template(&copy);
    toast(&format!("{} added", copy.name));
    st(|s| s.editing = Some(copy));
    set_page(6);
    render_template_choices();
}

fn import(text: &str) {
    match template::from_json(text) {
        Err(e) => toast_error(&e),
        Ok(list) => {
            let taken: Vec<String> = templates().into_iter().map(|t| t.id).collect();
            for mut t in list.clone() {
                if t.id.is_empty() || taken.contains(&t.id) {
                    t.id = format!("custom-{}", runner::nonce());
                }
                save_template(&t);
            }
            toast(&format!("{} template(s) imported", list.len()));
            render_templates();
            render_template_choices();
        }
    }
}

fn export_template(id: &str) {
    let Some(t) = templates().into_iter().find(|t| t.id == id) else { return };
    let json = template::to_json(&t);
    let Some((how, _)) = dialogs::ask("Export template", &format!("\"{}\" as JSON (templates hold no passwords).", t.name), None, &[("Save to a file...", "save", "Primary"), ("Copy", "copy", "")]) else { return };
    if how == "copy" {
        ui::clipboard_set(&json);
        return toast("Template copied");
    }
    let name = format!("{}.vps-template.json", t.name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>());
    if let Some(p) = dialogs::save_file("Export template", &crate::store::home().to_string_lossy(), &name) {
        match crate::os::fs::write(&p, json) {
            Ok(()) => toast(&format!("Saved {p}")),
            Err(e) => toast_error(&e.to_string()),
        }
    }
}

// ---------- the template editor ----------

fn render_editor() {
    let Some(t) = st(|s| s.editing.clone()) else { return };
    ui::set_input_text(w("vps.ed.name"), &t.name);
    ui::set_input_text(w("vps.ed.desc"), &t.description);
    unsafe { Rtext_editor_set_text(w("vps.ed.vars"), cstr(&template::vars_to_text(&t.vars)).as_ptr()) };
    let derived = template::DERIVED.iter().map(|(k, d)| format!("{{{{{k}}}}} ({d})")).collect::<Vec<_>>().join(", ");
    ui::set_text(w("vps.ed.derived"), &format!("Neximus fills in: {derived}. A lines variable repeats a step (for each) with its fields as variables; a file variable gives {{{{name_b64}}}}. Secrets are filled in only in the script sent to the server; in an exported script they are shell variables, so write them inside double quotes or unquoted heredocs."));
    ui::set_text(w("vps.ed.error"), "");
    render_editor_steps();
}

fn render_editor_steps() {
    let Some(t) = st(|s| s.editing.clone()) else { return };
    let list = w("vps.ed.steps");
    ui::clear(list);
    if t.steps.is_empty() {
        ui::add_xml(list, r#"<Label Class="dim" Text="No steps yet: add one."/>"#);
    }
    let n = t.steps.len();
    for (i, s) in t.steps.iter().enumerate() {
        let fams: Vec<&str> = FAMILIES.iter().filter(|f| !s.cmd.get(**f).trim().is_empty()).map(|f| f.short()).collect();
        let kind = match s.kind {
            StepKind::Shell => "commands",
            StepKind::TestLogin => "login test",
            StepKind::Lockdown => "lock-down",
        };
        let info = format!(
            "order {} · {kind} · {}{}{}",
            s.order,
            if fams.is_empty() { "no commands".to_string() } else { fams.join(", ") },
            if s.when.is_empty() { String::new() } else { format!(" · when {}", s.when) },
            if s.foreach.is_empty() { String::new() } else { format!(" · for each line of {}", s.foreach) }
        );
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="8"><WrapBox Spacing="6"><VBox Spacing="2" MinWidth="240"><Label Text="{}" Wrap="true"/><Label Class="muted" Wrap="true" Text="{}"/></VBox><Button Text="&#xf062;" Style="Flat" Enabled="{}" Tooltip="Move up" OnClicked="vps.ed.up:{i}"/><Button Text="&#xf063;" Style="Flat" Enabled="{}" Tooltip="Move down" OnClicked="vps.ed.down:{i}"/><Button Text="&#xf040; Edit" OnClicked="vps.ed.edit:{i}"/><Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Remove" OnClicked="vps.ed.del:{i}"/></WrapBox></Border>"#,
                esc(&format!("{}. {}", i + 1, s.name)),
                esc(&info),
                i > 0,
                i + 1 < n,
            ),
        );
    }
}

/// The name, description and variables of the editor into the template being edited.
fn sync_editor() -> Result<(), String> {
    let name = ui::input_text(w("vps.ed.name")).trim().to_string();
    let desc = ui::input_text(w("vps.ed.desc")).trim().to_string();
    let vars_text = ui::editor_text(w("vps.ed.vars"));
    let old = st(|s| s.editing.as_ref().map(|t| t.vars.clone())).unwrap_or_default();
    let vars = template::vars_from_text(&vars_text, &old);
    st(|s| {
        if let Some(t) = s.editing.as_mut() {
            t.name = name;
            t.description = desc;
            if let Ok(v) = &vars {
                t.vars = v.clone();
            }
        }
    });
    vars.map(|_| ())
}

fn editor_action(action: &str, arg: &str) {
    let synced = sync_editor();
    let i: usize = arg.parse().unwrap_or(usize::MAX);
    match action {
        "up" | "down" => st(|s| {
            if let Some(t) = s.editing.as_mut() {
                let j = if action == "up" { i.wrapping_sub(1) } else { i + 1 };
                if i < t.steps.len() && j < t.steps.len() {
                    t.steps.swap(i, j);
                    let (a, b) = (t.steps[i].order, t.steps[j].order);
                    t.steps[i].order = b;
                    t.steps[j].order = a;
                }
            }
        }),
        "del" => {
            if ui::confirm(app::window(), "Remove the step?", "It is removed from this template when you save.") {
                st(|s| {
                    if let Some(t) = s.editing.as_mut() {
                        if i < t.steps.len() {
                            t.steps.remove(i);
                        }
                    }
                });
            }
        }
        "add" | "edit" => {
            let Some(t) = st(|s| s.editing.clone()) else { return };
            let step = if action == "add" {
                template::Step { id: format!("step-{}", t.steps.len() + 1), name: "New step".into(), order: t.steps.iter().map(|s| s.order).max().unwrap_or(0) + 1, ..Default::default() }
            } else {
                match t.steps.get(i) {
                    Some(s) => s.clone(),
                    None => return,
                }
            };
            let others: Vec<String> = t.steps.iter().enumerate().filter(|(j, _)| action == "add" || *j != i).map(|(_, s)| s.id.clone()).collect();
            if let Some(new) = editor::edit_step(step, &t.vars, &others, false) {
                st(|s| {
                    if let Some(t) = s.editing.as_mut() {
                        if action == "add" {
                            t.steps.push(new);
                        } else if i < t.steps.len() {
                            t.steps[i] = new;
                        }
                    }
                });
            }
        }
        "save" => {
            if let Err(e) = synced {
                return ui::set_text(w("vps.ed.error"), &e);
            }
            let Some(t) = st(|s| s.editing.clone()) else { return };
            if t.name.is_empty() {
                return ui::set_text(w("vps.ed.error"), "The template needs a name.");
            }
            if let Err(e) = template::validate(&t) {
                return ui::set_text(w("vps.ed.error"), &e);
            }
            let und = t.undeclared();
            save_template(&t);
            let note = if und.is_empty() { String::new() } else { format!("Saved. Its commands use variables it does not declare: {} (another chosen template must have them).", und.join(", ")) };
            ui::set_text(w("vps.ed.error"), &note);
            toast(&format!("{} saved", t.name));
            return;
        }
        _ => {}
    }
    render_editor_steps();
}

// ---------- wiring ----------

fn build(host: Rid) {
    let dir = crate::ui_dir();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&dir.join("vps.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let term = TermView::new(w("vps.term"));
    st(|s| {
        s.term = Some(term);
        s.built = true;
        s.chosen = vec!["hardening".into()];
    });
    dialogs::on_combo(w("vps.target"), |i| {
        st(|s| s.target_sel = i.max(0));
        sync_target();
    });
    dialogs::on_combo(w("vps.family"), |_| render_distro());
    for n in ["vps.nh.host", "vps.nh.port", "vps.nh.user"] {
        ui::on_text_changed(w(n), |_| render_distro());
    }
    add_sort_dropdowns();
    rt::on_arg("vps.page", |p, _| set_page(p.parse().unwrap_or(0)));
    rt::on("vps.detect", detect);
    rt::on("vps.nh.browse", || {
        if let Some(p) = dialogs::open_file("Private key file", &server::ssh_dir().to_string_lossy(), true) {
            ui::set_input_text(w("vps.nh.key"), &p);
        }
    });
    rt::on_arg("vps.file", |k, _| {
        if let Some(p) = dialogs::open_file("A file to send", &crate::store::home().to_string_lossy(), false) {
            ui::set_input_text(w(&format!("vps.v.{k}")), &p);
            form_changed();
        }
    });
    rt::on("vps.preview", preview);
    rt::on("vps.export-menu", export_menu);
    rt::on_arg("vps.export", |k, _| export_as(k));
    rt::on("vps.run", start_run);
    for a in ["pause", "continue", "retry", "skip", "stop", "reconnect", "sudo", "report"] {
        rt::on(&format!("vps.run.{a}"), move || run_action(a));
    }
    rt::on_arg("vps.step", |i, _| {
        let i: usize = i.parse().unwrap_or(0);
        st(|s| s.open_step = if s.open_step == Some(i) { None } else { Some(i) });
        render_run();
    });
    rt::on_arg("vps.rollback", |i, _| rollback(i.parse().unwrap_or(usize::MAX)));
    rt::on_arg("vps.copy-rollback", |i, _| {
        let i = i.parse::<usize>().unwrap_or(usize::MAX);
        if let Some(t) = st(|s| s.run.as_ref().and_then(|r| r.steps.get(i).map(|x| x.step.rollback.clone()))) {
            ui::clipboard_set(&t);
            toast("Rollback command copied");
        }
    });
    rt::on_arg("vps.resume", |id, _| open_run(id, true));
    rt::on_arg("vps.open-run", |id, _| open_run(id, false));
    rt::on_arg("vps.report", |id, _| {
        st(|s| s.report_id = Some(id.to_string()));
        set_page(3);
    });
    rt::on_arg("vps.delete-run", |id, _| {
        if st(|s| s.busy && s.run.as_ref().is_some_and(|r| r.id == id)) {
            return toast_error("A step of this run is running.");
        }
        if ui::confirm(app::window(), "Delete the run?", "Its report and its stored passwords are deleted. The server is not changed.") {
            app::with(|a| a.store.delete(RUNS, id));
            st(|s| {
                if s.run.as_ref().is_some_and(|r| r.id == id) {
                    s.run = None;
                }
            });
            render_runs();
        }
    });
    rt::on_arg("vps.reveal", |k, _| {
        let Some(id) = st(|s| s.report_id.clone()) else { return };
        let key = format!("{id}:{k}");
        st(|s| {
            if !s.revealed.remove(&key) {
                s.revealed.insert(key);
            }
        });
        render_report();
    });
    rt::on_arg("vps.copy-secret", |k, _| {
        let Some(r) = report_run() else { return };
        match r.secrets.get(k).map(|e| crate::secrets::unprotect(e)) {
            Some(Ok(p)) => {
                ui::clipboard_set(&p);
                toast("Copied");
            }
            Some(Err(e)) => toast_error(&e),
            None => {}
        }
    });
    rt::on("vps.report.copy", || {
        if let Some(r) = report_run() {
            ui::clipboard_set(&report::markdown(&r));
            toast("Report copied (passwords are not in it)");
        }
    });
    rt::on("vps.report.save", || {
        let Some(r) = report_run() else { return };
        let name = format!("vps-report-{}.md", r.target.host.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.', "-"));
        if let Some(p) = dialogs::save_file("Export the report", &crate::store::home().to_string_lossy(), &name) {
            match write_private(&p, &report::markdown(&r), false) {
                Ok(()) => toast(&format!("Saved {p}")),
                Err(e) => toast_error(&e),
            }
        }
    });
    rt::on_arg("vps.tpl.dup", |id, _| duplicate(id));
    rt::on_arg("vps.tpl.edit", |id, _| {
        if let Some(t) = templates().into_iter().find(|t| t.id == id && !t.builtin) {
            st(|s| s.editing = Some(t));
            set_page(6);
        }
    });
    rt::on_arg("vps.tpl.export", |id, _| export_template(id));
    rt::on_arg("vps.tpl.delete", |id, _| {
        if ui::confirm(app::window(), "Delete the template?", "Runs made with it keep their steps.") {
            app::with(|a| a.store.delete(TEMPLATES, id));
            st(|s| s.chosen.retain(|x| x != id));
            render_templates();
            render_template_choices();
            render_form();
        }
    });
    rt::on("vps.tpl.import", || {
        if let Some(p) = dialogs::open_file("Import a template (JSON)", &crate::store::home().to_string_lossy(), false) {
            match crate::os::fs::read_to_string(&p) {
                Ok(t) => import(&t),
                Err(e) => toast_error(&e.to_string()),
            }
        }
    });
    rt::on("vps.tpl.paste", || import(&ui::clipboard_get()));
    for a in ["up", "down", "edit", "del"] {
        rt::on_arg(&format!("vps.ed.{a}"), move |i, _| editor_action(a, i));
    }
    rt::on("vps.ed.add", || editor_action("add", ""));
    rt::on("vps.ed.save", || {
        editor_action("save", "");
        render_template_choices();
        render_form();
    });
    fill_targets(None);
    render_template_choices();
    render_form();
    render_run();
}

/// Builds the tab into `host` the first time; refreshes it after.
pub fn show(host: Rid) {
    if !st(|s| s.built) {
        build(host);
    }
    st(|s| s.narrow = None);
    let page = st(|s| s.page);
    set_page(page);
    tick();
    if let Some(t) = st(|s| s.term.clone()) {
        t.repaint();
    }
}

/// Picks a saved server as the target (the "Setup VPS" button of a server card).
pub fn select_server(id: &str) {
    if !st(|s| s.built) {
        return;
    }
    fill_targets(Some(id));
    set_page(0);
}

/// Twice a second while the tab shows: stacks the run page on a narrow window.
pub fn tick() {
    if !st(|s| s.built) {
        return;
    }
    let narrow = dialogs::window_width() < 1100.0;
    if st(|s| s.narrow != Some(narrow)) {
        st(|s| s.narrow = Some(narrow));
        ui::set_attr(w("vps.run.split"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
    }
}

/// `NEXIMUS_VPS_SELFTEST=1`: shows the tab with every built-in template and sample values, opens the preview, builds
/// the other pages and the step dialog once (it never connects anywhere and saves nothing), and prints a summary.
pub fn selftest() {
    st(|s| {
        s.chosen = builtin::all().into_iter().map(|t| t.id).collect();
        let v = |k: &str, x: &str| (k.to_string(), x.to_string());
        s.values.extend([
            v("pubkey", "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl selftest"),
            v("ssh_port", "2222"),
            v("sites", "example.com php\napi.example.com node"),
            v("le_email", "ops@example.com"),
            v("sql_db", "postgresql"),
        ]);
    });
    dialogs::set_combo_items(w("vps.target"), &["New host (IP, user, password or key)...".to_string()], 0);
    st(|s| {
        s.servers.clear();
        s.target_sel = 0;
    });
    sync_target();
    ui::set_input_text(w("vps.nh.host"), "203.0.113.7");
    unsafe { Rcombo_box_set_selected(w("vps.family"), 1) };
    render_template_choices();
    render_form();
    preview();
    let steps = st(|s| s.plan.as_ref().map(|p| p.steps.len()).unwrap_or(0));
    for p in [2, 3, 4, 5] {
        st(|s| s.page = p);
        unsafe { Rswitcher_set_index(w("vps.pages"), p) };
        match p {
            2 => render_run(),
            3 => render_report(),
            4 => render_templates(),
            _ => render_runs(),
        }
    }
    if let Some(t) = templates().into_iter().next() {
        st(|s| s.editing = Some(t.clone()));
        render_editor();
        let _ = editor::edit_step(t.steps[0].clone(), &t.vars, &[], true);
    }
    let plans: Vec<(Family, Plan)> = FAMILIES.iter().filter_map(|f| make_plan(*f).ok().map(|p| (*f, p))).collect();
    let meta = export::Meta { title: "selftest".into(), generated_at: now(), host: "203.0.113.7".into(), port: 22, user: "root".into(), secret_labels: BTreeMap::new() };
    let script = export::bash(&plans, &meta, None);
    let errors = make_plan(Family::Debian).err().map(|e| e.join("; ")).unwrap_or_default();
    st(|s| s.page = 1);
    unsafe { Rswitcher_set_index(w("vps.pages"), 1) };
    println!("vps selftest: {} templates, preview of {steps} steps, {} families planned, bash export {} lines{}", templates().len(), plans.len(), script.lines().count(), if errors.is_empty() { String::new() } else { format!(", errors: {errors}") });
}
