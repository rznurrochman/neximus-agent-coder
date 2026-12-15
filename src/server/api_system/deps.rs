//! The Dependencies page of the web version (the desktop's Help > Dependencies, src/help/deps): what this server has
//! for Neximus, the checks, and a bulk install that runs ONE plan script in a terminal of the server.
//!
//! - `GET /api/deps?lang=en|id`: the catalog, the statuses (cached for a few seconds), the PHP extensions, the run;
//! - `POST /api/deps/check`: the statuses again (`?lang=` as above);
//! - `POST /api/deps/plan {keys, options}`: the plan (ordered steps, requirements added, skipped, script);
//! - `POST /api/deps/install {keys, options, sudo: "web"|"terminal"}`: starts the plan in a terminal; `/ws/deps?id=`
//!   shows it, `GET /api/deps/run` says how it goes, `POST /api/deps/stop` stops it.
//!
//! sudo: a plan that needs root is only started when root is ready. With the password typed in the web's sudo dialog
//! (crate::sudo, kept in memory), a small wrapper runs `sudo -A -v` with the server's askpass helper in the same
//! terminal before the plan, then drops the password from its environment and execs the plan: the plan's own
//! `sudo -v` finds the credentials cached for that terminal, and the steps' processes never see the password. Without
//! it the answer is 403 `needsSudo` (the page asks for the password, then sends again), unless the page chose
//! `sudo: "terminal"`: sudo then asks in the terminal itself.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{blocking, body_of, no_store, Fail, Res};
use crate::term::Session;
use crate::views::help::helpcore::deps::{self, Status};
use crate::views::help::helpcore::distro;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::Query;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Statuses younger than this are served from the cache (the checks run programs: a few seconds).
const FRESH: Duration = Duration::from_secs(20);

pub fn routes() -> Router {
    Router::new()
        .route("/api/deps", get(view))
        .route("/api/deps/check", post(check))
        .route("/api/deps/plan", post(plan))
        .route("/api/deps/install", post(install))
        .route("/api/deps/run", get(run_view))
        .route("/api/deps/stop", post(stop))
        .route("/ws/deps", get(run_term))
}

// ---------- the checks ----------

#[derive(Clone)]
struct Checked {
    at: Instant,
    /// ms since 1970, for the page
    at_ms: i64,
    statuses: HashMap<String, Status>,
    php_ext: HashMap<String, bool>,
}

/// The last check; the async lock makes concurrent requests wait for one check instead of starting several.
static CHECKED: tokio::sync::Mutex<Option<Checked>> = tokio::sync::Mutex::const_new(None);

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The statuses, checked again when `force` or older than FRESH. Blocking checks run off the async threads.
async fn statuses(force: bool) -> Res<Checked> {
    let mut guard = CHECKED.lock().await;
    if let Some(c) = guard.as_ref().filter(|c| !force && c.at.elapsed() < FRESH) {
        return Ok(c.clone());
    }
    let c = blocking(|| {
        let all: Vec<&'static deps::Dep> = deps::DEPS.iter().collect();
        let statuses = deps::check_all(&all);
        let php_ext = if statuses.get("php").is_some_and(|s| s.state.installed()) { deps::php_ext_status() } else { HashMap::new() };
        Ok(Checked { at: Instant::now(), at_ms: now_ms(), statuses, php_ext })
    })
    .await?;
    *guard = Some(c.clone());
    Ok(c)
}

/// The catalog in a language (cached: it only changes with the distro), with what the page shows besides: the kind
/// of check (a service, a group, KVM: their "missing" reads differently) and the labels of the menus.
fn catalog(lang: &str) -> Value {
    static CACHE: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);
    if let Some(v) = CACHE.lock().as_ref().and_then(|m| m.get(lang)) {
        return v.clone();
    }
    let mut v = deps::catalog_json(lang);
    if let Some(items) = v["items"].as_array_mut() {
        for item in items {
            let key = item["key"].as_str().unwrap_or_default().to_string();
            let kind = match deps::dep(&key).map(|d| &d.check) {
                Some(deps::Check::Service(_)) => "service",
                Some(deps::Check::Group(_)) => "group",
                Some(deps::Check::Kvm) => "kvm",
                _ => "program",
            };
            item["check"] = json!(kind);
            let menus: Vec<Value> = item["menus"]
                .as_array()
                .map(|m| m.iter().filter_map(|k| k.as_str()).map(|k| json!(crate::VIEWS.iter().find(|v| v.0 == k).map(|v| v.1).unwrap_or(k))).collect())
                .unwrap_or_default();
            item["menuLabels"] = Value::Array(menus);
        }
    }
    CACHE.lock().get_or_insert_with(HashMap::new).insert(lang.to_string(), v.clone());
    v
}

fn lang_of(q: &HashMap<String, String>) -> &'static str {
    if q.get("lang").is_some_and(|l| l == "id") {
        "id"
    } else {
        "en"
    }
}

fn dry_run() -> bool {
    std::env::var("NEXIMUS_DEPS_DRY_RUN").is_ok_and(|v| !v.is_empty() && v != "0")
}

fn local_json() -> Value {
    json!({ "user": crate::sudo::user(), "root": crate::sudo::is_root(), "hasSudo": crate::sudo::has_sudo(), "sudoTyped": crate::sudo::typed() })
}

fn checked_json(c: &Checked) -> Value {
    json!({
        "status": deps::status_json(&c.statuses),
        "phpExt": c.php_ext,
        "checkedAt": c.at_ms,
        "run": run_json(),
        "local": local_json(),
        "dryRun": dry_run(),
    })
}

async fn view(Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let lang = lang_of(&q);
    let c = statuses(false).await?;
    let cat = blocking(move || Ok(catalog(lang))).await?;
    let mut v = checked_json(&c);
    v["catalog"] = cat;
    Ok(no_store(v))
}

async fn check() -> Res<Response> {
    let c = statuses(true).await?;
    Ok(no_store(checked_json(&c)))
}

// ---------- the plan ----------

/// `keys` and `options` of a request body; options are keyed by item key (`php` → extensions, `_force` → keys).
fn selection(body: &Value) -> Result<(Vec<String>, HashMap<String, Vec<String>>), Fail> {
    let keys: Vec<String> = body["keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str()).map(String::from).collect()).unwrap_or_default();
    if keys.is_empty() {
        return Err(Fail::bad("Nothing is selected."));
    }
    if keys.len() > 500 {
        return Err(Fail::bad("Too many items."));
    }
    let mut options = HashMap::new();
    if let Some(o) = body["options"].as_object() {
        for (k, v) in o {
            let list: Vec<String> = v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(String::from).collect()).unwrap_or_default();
            options.insert(k.clone(), list);
        }
    }
    Ok((keys, options))
}

async fn make_plan(body: &Value) -> Res<deps::Plan> {
    let (keys, options) = selection(body)?;
    let c = statuses(false).await?;
    blocking(move || {
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        Ok(deps::plan(&refs, &options, &distro::detect(), &c.statuses))
    })
    .await
}

async fn plan(body: Option<Json<Value>>) -> Res<Response> {
    let body = body_of(body);
    let p = make_plan(&body).await?;
    let mut v = p.to_json();
    v["dryRun"] = json!(dry_run());
    v["root"] = json!(crate::sudo::is_root());
    Ok(no_store(v))
}

// ---------- the run ----------

struct Run {
    id: String,
    session: Arc<Session>,
    /// the step keys, in order
    steps: Vec<String>,
    needs_sudo: bool,
    /// how root is had: "root", "nopasswd", "askpass" (the web's password), "terminal" (sudo asks there), ""
    sudo: &'static str,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// The install of the Dependencies page: (id, step keys, its terminal). Background tasks lists it.
pub fn current_run() -> Option<(String, Vec<String>, Arc<Session>)> {
    RUN.lock().as_ref().map(|r| (r.id.clone(), r.steps.clone(), r.session.clone()))
}

fn run_json() -> Value {
    let g = RUN.lock();
    let Some(r) = g.as_ref() else { return Value::Null };
    json!({
        "id": r.id,
        "steps": r.steps,
        "needsSudo": r.needs_sudo,
        "sudo": r.sudo,
        "terminal": crate::server::api_workspace::pty_status(Some(&r.session)),
    })
}

async fn run_view() -> Response {
    no_store(json!({ "run": run_json() }))
}

async fn stop() -> Response {
    if let Some(s) = RUN.lock().as_ref().map(|r| r.session.clone()) {
        s.stop();
    }
    no_store(json!({ "run": run_json() }))
}

async fn run_term(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    let session = RUN.lock().as_ref().filter(|r| r.id == id).map(|r| r.session.clone());
    ws.on_upgrade(move |socket| super::super::ws::terminal(socket, session))
}

/// A private folder for the scripts of a run (they hold no secret, but nobody else should swap them): the user's
/// runtime folder, else ~/.cache/neximus.
fn script_dir() -> Result<std::path::PathBuf, String> {
    use crate::os::posix::fs::PermissionsExt;
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|d| d.nx_is_dir()).unwrap_or_else(|| crate::store::home().join(".cache/neximus"));
    let dir = base.join("neximus-deps");
    crate::os::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    crate::os::fs::set_permissions(&dir, crate::os::fs::Permissions::from_mode(0o700)).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

fn write_private(path: &std::path::Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use crate::os::posix::fs::OpenOptionsExt;
    let _ = crate::os::fs::remove_file(path);
    let mut f = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

/// The wrapper the terminal runs: with the web's password (in the environment) it validates sudo for this terminal
/// through the askpass helper, forgets the password, then becomes the plan.
const WRAPPER: &str = r#"# Neximus web: Dependencies run (the plan is the file beside this one)
if [ -n "${NEXIMUS_SUDO_PASSWORD:-}" ]; then
  if sudo -k -A -v 2>/dev/null; then
    printf '\033[90msudo: the password typed in Neximus was accepted.\033[0m\n'
  else
    printf '\033[33msudo did not accept the password typed in Neximus: type it here.\033[0m\n'
  fi
fi
unset NEXIMUS_SUDO_PASSWORD SUDO_ASKPASS
exec bash "$NEXIMUS_DEPS_PLAN"
"#;

/// Whether sudo runs without a password here (NOPASSWD).
fn sudo_nopasswd() -> bool {
    let mut cmd = crate::os::process::Command::new("sudo");
    cmd.args(["-n", "true"]).stdin(crate::os::process::Stdio::null()).stdout(crate::os::process::Stdio::null()).stderr(crate::os::process::Stdio::null());
    crate::views::settings::local::env::clean_command(&mut cmd);
    cmd.status().is_ok_and(|s| s.success())
}

async fn install(body: Option<Json<Value>>) -> Res<Response> {
    let body = body_of(body);
    if RUN.lock().as_ref().is_some_and(|r| r.session.is_live()) {
        return Err(Fail::conflict("An install is running already: wait for it to end, or stop it.").with("run", run_json()));
    }
    // fresh statuses: what was installed since the page loaded is not installed again
    statuses(true).await?;
    let p = make_plan(&body).await?;
    if p.steps.is_empty() {
        return Err(Fail::bad(if p.unavailable.is_empty() { "Nothing to install: the selected items are installed." } else { "Nothing can be installed: the selected items have no installer on this distro." }));
    }
    let in_terminal = body["sudo"].as_str() == Some("terminal");
    let (sudo, password) = if !p.needs_sudo {
        ("", None)
    } else if crate::sudo::is_root() {
        ("root", None)
    } else {
        let nopasswd = blocking(|| Ok(crate::sudo::has_sudo() && sudo_nopasswd())).await?;
        if nopasswd {
            ("nopasswd", None)
        } else if let Some(pw) = crate::sudo::password_typed() {
            ("askpass", Some(pw))
        } else if in_terminal {
            ("terminal", None)
        } else if !crate::sudo::has_sudo() {
            return Err(Fail::bad(format!("Some steps need root, but sudo is not installed on this server ({}).", p.steps.iter().filter(|s| s.needs_sudo).map(|s| s.label.as_str()).collect::<Vec<_>>().join(", "))));
        } else {
            return Err(Fail::sudo(format!("Some steps need root: type the sudo password of {} on this server.", crate::sudo::user())));
        }
    };
    let dir = script_dir().map_err(Fail::msg)?;
    let plan_file = dir.join("plan.sh");
    let wrapper_file = dir.join("run.sh");
    write_private(&plan_file, &p.script).map_err(Fail::msg)?;
    write_private(&wrapper_file, WRAPPER).map_err(Fail::msg)?;
    let steps: Vec<String> = p.steps.iter().map(|s| s.key.clone()).collect();
    let needs_sudo = p.needs_sudo;
    let n = p.steps.len();
    let id = format!("deps-{}", now_ms());
    let rid = id.clone();
    super::ui(move || -> Result<(), String> {
        use crate::term::Launch;
        // (two requests at once: the app's thread runs one after the other)
        if RUN.lock().as_ref().is_some_and(|r| r.session.is_live()) {
            return Err("An install is running already: wait for it to end, or stop it.".into());
        }
        let bash = crate::agents::which("bash").ok_or("bash was not found.")?;
        let mut env = vec![("NEXIMUS_DEPS_PLAN".to_string(), plan_file.to_string_lossy().into_owned())];
        if let Some(pw) = password {
            env.push(("SUDO_ASKPASS".into(), crate::sudo::askpass().to_string_lossy().into_owned()));
            env.push(("NEXIMUS_SUDO_PASSWORD".into(), pw));
        }
        let banner = format!("\x1b[1mNeximus: installing {n} item(s)\x1b[0m\r\n");
        let (program, args) = crate::views::settings::local::env::clean_launch(&bash, vec!["-l".into(), wrapper_file.to_string_lossy().into_owned()]);
        let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env, banner };
        let session = Session::spawn(launch, 120, 32).map_err(|e| format!("Could not start the install: {e}"))?;
        *RUN.lock() = Some(Run { id: rid, session, steps, needs_sudo, sudo });
        Ok(())
    })
    .await?
    .map_err(Fail::msg)?;
    let mut v = json!({ "id": id, "run": run_json(), "plan": p.to_json() });
    v["plan"]["script"] = Value::Null;
    Ok(no_store(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_reads_keys_and_options() {
        let (keys, opts) = selection(&json!({ "keys": ["php", "node", 3], "options": { "php": ["intl", "gd"], "_force": ["php"] } })).unwrap();
        assert_eq!(keys, ["php", "node"]);
        assert_eq!(opts["php"], ["intl", "gd"]);
        assert_eq!(opts["_force"], ["php"]);
        assert!(selection(&json!({ "keys": [] })).is_err());
        assert!(selection(&json!({})).is_err());
    }

    #[test]
    fn wrapper_is_valid_bash_and_drops_the_password() {
        let out = crate::os::process::Command::new("bash").args(["-n", "-c", WRAPPER]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let unset = WRAPPER.find("unset NEXIMUS_SUDO_PASSWORD").unwrap();
        assert!(unset < WRAPPER.find("exec bash").unwrap());
    }
}
