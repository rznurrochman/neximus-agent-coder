//! The command lines of the Kubernetes menu: every kubectl / helm call is built here as a list of arguments (so the
//! tests can check them exactly), and run here, off the UI thread.
use crate::os::posix::libc;
use std::io::Read;
use crate::os::process::{Child, Command, Stdio};

/// Which cluster a command talks to: a kubeconfig file (None: $KUBECONFIG or ~/.kube/config) and a context
/// (None: the current context of that file). The user's kubeconfig is never changed: the choice travels as flags.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub kubeconfig: Option<String>,
    pub context: Option<String>,
}

impl Target {
    /// --kubeconfig / --context for kubectl.
    pub fn kubectl(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(k) = self.kubeconfig.as_ref().filter(|k| !k.is_empty()) {
            v.push(format!("--kubeconfig={k}"));
        }
        if let Some(c) = self.context.as_ref().filter(|c| !c.is_empty()) {
            v.push(format!("--context={c}"));
        }
        v
    }

    /// --kubeconfig / --kube-context for helm.
    pub fn helm(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(k) = self.kubeconfig.as_ref().filter(|k| !k.is_empty()) {
            v.push(format!("--kubeconfig={k}"));
        }
        if let Some(c) = self.context.as_ref().filter(|c| !c.is_empty()) {
            v.push(format!("--kube-context={c}"));
        }
        v
    }
}

/// A namespace scope: one namespace, or all of them ("" = all).
pub fn ns_args(ns: &str, namespaced: bool) -> Vec<String> {
    if !namespaced {
        return Vec::new();
    }
    if ns.is_empty() {
        vec!["--all-namespaces".into()]
    } else {
        vec![format!("--namespace={ns}")]
    }
}

fn ns_flag(ns: &str) -> Vec<String> {
    if ns.is_empty() {
        Vec::new()
    } else {
        vec![format!("--namespace={ns}")]
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// How long a reading request may take before kubectl gives up (a cluster that does not answer).
pub const TIMEOUT: &str = "--request-timeout=20s";

// ---------- kubectl ----------

pub fn config_view() -> Vec<String> {
    s(&["config", "view", "-o", "json"])
}

pub fn get_list(resource: &str, ns: &str, namespaced: bool) -> Vec<String> {
    let mut v = s(&["get", resource, "-o", "json", TIMEOUT]);
    v.extend(ns_args(ns, namespaced));
    v
}

pub fn namespaces() -> Vec<String> {
    s(&["get", "namespaces", "-o", "json", TIMEOUT])
}

/// The pods and services of a scope (the targets of a port-forward).
pub fn forward_targets(ns: &str) -> Vec<String> {
    get_list("pods,services", ns, true)
}

pub fn describe(resource: &str, name: &str, ns: &str) -> Vec<String> {
    let mut v = s(&["describe", resource, name, TIMEOUT]);
    v.extend(ns_flag(ns));
    v
}

/// The events of one object.
pub fn object_events(kind: &str, name: &str, ns: &str) -> Vec<String> {
    let mut v = s(&["get", "events", "-o", "json", TIMEOUT, &format!("--field-selector=involvedObject.name={name},involvedObject.kind={kind}")]);
    v.extend(ns_flag(ns));
    v
}

pub fn get_yaml(resource: &str, name: &str, ns: &str) -> Vec<String> {
    let mut v = s(&["get", resource, name, "-o", "yaml", "--show-managed-fields=false", TIMEOUT]);
    v.extend(ns_flag(ns));
    v
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogOpts {
    pub container: String,
    pub follow: bool,
    pub previous: bool,
    pub timestamps: bool,
    /// lines from the end; None: all
    pub tail: Option<u32>,
}

pub fn logs(pod: &str, ns: &str, o: &LogOpts) -> Vec<String> {
    let mut v = s(&["logs", pod]);
    v.extend(ns_flag(ns));
    if !o.container.is_empty() {
        v.push(format!("--container={}", o.container));
    }
    if o.follow && !o.previous {
        v.push("--follow".into());
    }
    if o.previous {
        v.push("--previous".into());
    }
    if o.timestamps {
        v.push("--timestamps".into());
    }
    if let Some(t) = o.tail {
        v.push(format!("--tail={t}"));
    }
    v
}

/// A shell in a container: bash when it is there, sh otherwise (or the command given).
pub const AUTO_SHELL: &str = "command -v bash >/dev/null 2>&1 && exec bash || exec sh";

pub fn exec(pod: &str, ns: &str, container: &str, command: &str) -> Vec<String> {
    let mut v = s(&["exec", "-i", "-t"]);
    v.extend(ns_flag(ns));
    v.push(pod.to_string());
    if !container.is_empty() {
        v.push(format!("--container={container}"));
    }
    v.push("--".into());
    let c = command.trim();
    if c.is_empty() {
        v.extend(s(&["sh", "-c", AUTO_SHELL]));
    } else {
        v.extend(s(&["sh", "-c", c]));
    }
    v
}

pub fn delete(resource: &str, name: &str, ns: &str) -> Vec<String> {
    let mut v = s(&["delete", resource, name, "--wait=false"]);
    v.extend(ns_flag(ns));
    v
}

pub fn scale(resource: &str, name: &str, ns: &str, replicas: u32) -> Vec<String> {
    let mut v = s(&["scale", &format!("{resource}/{name}"), &format!("--replicas={replicas}")]);
    v.extend(ns_flag(ns));
    v
}

/// rollout restart / status / history / undo (`revision` for undo; 0: the previous one).
pub fn rollout(sub: &str, resource: &str, name: &str, ns: &str, revision: u32) -> Vec<String> {
    let mut v = s(&["rollout", sub, &format!("{resource}/{name}")]);
    v.extend(ns_flag(ns));
    if sub == "status" {
        v.push("--watch=false".into());
    }
    if sub == "undo" && revision > 0 {
        v.push(format!("--to-revision={revision}"));
    }
    v
}

/// What a manifest comes from: a file, a folder of manifests (optionally recursive), or a kustomization.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    File(String),
    Dir { path: String, recursive: bool },
    Kustomize(String),
}

fn source_args(src: &Source) -> Vec<String> {
    match src {
        Source::File(p) => vec!["-f".into(), p.clone()],
        Source::Dir { path, recursive } => {
            let mut v = vec!["-f".into(), path.clone()];
            if *recursive {
                v.push("-R".into());
            }
            v
        }
        Source::Kustomize(p) => vec!["-k".into(), p.clone()],
    }
}

pub fn diff(src: &Source) -> Vec<String> {
    let mut v = s(&["diff"]);
    v.extend(source_args(src));
    v
}

/// `dry_run`: the API server checks it all (admission, validation) but saves nothing.
pub fn apply(src: &Source, dry_run: bool) -> Vec<String> {
    let mut v = s(&["apply"]);
    v.extend(source_args(src));
    if dry_run {
        v.push("--dry-run=server".into());
    }
    v
}

pub fn top_pods(ns: &str) -> Vec<String> {
    let mut v = s(&["top", "pods", "--no-headers", TIMEOUT]);
    v.extend(ns_args(ns, true));
    v
}

pub fn top_nodes() -> Vec<String> {
    s(&["top", "nodes", "--no-headers", TIMEOUT])
}

/// `target`: "pod/NAME" or "service/NAME".
pub fn port_forward(target: &str, ns: &str, local: u16, remote: u16) -> Vec<String> {
    let mut v = s(&["port-forward"]);
    v.extend(ns_flag(ns));
    v.extend([target.to_string(), format!("{local}:{remote}"), "--address=127.0.0.1".into()]);
    v
}

// ---------- helm ----------

pub fn helm_list(ns: &str) -> Vec<String> {
    let mut v = s(&["list", "--output", "json"]);
    if ns.is_empty() {
        v.push("--all-namespaces".into());
    } else {
        v.push(format!("--namespace={ns}"));
    }
    // failed and pending releases too, not only the deployed ones
    v.push("--all".into());
    v
}

pub fn helm_status(rel: &str, ns: &str) -> Vec<String> {
    s(&["status", rel, &format!("--namespace={ns}")])
}

/// `all`: the computed values (chart defaults merged), else only what the user gave.
pub fn helm_values(rel: &str, ns: &str, all: bool) -> Vec<String> {
    let mut v = s(&["get", "values", rel, &format!("--namespace={ns}"), "--output", "yaml"]);
    if all {
        v.push("--all".into());
    }
    v
}

pub fn helm_history(rel: &str, ns: &str) -> Vec<String> {
    s(&["history", rel, &format!("--namespace={ns}"), "--output", "json", "--max=50"])
}

pub fn helm_rollback(rel: &str, ns: &str, revision: u32) -> Vec<String> {
    s(&["rollback", rel, &revision.to_string(), &format!("--namespace={ns}"), "--wait=false"])
}

pub fn helm_uninstall(rel: &str, ns: &str) -> Vec<String> {
    s(&["uninstall", rel, &format!("--namespace={ns}")])
}

/// Upgrade or install a release. `values`: files of values, in order (the inline values are written into one).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chart {
    pub release: String,
    pub chart: String,
    pub namespace: String,
    pub version: String,
    pub values: Vec<String>,
    pub reuse_values: bool,
    pub create_namespace: bool,
}

pub fn helm_upgrade(c: &Chart) -> Vec<String> {
    let mut v = s(&["upgrade", &c.release, &c.chart, &format!("--namespace={}", c.namespace)]);
    if !c.version.trim().is_empty() {
        v.push(format!("--version={}", c.version.trim()));
    }
    if c.reuse_values {
        v.push("--reuse-values".into());
    }
    for f in c.values.iter().filter(|f| !f.is_empty()) {
        v.extend(["--values".into(), f.clone()]);
    }
    v
}

pub fn helm_install(c: &Chart) -> Vec<String> {
    let mut v = s(&["install", &c.release, &c.chart, &format!("--namespace={}", c.namespace)]);
    if c.create_namespace {
        v.push("--create-namespace".into());
    }
    if !c.version.trim().is_empty() {
        v.push(format!("--version={}", c.version.trim()));
    }
    for f in c.values.iter().filter(|f| !f.is_empty()) {
        v.extend(["--values".into(), f.clone()]);
    }
    v
}

pub fn helm_repo_list() -> Vec<String> {
    s(&["repo", "list", "--output", "json"])
}

pub fn helm_repo_add(name: &str, url: &str) -> Vec<String> {
    s(&["repo", "add", name, url])
}

pub fn helm_repo_update() -> Vec<String> {
    s(&["repo", "update"])
}

pub fn helm_repo_remove(name: &str) -> Vec<String> {
    s(&["repo", "remove", name])
}

pub fn helm_search(query: &str) -> Vec<String> {
    s(&["search", "repo", query, "--output", "json"])
}

// ---------- running ----------

#[derive(Clone, Debug, Default)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == 0
    }

    /// stderr, or stdout when stderr is empty, trimmed.
    pub fn message(&self) -> String {
        let e = self.stderr.trim();
        if e.is_empty() {
            self.stdout.trim().to_string()
        } else {
            e.to_string()
        }
    }
}

/// The program and the flags that go before every command (the target).
#[derive(Clone, Debug)]
pub struct Cli {
    pub program: String,
    pub globals: Vec<String>,
}

impl Cli {
    /// The whole command line: program, the target flags, then the subcommand (the flags go first so that they
    /// never land after the `--` of an exec).
    pub fn argv(&self, args: &[String]) -> Vec<String> {
        let mut v = vec![self.program.clone()];
        v.extend(self.globals.iter().cloned());
        v.extend(args.iter().cloned());
        v
    }

    fn command(&self, args: &[String]) -> Command {
        let argv = self.argv(args);
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        c
    }

    /// Runs to the end and collects the output.
    pub fn run(&self, args: &[String]) -> Result<Out, String> {
        let mut c = self.command(args);
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let out = c.output().map_err(|e| format!("{} did not start: {e}", self.program))?;
        Ok(Out { code: out.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&out.stdout).into_owned(), stderr: String::from_utf8_lossy(&out.stderr).into_owned() })
    }

    /// Runs and gives stdout, or a readable error.
    pub fn text(&self, args: &[String]) -> Result<String, String> {
        let out = self.run(args)?;
        if out.ok() {
            Ok(out.stdout)
        } else {
            Err(friendly_error(&out.message()))
        }
    }

    /// Starts a long-running command (logs --follow, port-forward) whose output is read by the caller. It ends with
    /// Neximus: its parent-death signal is set (call it from the UI thread, which lives as long as the app).
    pub fn spawn(&self, args: &[String]) -> Result<Child, String> {
        use crate::os::process::CommandExt;
        let mut c = self.command(args);
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        unsafe {
            c.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        c.spawn().map_err(|e| format!("{} did not start: {e}", self.program))
    }
}

/// Reads a child's stream to the end, line by line, calling `f` with each line.
pub fn read_lines(mut r: impl Read, mut f: impl FnMut(&str)) {
    let mut buf = [0u8; 16 * 1024];
    let mut tail: Vec<u8> = Vec::new();
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                tail.extend_from_slice(&buf[..n]);
                while let Some(i) = tail.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = tail.drain(..=i).collect();
                    let text = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
                    f(text.trim_end_matches('\r'));
                }
            }
        }
    }
    if !tail.is_empty() {
        f(String::from_utf8_lossy(&tail).trim_end_matches('\r'));
    }
}

/// Turns the usual kubectl / helm errors into a sentence with what to do.
pub fn friendly_error(msg: &str) -> String {
    let m = msg.trim();
    let low = m.to_lowercase();
    let first = m.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    if low.contains("unable to connect to the server") || low.contains("connection refused") || low.contains("no such host") || low.contains("i/o timeout") {
        return format!("The cluster does not answer: {first}\nCheck that it is running and that this context points at it.");
    }
    if low.contains("metrics api not available") || low.contains("metrics.k8s.io") {
        return METRICS_MISSING.to_string();
    }
    if low.contains("forbidden") {
        return format!("Not allowed (RBAC): {first}");
    }
    if low.contains("you must be logged in") || low.contains("unauthorized") {
        return format!("The cluster refused the credentials of this context: {first}");
    }
    if low.contains("the server doesn't have a resource type") {
        return format!("{first}\nThis cluster does not have that kind (a CRD that is not installed?).");
    }
    if low.contains("context was not found") || low.contains("no context exists") {
        return format!("{first}\nPick another context.");
    }
    if low.contains("invalid configuration") || low.contains("no configuration has been provided") {
        return format!("{first}\nNo usable kubeconfig: add one with the + next to the kubeconfig picker, or set $KUBECONFIG.");
    }
    if m.is_empty() {
        return "The command failed without a message.".into();
    }
    m.to_string()
}

pub const METRICS_MISSING: &str = "The metrics API is not available: metrics-server is not installed in this cluster (kubectl top needs it).\nInstall it with: kubectl apply -f https://github.com/kubernetes-sigs/metrics-server/releases/latest/download/components.yaml";

/// Quotes a command line for showing it (and copying it into a shell).
pub fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_=./:,@%+".contains(c)) {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
