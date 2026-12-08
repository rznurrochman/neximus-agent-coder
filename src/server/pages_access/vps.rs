//! The VPS setup page (the "Setup VPS" tab of the desktop SSH menu): a target (a saved server or a new host),
//! templates and their options, a dry run of every command (secrets masked), an export (bash, cloud-init, Ansible)
//! as a download, and the live run: each step's script is sent over SSH and started in a terminal (shown in the
//! page through /ws/vps/term) where sudo can be answered, with checks that skip what is done, a login test before
//! the SSH lock-down, pause / retry / skip / rollback, the runs kept in "vps_runs" and their reports.
//!
//! The logic is src/vps (crate::views::ssh::vps::setup); the steps of a run, which the desktop panel drives from its
//! timers, are driven here by worker threads (one step at a time), the page polls GET /api/vps/run.
use super::{blocking, download, flag, host_key_fail, no_store, ok, s, ui_sync, R};
use crate::app;
use crate::remote::{self, server, ssh::ConnectError};
use crate::server::{on_ui, ApiError};
use crate::term::{Launch, Session};
use crate::views::ssh::vps::setup::distro::{Family, FAMILIES};
use crate::views::ssh::vps::setup::plan::{self, Context, Plan};
use crate::views::ssh::vps::setup::runner::{self, Detected, NewLogin, Run, RunStatus, RunStep, Status, Target};
use crate::views::ssh::vps::setup::template::{self, StepKind, Template, VarKind};
use crate::views::ssh::vps::setup::{export, panel, report, RUNS, TEMPLATES};
use axum::extract::{Path, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub fn routes() -> Router {
    Router::new()
        .route("/api/vps/targets", get(targets))
        .route("/api/vps/templates", get(list_templates).post(save_template))
        .route("/api/vps/templates/import", post(import_templates))
        .route("/api/vps/templates/{id}", delete(delete_template))
        .route("/api/vps/templates/{id}/duplicate", post(duplicate_template))
        .route("/api/vps/templates/{id}/export", get(export_template))
        .route("/api/vps/detect", post(detect))
        .route("/api/vps/form", post(form))
        .route("/api/vps/preview", post(preview))
        .route("/api/vps/export", post(export_plan))
        .route("/api/vps/run", get(run_state).post(start_run))
        .route("/api/vps/run/action", post(run_action))
        .route("/api/vps/run/sudo", post(run_sudo))
        .route("/ws/vps/term", get(run_term))
        .route("/api/vps/runs", get(list_runs))
        .route("/api/vps/runs/{id}", delete(delete_run))
        .route("/api/vps/runs/{id}/open", post(open_run))
        .route("/api/vps/runs/{id}/report", get(run_report))
        .route("/api/vps/runs/{id}/secret", post(run_secret))
}

fn now() -> String {
    crate::agents::chrono_now()
}

fn bad_list(errs: Vec<String>) -> ApiError {
    ApiError::bad(errs.join("\n"))
}

// ---------- the target ----------

fn ssh_servers() -> Vec<Value> {
    remote::servers().into_iter().filter(server::is_ssh).collect()
}

async fn targets() -> R {
    let v = on_ui(|| ssh_servers().iter().map(|s| json!({ "id": server::id(s), "name": server::name(s), "target": server::target(s) })).collect::<Vec<_>>()).await?;
    ok(json!({ "servers": v }))
}

fn detected() -> &'static Mutex<HashMap<String, Detected>> {
    static D: OnceLock<Mutex<HashMap<String, Detected>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(HashMap::new()))
}

fn target_key(t: &Target) -> String {
    if t.server_id.is_empty() {
        format!("new|{}|{}|{}", t.host, t.port, t.user)
    } else {
        format!("srv|{}|{}|{}", t.server_id, t.port, t.user)
    }
}

/// The target of the form (app's thread): a saved server ({serverId}) or a new host ({host, port, user, password,
/// identityFile}), as the desktop panel reads it.
fn target_of(b: &Value) -> Result<Target, String> {
    let t = &b["target"];
    let sid = s(t, "serverId");
    if !sid.is_empty() {
        let srv = ssh_servers().into_iter().find(|v| server::id(v) == sid).ok_or("Server not found.")?;
        let tt = server::target_of(&srv).ok();
        return Ok(Target {
            server_id: server::id(&srv),
            name: server::name(&srv),
            host: server::s(&srv, "host").to_string(),
            port: server::port(&srv).or(tt.as_ref().map(|t| t.port)).unwrap_or(22),
            user: tt.map(|t| t.username).unwrap_or_else(|| server::s(&srv, "username").to_string()),
            identity_file: server::s(&srv, "identityFile").to_string(),
            password_enc: server::s(&srv, "passwordEnc").to_string(),
            known_host_key: server::s(&srv, "knownHostKey").to_string(),
        });
    }
    let host = s(t, "host").trim().to_string();
    if host.is_empty() {
        return Err("Type the host of the new server (or pick a saved one).".into());
    }
    let port = match &t["port"] {
        Value::Number(n) => n.to_string(),
        Value::String(x) => x.clone(),
        _ => String::new(),
    };
    let check = server::normalize(&json!({ "host": host, "port": port, "username": s(t, "user"), "identityFile": s(t, "identityFile") }), None)?;
    let password = s(t, "password").to_string();
    let user = if server::s(&check, "username").is_empty() { "root".to_string() } else { server::s(&check, "username").to_string() };
    let port = server::port(&check).unwrap_or(22);
    let mut t = Target { server_id: String::new(), name: host.clone(), host, port, user, identity_file: server::s(&check, "identityFile").to_string(), password_enc: String::new(), known_host_key: String::new() };
    t.known_host_key = detected().lock().get(&target_key(&t)).map(|d| d.fingerprint.clone()).unwrap_or_default();
    if !password.is_empty() {
        t.password_enc = crate::secrets::protect(&password)?;
    }
    Ok(t)
}

fn detection_json(d: &Detected) -> Value {
    json!({
        "os": d.os.label(), "family": d.family.as_ref().ok().map(|f| f.key()), "familyLabel": d.family.as_ref().ok().map(|f| f.label()),
        "familyShort": d.family.as_ref().ok().map(|f| f.short()), "error": d.family.as_ref().err(), "user": d.user, "sudo": d.sudo, "fingerprint": d.fingerprint,
    })
}

async fn detect(Json(b): Json<Value>) -> R {
    let trust = b.get("trustHostKey").and_then(Value::as_str).map(String::from);
    let t = on_ui(move || target_of(&b)).await?.map_err(ApiError::bad)?;
    let t2 = t.clone();
    match blocking(move || runner::detect(&t2, trust)).await? {
        Ok(d) => {
            if !t.server_id.is_empty() && t.known_host_key != d.fingerprint && !d.fingerprint.is_empty() {
                let (id, fp) = (t.server_id.clone(), d.fingerprint.clone());
                on_ui(move || remote::ssh::remember_host_key(&id, &fp)).await?;
            }
            let mut v = detection_json(&d);
            if d.user != "root" && !d.sudo {
                v["warning"] = json!(format!("{} is not root and the server has no sudo: the steps cannot run.", d.user));
            }
            let mut key_t = t.clone();
            key_t.known_host_key = d.fingerprint.clone();
            detected().lock().insert(target_key(&key_t), d);
            ok(v)
        }
        Err(ConnectError::HostKey(k)) => host_key_fail(&k),
        Err(e) => Err(ApiError(StatusCode::BAD_GATEWAY, e.to_string())),
    }
}

fn current_detection(t: &Target) -> Option<Detected> {
    detected().lock().get(&target_key(t)).cloned()
}

// ---------- templates ----------

fn ids_of(b: &Value) -> Vec<String> {
    b["templates"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// The chosen templates, in the order of the list (built-in first), as the desktop panel takes them.
fn chosen(ids: &[String]) -> Vec<Template> {
    panel::templates().into_iter().filter(|t| ids.contains(&t.id)).collect()
}

fn template_json(t: &Template) -> Value {
    let mut v = serde_json::to_value(t).unwrap_or(Value::Null);
    v["varsText"] = json!(template::vars_to_text(&t.vars));
    v["undeclared"] = json!(t.undeclared());
    v
}

async fn list_templates() -> R {
    let v = on_ui(|| panel::templates().iter().map(template_json).collect::<Vec<_>>()).await?;
    ok(json!({
        "templates": v,
        "derived": template::DERIVED.iter().map(|(k, d)| json!({ "key": k, "about": d })).collect::<Vec<_>>(),
        "varKinds": template::VAR_KINDS.iter().map(|k| k.0).collect::<Vec<_>>(),
        "stepKinds": template::STEP_KINDS.iter().map(|k| k.0).collect::<Vec<_>>(),
        "families": FAMILIES.iter().map(|f| json!({ "key": f.key(), "label": f.label(), "short": f.short() })).collect::<Vec<_>>(),
    }))
}

fn put_template(t: &Template) {
    let mut t = t.clone();
    t.builtin = false;
    t.updated_at = now();
    let v = serde_json::to_value(&t).unwrap_or(Value::Null);
    app::with(|a| a.store.put(TEMPLATES, &t.id, &v));
}

/// Saves a custom template from the editor: its fields, the variables as text (one per line, as the desktop
/// editor writes them) and its steps.
async fn save_template(Json(b): Json<Value>) -> R {
    let mut t: Template = serde_json::from_value(b["template"].clone()).map_err(|e| ApiError::bad(format!("The template could not be read: {e}")))?;
    let vars_text = b.get("varsText").and_then(Value::as_str).map(String::from);
    let v = on_ui(move || -> Result<Value, String> {
        if t.id.is_empty() {
            t.id = format!("custom-{}", runner::nonce());
        }
        if panel::templates().iter().any(|x| x.id == t.id && x.builtin) {
            return Err("A built-in template cannot be changed: duplicate it first.".into());
        }
        if let Some(text) = vars_text {
            t.vars = template::vars_from_text(&text, &t.vars)?;
        }
        t.name = t.name.trim().to_string();
        if t.name.is_empty() {
            return Err("The template needs a name.".into());
        }
        template::validate(&t)?;
        put_template(&t);
        let mut v = template_json(&t);
        let und = t.undeclared();
        if !und.is_empty() {
            v["note"] = json!(format!("Saved. Its commands use variables it does not declare: {} (another chosen template must have them).", und.join(", ")));
        }
        Ok(v)
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(v)
}

async fn delete_template(Path(id): Path<String>) -> R {
    on_ui(move || app::with(|a| a.store.delete(TEMPLATES, &id))).await?;
    ok(json!({ "ok": true }))
}

async fn duplicate_template(Path(id): Path<String>) -> R {
    let v = on_ui(move || -> Result<Value, String> {
        let all = panel::templates();
        let t = all.iter().find(|t| t.id == id).cloned().ok_or("Template not found.")?;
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
        put_template(&copy);
        Ok(template_json(&copy))
    })
    .await?
    .map_err(ApiError::not_found)?;
    ok(v)
}

async fn export_template(Path(id): Path<String>) -> R {
    let t = on_ui(move || panel::templates().into_iter().find(|t| t.id == id)).await?.ok_or_else(|| ApiError::not_found("Template not found."))?;
    let name = format!("{}.vps-template.json", t.name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>());
    download(&name, "application/json", template::to_json(&t).into_bytes())
}

async fn import_templates(Json(b): Json<Value>) -> R {
    let text = s(&b, "text").to_string();
    let n = on_ui(move || -> Result<usize, String> {
        let list = template::from_json(&text)?;
        let taken: Vec<String> = panel::templates().into_iter().map(|t| t.id).collect();
        for mut t in list.clone() {
            if t.id.is_empty() || taken.contains(&t.id) {
                t.id = format!("custom-{}", runner::nonce());
            }
            put_template(&t);
        }
        Ok(list.len())
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(json!({ "imported": n }))
}

// ---------- the form and the plan ----------

/// The options of the chosen templates (a variable shared by two shows once), which of them show for the values
/// typed (their `when`), and the public keys of this machine for a key option.
async fn form(Json(b): Json<Value>) -> R {
    let ids = ids_of(&b);
    let given: BTreeMap<String, String> = values_of(&b);
    let v = on_ui(move || {
        let ts = chosen(&ids);
        let vars = plan::merged_vars(&ts);
        let names: HashMap<String, String> = ts.iter().map(|t| (t.id.clone(), t.name.clone())).collect();
        let mut values = given.clone();
        for (_, v) in &vars {
            values.entry(v.key.clone()).or_insert_with(|| v.default.clone());
        }
        plan::derive(&mut values, &vars, &Context::default(), None);
        let visible: serde_json::Map<String, Value> = vars.iter().map(|(_, v)| (v.key.clone(), json!(v.when.is_empty() || template::eval_when(&v.when, &values)))).collect();
        let list: Vec<Value> = vars.iter().map(|(tid, v)| json!({ "template": tid, "templateName": names.get(tid), "var": v })).collect();
        (list, visible, ts.iter().map(|t| json!({ "id": t.id, "name": t.name })).collect::<Vec<_>>())
    })
    .await?;
    let keys = blocking(|| remote::keys::list(&[]).unwrap_or_default().into_iter().filter_map(|k| k.public_key.clone().map(|p| json!({ "name": k.name, "label": k.label, "comment": k.comment, "publicKey": p }))).collect::<Vec<_>>()).await?;
    ok(json!({ "vars": v.0, "visible": v.1, "templates": v.2, "keys": keys }))
}

fn values_of(b: &Value) -> BTreeMap<String, String> {
    b["values"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| if v.is_boolean() { v.to_string() } else { v.as_str().unwrap_or("").to_string() }))).collect()).unwrap_or_default()
}

fn secrets_of(b: &Value) -> BTreeMap<String, String> {
    b["secrets"].as_object().map(|o| o.iter().filter_map(|(k, v)| v.as_str().filter(|x| !x.is_empty()).map(|x| (k.clone(), x.to_string()))).collect()).unwrap_or_default()
}

/// The values of the form, with the content of the file options (base64, files of this machine), for a plan.
fn given_values(ts: &[Template], mut values: BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    for (_, v) in plan::merged_vars(ts).iter().filter(|(_, v)| v.kind == VarKind::File) {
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

/// What a plan needs, read from the page's form on the app's thread.
struct Form {
    templates: Vec<Template>,
    values: BTreeMap<String, String>,
    secrets: BTreeMap<String, String>,
    target: Result<Target, String>,
    family_pick: Option<Family>,
}

fn read_form(b: &Value) -> Form {
    let templates = chosen(&ids_of(b));
    let family_pick = FAMILIES.iter().copied().find(|f| f.key() == s(b, "family"));
    Form { templates, values: values_of(b), secrets: secrets_of(b), target: target_of(b), family_pick }
}

impl Form {
    fn detection(&self) -> Option<Detected> {
        self.target.as_ref().ok().and_then(current_detection)
    }
    /// The family the commands are for: the one picked, else the detected one.
    fn family(&self) -> Result<Family, String> {
        if let Some(f) = self.family_pick {
            return Ok(f);
        }
        match self.detection() {
            Some(d) => d.family,
            None => Err("Detect the distro first (or pick its family for an export).".into()),
        }
    }
    fn context(&self) -> Context {
        match &self.target {
            Ok(t) => Context { host: t.host.clone(), current_port: t.port, login_user: self.detection().map(|d| d.user).unwrap_or(t.user.clone()) },
            Err(_) => Context { host: String::new(), current_port: 22, login_user: "root".into() },
        }
    }
    fn plan(&self, family: Family) -> Result<Plan, Vec<String>> {
        if self.templates.is_empty() {
            return Err(vec!["Pick at least one template.".into()]);
        }
        let given = given_values(&self.templates, self.values.clone()).map_err(|e| vec![e])?;
        let mut errs = Vec::new();
        for (_, v) in plan::merged_vars(&self.templates).iter().filter(|(_, v)| v.kind == VarKind::Secret) {
            if let Some(x) = self.secrets.get(&v.key) {
                if let Err(e) = plan::check_value(v, x) {
                    errs.push(e);
                }
            }
        }
        if !errs.is_empty() {
            return Err(errs);
        }
        let given_secrets: BTreeSet<String> = self.secrets.keys().cloned().collect();
        plan::prepare(&self.templates, &given, &given_secrets, &self.context(), family)
    }
}

async fn preview(Json(b): Json<Value>) -> R {
    let v = on_ui(move || -> Result<Value, Vec<String>> {
        let f = read_form(&b);
        let family = f.family().map_err(|e| vec![e])?;
        let p = f.plan(family)?;
        let names: HashMap<String, String> = panel::templates().into_iter().map(|t| (t.id, t.name)).collect();
        let det = f.detection();
        let can_run = det.as_ref().is_some_and(|d| d.family.as_ref().ok() == p.family.as_ref());
        let mut ports: Vec<String> = Vec::new();
        for st in &p.steps {
            for x in &st.ports {
                if !ports.contains(x) {
                    ports.push(x.clone());
                }
            }
        }
        let steps: Vec<Value> = p
            .steps
            .iter()
            .map(|st| {
                json!({
                    "name": st.name, "kind": kind_key(st.kind), "template": st.template, "templateName": names.get(&st.template), "note": st.note,
                    "cmd": plan::masked(&st.cmd, &p.secrets), "check": plan::masked(&st.check, &p.secrets), "rollback": plan::masked(&st.rollback, &p.secrets), "ports": st.ports,
                })
            })
            .collect();
        Ok(json!({
            "family": p.family.map(|x| x.key()), "familyLabel": p.family.map(|x| x.label()), "steps": steps, "warnings": p.warnings,
            "notApplicable": p.not_applicable, "ports": ports, "canRun": can_run, "mask": template::MASK,
        }))
    })
    .await?
    .map_err(bad_list)?;
    ok(v)
}

fn kind_key(k: StepKind) -> &'static str {
    template::STEP_KINDS.iter().find(|x| x.1 == k).map(|x| x.0).unwrap_or("shell")
}

/// The export as text (the page saves it as a file). `reveal`: the passwords are written in it; the ones not
/// typed are generated and given back, so a later run uses the same.
async fn export_plan(Json(b): Json<Value>) -> R {
    let kind = s(&b, "kind").to_string();
    let reveal = flag(&b, "reveal");
    let v = on_ui(move || -> Result<Value, Vec<String>> {
        let f = read_form(&b);
        if f.templates.is_empty() {
            return Err(vec!["Pick at least one template.".into()]);
        }
        // every family (the script detects the distro), or only the one picked
        let fams: Vec<Family> = match f.family_pick {
            Some(x) => vec![x],
            None => FAMILIES.to_vec(),
        };
        let mut plans = Vec::new();
        for fam in fams {
            plans.push((fam, f.plan(fam)?));
        }
        let mut generated = BTreeMap::new();
        let reveal_map = reveal.then(|| {
            let keys: BTreeSet<String> = plans.iter().flat_map(|(_, p)| p.secrets.iter().cloned()).collect();
            let mut all = f.secrets.clone();
            for k in &keys {
                if !all.contains_key(k) {
                    let pw = runner::generate_password();
                    generated.insert(k.clone(), pw.clone());
                    all.insert(k.clone(), pw);
                }
            }
            all
        });
        let t = f.target.as_ref().ok();
        let labels: BTreeMap<String, String> = plan::merged_vars(&f.templates).into_iter().filter(|(_, v)| v.kind == VarKind::Secret).map(|(_, v)| (v.key.clone(), v.label.clone())).collect();
        let meta = export::Meta {
            title: format!("VPS setup: {}", f.templates.iter().map(|t| t.name.clone()).collect::<Vec<_>>().join(" + ")),
            generated_at: now(),
            host: t.map(|t| t.host.clone()).unwrap_or_default(),
            port: t.map(|t| t.port).unwrap_or(22),
            user: t.map(|t| t.user.clone()).unwrap_or_else(|| "root".into()),
            secret_labels: labels,
        };
        let (text, name, inventory) = match kind.as_str() {
            "cloud-init" => (export::cloud_init(&plans, &meta, reveal_map.as_ref()), "user-data.yaml", None),
            "ansible" => {
                let a = export::ansible(&plans, &meta, reveal_map.as_ref());
                (a.playbook, "playbook.yml", Some(a.inventory))
            }
            _ => (export::bash(&plans, &meta, reveal_map.as_ref()), "neximus-setup.sh", None),
        };
        Ok(json!({ "text": text, "name": name, "inventory": inventory, "generated": generated }))
    })
    .await?
    .map_err(bad_list)?;
    no_store(v)
}

// ---------- the live run ----------

#[derive(Default)]
struct Live {
    run: Option<Run>,
    session: Option<Arc<Session>>,
    busy: bool,
    cancel: Arc<AtomicBool>,
}

fn live() -> &'static Mutex<Live> {
    static L: OnceLock<Mutex<Live>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Live::default()))
}

fn session_live() -> bool {
    live().lock().session.as_ref().is_some_and(|x| x.is_live())
}

/// Saves the run (in "vps_runs", after every change, so it survives a restart).
fn save_run() {
    let r = {
        let mut l = live().lock();
        if let Some(r) = l.run.as_mut() {
            r.updated_at = now();
        }
        l.run.clone()
    };
    if let Some(r) = r {
        let v = r.to_json();
        let _ = ui_sync(move || app::with(|a| a.store.put(RUNS, &r.id, &v)));
    }
}

fn with_run<T>(f: impl FnOnce(&mut Run) -> T) -> Option<T> {
    live().lock().run.as_mut().map(f)
}

/// A run as the page shows it: no encrypted values, the commands with the secrets masked.
fn run_view(r: &Run) -> Value {
    let mut v = r.to_json();
    let keys = r.secret_keys();
    for (i, st) in r.steps.iter().enumerate() {
        v["steps"][i]["cmd"] = json!(plan::masked(&st.step.cmd, &keys));
        v["steps"][i]["check"] = json!(plan::masked(&st.step.check, &keys));
        v["steps"][i]["rollback"] = json!(plan::masked(&st.step.rollback, &keys));
    }
    v["secrets"] = Value::Array(r.secrets.keys().map(|k| json!({ "key": k, "label": r.secret_labels.get(k).unwrap_or(k) })).collect());
    for t in ["target", "original"] {
        if let Value::Object(o) = &mut v[t] {
            o.remove("password-enc");
            o.remove("passwordEnc");
        }
    }
    v["targetLabel"] = json!(r.target.label());
    let (done, failed, skipped, pending) = r.counts();
    v["counts"] = json!({ "done": done, "failed": failed, "skipped": skipped, "pending": pending });
    v["next"] = json!(r.next_index());
    v["hasUserPassword"] = json!(r.secrets.contains_key("user_password"));
    v
}

fn state_json() -> Value {
    let l = live().lock();
    let live_term = l.session.as_ref().is_some_and(|x| x.is_live());
    json!({ "run": l.run.as_ref().map(run_view), "busy": l.busy, "live": live_term })
}

async fn run_state() -> R {
    ok(state_json())
}

/// Starts a run from the preview: the secrets are encrypted into it, the terminal opens and the first step runs.
async fn start_run(Json(b): Json<Value>) -> R {
    {
        let l = live().lock();
        if l.busy || l.run.as_ref().is_some_and(|r| r.status == RunStatus::Running) {
            return Err(ApiError(StatusCode::CONFLICT, "A run is in progress: pause or finish it first.".into()));
        }
    }
    let keys = blocking(|| remote::keys::list(&[]).unwrap_or_default()).await?;
    let run = on_ui(move || -> Result<Run, String> {
        let f = read_form(&b);
        let det = f.detection().ok_or("Detect the distro first.")?;
        let family = det.family.clone().map_err(|_| "This distro is not supported.".to_string())?;
        let p = f.plan(family).map_err(|e| e.join("\n"))?;
        let mut t = f.target.clone()?;
        t.known_host_key = det.fingerprint.clone();
        t.user = det.user.clone();
        let vars = plan::merged_vars(&f.templates);
        let mut secrets = BTreeMap::new();
        let mut labels = BTreeMap::new();
        for k in &p.secrets {
            let used = p.steps.iter().any(|s| template::var_names(&s.cmd).contains(k) || template::var_names(&s.check).contains(k));
            let test_pw = k == "user_password" && p.steps.iter().any(|s| s.kind == StepKind::TestLogin);
            if !used && !test_pw {
                continue;
            }
            let plain = f.secrets.get(k).cloned().unwrap_or_else(runner::generate_password);
            secrets.insert(k.clone(), crate::secrets::protect(&plain).map_err(|e| format!("Could not encrypt a password: {e}"))?);
            labels.insert(k.clone(), vars.iter().find(|(_, v)| v.key == *k).map(|(_, v)| v.label.clone()).unwrap_or_else(|| k.clone()));
        }
        let v = |k: &str| p.values.get(k).cloned().unwrap_or_default();
        // the private key of this machine that matches the user's public key: the login test uses it
        let key_file = keys.iter().find(|k| k.has_private && k.public_key.as_deref() == Some(v("pubkey").as_str())).map(|k| k.path.clone()).unwrap_or_default();
        let new_login = p.steps.iter().any(|s| s.kind == StepKind::TestLogin).then(|| NewLogin { user: v("user"), port: v("ssh_port").parse().unwrap_or(t.port), private_key: key_file });
        Ok(Run {
            id: crate::agents::uuid(),
            created_at: now(),
            updated_at: now(),
            title: format!("{} · {}", if t.name.is_empty() { &t.host } else { &t.name }, f.templates.iter().map(|x| x.name.clone()).collect::<Vec<_>>().join(" + ")),
            template_names: f.templates.iter().map(|x| x.name.clone()).collect(),
            template_ids: f.templates.iter().map(|x| x.id.clone()).collect(),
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
        })
    })
    .await?
    .map_err(ApiError::bad)?;
    {
        let mut l = live().lock();
        if let Some(old) = l.session.take() {
            old.stop();
        }
        l.run = Some(run);
    }
    blocking(|| {
        save_run();
        connect_terminal()
    })
    .await?
    .map_err(ApiError::bad)?;
    later(1000, advance);
    ok(state_json())
}

/// Runs `f` on a thread after `ms` milliseconds.
fn later(ms: u64, f: fn()) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        f();
    });
}

/// Opens (again) the terminal of the run: the system's ssh to the target (a plain thread).
fn connect_terminal() -> Result<(), String> {
    let r = live().lock().run.clone().ok_or("No run.")?;
    if let Some(old) = live().lock().session.take() {
        old.stop();
    }
    let mut srv = r.target.server_json();
    // the host key was checked (and confirmed) over libssh2 when the distro was detected
    srv["args"] = json!("-o StrictHostKeyChecking=accept-new -o ServerAliveInterval=30");
    let password = if r.target.password_enc.is_empty() { None } else { crate::secrets::unprotect(&r.target.password_enc).ok() };
    let (program, args, env) = remote::ssh::terminal_launch(&srv, password.as_deref())?;
    let banner = format!("\x1b[90m[neximus] VPS setup on {}: the steps start here; type your sudo password if it asks.\x1b[0m\r\n", r.target.label());
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env, banner };
    let sess = ui_sync(move || Session::spawn(launch, 120, 32)).ok_or("The app did not answer.")??;
    live().lock().session = Some(sess);
    Ok(())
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
}

/// Runs the next step that is not done, unless the run is paused or a step is running (a plain thread).
fn advance() {
    let r = {
        let l = live().lock();
        if l.busy {
            return;
        }
        match l.run.clone() {
            Some(r) => r,
            None => return,
        }
    };
    if r.status != RunStatus::Running {
        return;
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
        with_run(|r| {
            r.status = RunStatus::Paused;
            r.message = "The terminal is not connected: click Connect terminal, then Continue.".into();
        });
        save_run();
        return;
    }
    let cancel = {
        let mut l = live().lock();
        if let Some(r) = l.run.as_mut() {
            let s = &mut r.steps[idx];
            s.status = Status::Running;
            s.attempts += 1;
            s.started_at = now();
            s.error.clear();
            r.message.clear();
        }
        l.busy = true;
        l.cancel = Arc::new(AtomicBool::new(false));
        l.cancel.clone()
    };
    save_run();
    let target = r.target.clone();
    if step.step.kind == StepKind::TestLogin {
        let Some(new) = r.new_login.clone() else {
            live().lock().busy = false;
            return fail_step(idx, "No new login to test (no user in the hardening).".into());
        };
        let pw = secrets.get("user_password").cloned();
        let res = runner::test_login(&target, &new, pw).map(|m| (runner::Outcome::Code(0), m));
        return step_done(idx, res);
    }
    let Some(session) = live().lock().session.clone() else {
        live().lock().busy = false;
        return fail_step(idx, "The terminal is not connected.".into());
    };
    let (cmd, check, masks) = runner::fill(&step.step, &secrets);
    let nonce = runner::nonce();
    let script = runner::step_script(&nonce, idx, &step.step.name, &cmd, &check);
    let as_root = target.user == "root";
    let res = (|| -> Result<(runner::Outcome, String), String> {
        let path = runner::upload(&target, &format!("{nonce}-{idx}.sh"), &script)?;
        let (o, log) = runner::run_in_terminal(session.as_ref(), &path, as_root, &nonce, idx, &cancel)?;
        Ok((o, template::mask_values(&log, &masks)))
    })();
    step_done(idx, res);
}

fn step_done(idx: usize, res: Result<(runner::Outcome, String), String>) {
    live().lock().busy = false;
    let mut ok_step = false;
    let mut lockdown_done = false;
    with_run(|r| {
        let s = &mut r.steps[idx];
        s.finished_at = now();
        match res {
            Ok((runner::Outcome::Skip, log)) => {
                s.status = Status::AlreadyDone;
                s.log = log;
                ok_step = true;
            }
            Ok((runner::Outcome::Code(0), log)) => {
                s.status = Status::Done;
                s.log = log;
                ok_step = true;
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
        if ok_step && s.step.kind == StepKind::Lockdown {
            lockdown_done = true;
        }
        if !ok_step {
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
                if lockdown {
                    r.target.user = n.user;
                    r.target.identity_file = n.private_key;
                    r.target.password_enc.clear();
                }
            }
        });
    }
    save_run();
    if ok_step {
        later(300, advance);
    }
}

/// After the last step: the server is saved in the SSH menu, added to Monitor, the report is kept.
fn finish() {
    let Some(r) = live().lock().run.clone() else { return };
    let (_, failed, _, _) = r.counts();
    let t = r.target.clone();
    let uses_hardening = r.uses("hardening");
    let (uses_docker, uses_web) = (r.uses("docker"), r.uses("web"));
    let hostname = r.values.get("hostname").cloned().filter(|h| !h.is_empty() && uses_hardening);
    let saved = ui_sync(move || -> (Option<String>, Vec<String>) {
        let mut after = Vec::new();
        let existing = (!t.server_id.is_empty()).then(|| remote::find_server(&t.server_id)).flatten();
        let input = json!({
            "protocol": "ssh", "host": t.host, "port": if t.port == 22 { String::new() } else { t.port.to_string() }, "username": t.user,
            "identityFile": t.identity_file,
            "name": existing.as_ref().map(server::name).or(hostname).unwrap_or_else(|| t.host.clone()),
            "color": existing.as_ref().map(server::color).unwrap_or_else(|| server::DEFAULT_COLOR.to_string()),
            "args": existing.as_ref().map(|e| server::s(e, "args").to_string()).unwrap_or_default(),
            "remoteCommand": existing.as_ref().map(|e| server::s(e, "remoteCommand").to_string()).unwrap_or_default(),
            "remotePath": existing.as_ref().map(|e| server::s(e, "remotePath").to_string()).unwrap_or_default(),
        });
        let id = match server::normalize(&input, existing.as_ref()) {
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
        if let Some(id) = &id {
            crate::views::services::linux::monitor::set_monitored(id, true);
            after.push("Monitoring is on for it in Monitor (history and alerts).".into());
            if uses_docker {
                after.push("Docker was installed: pick the server as the host in the Docker menu.".into());
            }
            if uses_web {
                after.push("A web stack was set up: pick the server in Sites and Proxy to manage its sites and certificates.".into());
            }
        }
        (id, after)
    });
    let (saved_id, after) = saved.unwrap_or((None, vec!["The app did not answer: the server was not saved.".into()]));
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
}

/// Pause, Continue, Retry, Skip, Stop waiting, Reconnect, Roll back (with `step`).
async fn run_action(Json(b): Json<Value>) -> R {
    let action = s(&b, "action").to_string();
    let step = b.get("step").and_then(Value::as_u64).map(|x| x as usize);
    if live().lock().run.is_none() {
        return Err(ApiError::not_found("No run."));
    }
    let busy = live().lock().busy;
    match action.as_str() {
        "pause" => {
            with_run(|r| r.status = RunStatus::Paused);
            blocking(save_run).await?;
        }
        "continue" | "retry" => {
            if busy {
                return Err(ApiError(StatusCode::CONFLICT, "A step is running.".into()));
            }
            with_run(|r| {
                if action == "retry" {
                    if let Some(i) = r.next_index() {
                        r.steps[i].status = Status::Pending;
                    }
                }
                r.status = RunStatus::Running;
            });
            blocking(move || -> Result<(), String> {
                save_run();
                if !session_live() {
                    connect_terminal()?;
                    std::thread::sleep(Duration::from_millis(1000));
                }
                std::thread::spawn(advance);
                Ok(())
            })
            .await?
            .map_err(ApiError::bad)?;
        }
        "skip" => {
            if busy {
                return Err(ApiError(StatusCode::CONFLICT, "A step is running.".into()));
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
            blocking(|| {
                save_run();
                std::thread::spawn(advance);
            })
            .await?;
        }
        "stop" => {
            live().lock().cancel.store(true, Ordering::Relaxed);
            with_run(|r| r.status = RunStatus::Paused);
            blocking(save_run).await?;
        }
        "reconnect" => {
            if busy {
                return Err(ApiError(StatusCode::CONFLICT, "A step is running.".into()));
            }
            blocking(connect_terminal).await?.map_err(ApiError::bad)?;
        }
        "rollback" => {
            let idx = step.ok_or_else(|| ApiError::bad("Which step?"))?;
            rollback(idx)?;
        }
        _ => return Err(ApiError::bad("Unknown action.")),
    }
    ok(state_json())
}

/// Runs the rollback command of a step in the terminal (the page asked first).
fn rollback(idx: usize) -> Result<(), ApiError> {
    let (r, session) = {
        let l = live().lock();
        if l.busy {
            return Err(ApiError(StatusCode::CONFLICT, "A step is running.".into()));
        }
        (l.run.clone().ok_or_else(|| ApiError::not_found("No run."))?, l.session.clone().filter(|s| s.is_live()))
    };
    let step = r.steps.get(idx).cloned().ok_or_else(|| ApiError::not_found("No such step."))?;
    if step.step.rollback.trim().is_empty() {
        return Err(ApiError::bad("This step has no rollback."));
    }
    let session = session.ok_or_else(|| ApiError(StatusCode::CONFLICT, "The terminal is not connected: click Connect terminal first.".into()))?;
    let secrets = plain_secrets(&r).unwrap_or_default();
    let keys: BTreeSet<String> = secrets.keys().cloned().collect();
    let cmd = template::fill_secrets(&step.step.rollback, &keys, &|k| secrets.get(k).cloned().unwrap_or_default());
    let nonce = runner::nonce();
    let n = 9000 + idx;
    let script = runner::step_script(&nonce, n, &format!("rollback of {}", step.step.name), &cmd, "");
    let target = r.target.clone();
    let as_root = target.user == "root";
    live().lock().busy = true;
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let res = runner::upload(&target, &format!("{nonce}-rb.sh"), &script).and_then(|path| runner::run_in_terminal(session.as_ref(), &path, as_root, &nonce, n, &cancel));
        live().lock().busy = false;
        let (ok_rb, msg) = match res {
            Ok((runner::Outcome::Code(0), _)) => (true, format!("Rolled back: {}", step.step.name)),
            Ok((o, _)) => (false, format!("The rollback of {} failed ({o:?}).", step.step.name)),
            Err(e) => (false, format!("The rollback of {} failed: {e}", step.step.name)),
        };
        with_run(|r| {
            r.after.push(msg.clone());
            r.message = msg;
            if ok_rb {
                r.steps[idx].status = Status::Skipped;
                r.steps[idx].error = "rolled back".into();
            }
        });
        save_run();
    });
    Ok(())
}

/// The new user's password (for the sudo prompts in the terminal): POST, never cached.
async fn run_sudo() -> R {
    let enc = live().lock().run.as_ref().and_then(|r| r.secrets.get("user_password").cloned()).ok_or_else(|| ApiError::not_found("This run has no password of the new user."))?;
    let pw = blocking(move || crate::secrets::unprotect(&enc)).await?.map_err(ApiError::bad)?;
    no_store(json!({ "password": pw }))
}

async fn run_term(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|socket| async move {
        let session = live().lock().session.clone();
        crate::server::ws::terminal(socket, session).await;
    })
}

// ---------- runs and reports ----------

fn all_runs() -> Vec<Run> {
    let mut v: Vec<Run> = app::with(|a| a.store.items(RUNS)).iter().filter_map(Run::from_json).collect();
    v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    v
}

async fn list_runs() -> R {
    let current = live().lock().run.as_ref().map(|r| r.id.clone());
    let list = on_ui(all_runs).await?;
    let v: Vec<Value> = list
        .iter()
        .map(|r| {
            let (done, failed, skipped, pending) = r.counts();
            json!({
                "id": r.id, "title": r.title, "createdAt": r.created_at, "updatedAt": r.updated_at, "status": r.status, "target": r.target.label(), "distro": r.distro,
                "counts": { "done": done, "failed": failed, "skipped": skipped, "pending": pending }, "current": current.as_deref() == Some(r.id.as_str()),
            })
        })
        .collect();
    ok(json!({ "runs": v }))
}

/// Opens a saved run (as the current one); `resume`: Continue it at once.
async fn open_run(Path(id): Path<String>, body: Option<Json<Value>>) -> R {
    let resume = body.map(|b| flag(&b, "resume")).unwrap_or(false);
    if live().lock().busy {
        return Err(ApiError(StatusCode::CONFLICT, "A step is running.".into()));
    }
    let r = on_ui(move || all_runs().into_iter().find(|r| r.id == id)).await?.ok_or_else(|| ApiError::not_found("Run not found."))?;
    {
        let mut l = live().lock();
        let same = l.run.as_ref().is_some_and(|x| x.id == r.id);
        if !same {
            if let Some(old) = l.session.take() {
                old.stop();
            }
            l.run = Some(r);
        }
    }
    if resume {
        with_run(|r| r.status = RunStatus::Running);
        blocking(|| -> Result<(), String> {
            save_run();
            if !session_live() {
                connect_terminal()?;
                std::thread::sleep(Duration::from_millis(1000));
            }
            std::thread::spawn(advance);
            Ok(())
        })
        .await?
        .map_err(ApiError::bad)?;
    }
    ok(state_json())
}

async fn delete_run(Path(id): Path<String>) -> R {
    {
        let mut l = live().lock();
        if l.run.as_ref().is_some_and(|r| r.id == id) {
            if l.busy {
                return Err(ApiError(StatusCode::CONFLICT, "A step of this run is running.".into()));
            }
            if let Some(s) = l.session.take() {
                s.stop();
            }
            l.run = None;
        }
    }
    on_ui(move || app::with(|a| a.store.delete(RUNS, &id))).await?;
    ok(json!({ "ok": true }))
}

async fn run_report(Path(id): Path<String>) -> R {
    let r = on_ui(move || all_runs().into_iter().find(|r| r.id == id)).await?.ok_or_else(|| ApiError::not_found("Run not found."))?;
    let secrets: Vec<Value> = r.secrets.keys().map(|k| json!({ "key": k, "label": r.secret_labels.get(k).unwrap_or(k) })).collect();
    ok(json!({ "id": r.id, "title": r.title, "markdown": report::markdown(&r), "secrets": secrets }))
}

async fn run_secret(Path(id): Path<String>, Json(b): Json<Value>) -> R {
    let key = s(&b, "key").to_string();
    let enc = on_ui(move || all_runs().into_iter().find(|r| r.id == id).and_then(|r| r.secrets.get(&key).cloned())).await?.ok_or_else(|| ApiError::not_found("No such password in this run."))?;
    let value = blocking(move || crate::secrets::unprotect(&enc)).await?.map_err(ApiError::bad)?;
    no_store(json!({ "value": value }))
}

