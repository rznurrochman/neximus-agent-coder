//! The state of the Kubernetes menu (on the UI thread), the widgets' names, background jobs and the clusters'
//! command line programs.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::cli::{Cli, Target};
use super::model::{Context, Metrics, Res, Row, Tone};
use crate::app;
use crate::rt;
use crate::ui::find;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::time::Instant;

/// A kubeconfig file the user added (collection `localK8sKubeconfigs`: a path of this machine, not synced).
#[derive(Clone, Debug, PartialEq)]
pub struct Kubeconfig {
    pub id: String,
    pub name: String,
    pub path: String,
}

pub const KC_COLLECTION: &str = "localK8sKubeconfigs";

/// What the detail pane of the browser shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    None,
    Describe,
    Events,
    Data,
    Secret(bool),
    Output(String),
}

pub struct St {
    pub built: bool,
    pub kubectl: Option<String>,
    pub helm: Option<String>,
    pub configs: Vec<Kubeconfig>,
    /// "" = the default ($KUBECONFIG or ~/.kube/config), else the id of an added one
    pub kc: String,
    pub contexts: Vec<Context>,
    pub context: String,
    pub config_error: Option<String>,
    pub namespaces: Vec<String>,
    /// "" = all namespaces
    pub ns: String,
    pub res: Res,
    /// custom resources browsed from the CRDs list
    pub customs: Vec<Res>,
    pub rows: Vec<Row>,
    pub shown: Vec<usize>,
    pub query: String,
    pub sort: Option<(usize, bool)>,
    pub sel: Option<(String, String)>,
    pub detail: Detail,
    pub gen: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub loaded_at: Option<Instant>,
    pub metrics: Metrics,
    pub metrics_at: Option<Instant>,
    pub auto: bool,
    pub narrow: bool,
    pub prefs: Value,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
    /// the tones of the rows shown (read by the table's colour callback while it draws)
    pub static TONES: RefCell<Vec<Vec<(usize, Tone)>>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` with the state. Keep it short: never open a dialog inside.
pub fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| {
        let mut b = s.borrow_mut();
        if b.is_none() {
            *b = Some(St::new());
        }
        f(b.as_mut().unwrap())
    })
}

pub fn w(name: &str) -> Rid {
    find(app::window(), &format!("k8s.{name}"))
}

pub const PREF_KEY: &str = "native.k8s";

impl St {
    fn new() -> St {
        let prefs = app::with(|a| a.store.setting(PREF_KEY)).filter(|p| p.is_object()).unwrap_or(json!({}));
        let ps = |k: &str, d: &str| prefs.get(k).and_then(|x| x.as_str()).unwrap_or(d).to_string();
        let res = Res::builtin(&ps("kind", "pods")).unwrap_or_else(|| Res::builtin("pods").unwrap());
        St {
            built: false,
            kubectl: None,
            helm: None,
            configs: Vec::new(),
            kc: ps("kubeconfig", ""),
            contexts: Vec::new(),
            context: String::new(),
            config_error: None,
            namespaces: Vec::new(),
            ns: ps("namespace", "default"),
            res,
            customs: Vec::new(),
            rows: Vec::new(),
            shown: Vec::new(),
            query: String::new(),
            sort: None,
            sel: None,
            detail: Detail::None,
            gen: 0,
            loading: false,
            error: None,
            loaded_at: None,
            metrics: Metrics::default(),
            metrics_at: None,
            auto: prefs.get("auto").and_then(|x| x.as_bool()).unwrap_or(true),
            narrow: false,
            prefs,
        }
    }

    pub fn remember(&mut self, k: &str, v: Value) {
        if !self.prefs.is_object() {
            self.prefs = json!({});
        }
        self.prefs[k] = v;
        let prefs = self.prefs.clone();
        app::with(|a| a.store.set_setting(PREF_KEY, &prefs));
    }

    pub fn kubeconfig_path(&self) -> Option<String> {
        if self.kc.is_empty() {
            None
        } else {
            self.configs.iter().find(|c| c.id == self.kc).map(|c| c.path.clone())
        }
    }

    pub fn target(&self) -> Target {
        Target { kubeconfig: self.kubeconfig_path(), context: (!self.context.is_empty()).then(|| self.context.clone()) }
    }

    pub fn kubectl_cli(&self) -> Option<Cli> {
        self.kubectl.as_ref().map(|p| Cli { program: p.clone(), globals: self.target().kubectl() })
    }

    pub fn helm_cli(&self) -> Option<Cli> {
        self.helm.as_ref().map(|p| Cli { program: p.clone(), globals: self.target().helm() })
    }

    pub fn selected_row(&self) -> Option<&Row> {
        let (ns, name) = self.sel.as_ref()?;
        self.rows.iter().find(|r| &r.namespace == ns && &r.name == name)
    }
}

/// kubectl for the chosen cluster, or a toast saying it is missing.
pub fn kubectl() -> Option<Cli> {
    let c = st(|s| s.kubectl_cli());
    if c.is_none() {
        crate::views::toast_error(&format!("kubectl is not installed. {}", install_line("kubectl")));
    }
    c
}

pub fn helm() -> Option<Cli> {
    let c = st(|s| s.helm_cli());
    if c.is_none() {
        crate::views::toast_error(&format!("helm is not installed. {}", install_line("helm")));
    }
    c
}

pub fn install_line(dep: &str) -> String {
    format!("Install it with: {}", crate::views::help::install_hint(dep))
}

/// The default kubeconfig files ($KUBECONFIG, else ~/.kube/config) and whether one of them exists.
pub fn default_kubeconfig() -> (String, bool) {
    match std::env::var("KUBECONFIG").ok().filter(|v| !v.trim().is_empty()) {
        Some(v) => {
            let exists = v.split(':').any(|p| std::path::Path::new(p).nx_is_file());
            (v, exists)
        }
        None => {
            let p = crate::store::home().join(".kube/config");
            (p.to_string_lossy().into_owned(), p.nx_is_file())
        }
    }
}

/// The kubeconfig files the user added, by name (natural order, the dropdown has no other).
pub fn load_configs() -> Vec<Kubeconfig> {
    let mut v: Vec<Kubeconfig> = app::with(|a| a.store.items(KC_COLLECTION))
        .iter()
        .map(|v| Kubeconfig {
            id: v["id"].as_str().unwrap_or("").to_string(),
            name: v["name"].as_str().unwrap_or("").to_string(),
            path: v["path"].as_str().unwrap_or("").to_string(),
        })
        .filter(|k| !k.id.is_empty() && !k.path.is_empty())
        .collect();
    v.sort_by(|a, b| crate::views::sort::natural_cmp(&a.name, &b.name));
    v
}

// ---------- background jobs ----------

struct UiOnly<T>(T);
// SAFETY: the value only goes to another thread inside rt::post, which runs it on the UI thread again.
unsafe impl<T> Send for UiOnly<T> {}

/// NEXIMUS_K8S_SYNC=1: jobs run at once on the UI thread (a headless `--test` draws their result).
pub fn sync_mode() -> bool {
    std::env::var("NEXIMUS_K8S_SYNC").is_ok_and(|v| v == "1")
}

/// Runs `work` in a thread, then `done` with its result on the UI thread (skipped once the window is gone).
pub fn job<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    if sync_mode() {
        let r = work();
        done(r);
        return;
    }
    let done = UiOnly(Box::new(done) as Box<dyn FnOnce(T)>);
    std::thread::spawn(move || {
        let r = work();
        rt::post(move || {
            let done = done;
            if unsafe { Rwindow_is_valid(app::window()) } != 0 {
                (done.0)(r);
            }
        });
    });
}

/// Runs a kubectl command in a thread and hands its stdout (or a readable error) to `done`.
pub fn run_kubectl(args: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
    let Some(k) = kubectl() else { return };
    job(move || k.text(&args), done);
}

pub fn run_helm(args: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
    let Some(h) = helm() else { return };
    job(move || h.text(&args), done);
}

/// A private folder for the files handed to kubectl / helm (edited YAML, values): 0700, removed on quit.
pub fn temp_dir() -> std::path::PathBuf {
    use crate::os::posix::fs::PermissionsExt;
    let d = std::env::temp_dir().join(format!("neximus-k8s-{}", std::process::id()));
    let _ = crate::os::fs::create_dir_all(&d);
    let _ = crate::os::fs::set_permissions(&d, crate::os::fs::Permissions::from_mode(0o700));
    d
}

/// Removes the temp folders of earlier runs that ended without cleaning up (killed): their process is gone.
pub fn remove_stale_temp() {
    let Ok(rd) = crate::os::fs::read_dir(std::env::temp_dir()) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix("neximus-k8s-").and_then(|p| p.parse::<u32>().ok()) else { continue };
        if pid != std::process::id() && !std::path::Path::new(&format!("/proc/{pid}")).nx_exists() {
            let _ = crate::os::fs::remove_dir_all(e.path());
        }
    }
}

pub fn write_temp(name: &str, text: &str) -> Result<String, String> {
    use crate::os::posix::fs::OpenOptionsExt;
    let p = temp_dir().join(name);
    let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p).map_err(|e| format!("Cannot write {}: {e}", p.display()))?;
    use std::io::Write;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(p.to_string_lossy().into_owned())
}

// ---------- small widgets ----------

pub fn set_editor(editor: Rid, text: &str, end: bool) {
    crate::views::services::linux::widgets::set_editor(editor, text, end);
}

pub fn combo_set(combo: Rid, items: &[String], selected: i32) {
    crate::views::services::linux::widgets::combo_set(combo, items, selected);
}

pub fn combo_get(combo: Rid) -> i32 {
    crate::views::services::linux::widgets::combo_get(combo)
}

pub fn checked(cb: Rid) -> bool {
    crate::views::services::linux::widgets::checked(cb)
}

/// A file picked with the desktop's dialog.
pub fn pick_file(title: &str, save_name: Option<&str>) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let name = cstr(save_name.unwrap_or(""));
        let fname = cstr("YAML");
        let pat = cstr("*.yaml;*.yml;*.json");
        let all_n = cstr("All files");
        let all_p = cstr("*");
        let ext = cstr("yaml");
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: pat.as_ptr() }, RFileFilter { name: all_n.as_ptr(), patterns: all_p.as_ptr() }];
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.filters = filters.as_ptr();
        desc.filter_count = 2;
        let r = if save_name.is_some() {
            desc.file_name = name.as_ptr();
            desc.default_extension = ext.as_ptr();
            crate::os::dialog::Rfile_dialog_save(&desc)
        } else {
            crate::os::dialog::Rfile_dialog_open(&desc)
        };
        let path = text(r);
        (!path.is_empty()).then_some(path)
    }
}

/// The YAML language of the editors (# comments, quotes, true / false / null).
pub fn register_yaml() {
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let name = cstr("YAML");
    let ext = cstr("yaml yml");
    let kw = cstr("apiVersion kind metadata spec status data stringData name namespace labels annotations");
    let ty = cstr("");
    let consts = cstr("true false null True False Null TRUE FALSE NULL yes no ~");
    let line = cstr("#");
    let quotes = cstr("'\"");
    unsafe {
        let mut desc: RLanguageDesc = std::mem::zeroed();
        desc.name = name.as_ptr();
        desc.extensions = ext.as_ptr();
        desc.keywords = kw.as_ptr();
        desc.types = ty.as_ptr();
        desc.constants = consts.as_ptr();
        desc.line_comment = line.as_ptr();
        desc.string_quotes = quotes.as_ptr();
        Rlanguage_register(&desc);
    }
}

pub fn use_yaml(editor: Rid) {
    register_yaml();
    unsafe { Rtext_editor_set_language(editor, cstr("YAML").as_ptr()) };
}
