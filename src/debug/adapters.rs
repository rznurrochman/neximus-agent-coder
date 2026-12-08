//! The debug adapters Neximus knows: how to find each on this machine, how to start it, which launch.json types it
//! serves, and what its launch / attach arguments look like.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::dap::{free_port, Transport};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use crate::os::process::Command;

pub struct Adapter {
    pub key: &'static str,
    pub label: &'static str,
    /// the item of Help's dependency checker that installs it ("" = none)
    pub dep: &'static str,
    /// the languages, for the screens
    pub langs: &'static str,
}

pub const ADAPTERS: &[Adapter] = &[
    Adapter { key: "gdb", label: "GDB (built-in DAP)", dep: "gdb", langs: "C, C++, Rust, Go, Fortran" },
    Adapter { key: "lldb", label: "LLDB (lldb-dap)", dep: "lldb", langs: "C, C++, Rust, Swift" },
    Adapter { key: "debugpy", label: "debugpy", dep: "debugpy", langs: "Python" },
    Adapter { key: "delve", label: "Delve (dlv dap)", dep: "delve", langs: "Go" },
    Adapter { key: "jsdebug", label: "js-debug (Node)", dep: "", langs: "JavaScript, TypeScript" },
];

pub fn adapter(key: &str) -> Option<&'static Adapter> {
    ADAPTERS.iter().find(|a| a.key == key)
}

/// What to install when js-debug is missing (it is not packaged by distros).
pub const JS_DEBUG_HINT: &str = "Download js-debug-dap-<version>.tar.gz from github.com/microsoft/vscode-js-debug/releases and unpack it into ~/.local/share/js-debug (so that ~/.local/share/js-debug/src/dapDebugServer.js exists), or set NEXIMUS_JS_DEBUG to the path of dapDebugServer.js. Node.js is needed too.";

/// The adapter for a launch.json configuration (its "type", and MIMode for cppdbg).
pub fn for_config(cfg: &Value) -> Result<&'static str, String> {
    let t = cfg["type"].as_str().unwrap_or("");
    Ok(match t {
        "cppdbg" => {
            if cfg["MIMode"].as_str() == Some("lldb") {
                "lldb"
            } else {
                "gdb"
            }
        }
        "gdb" | "gdb-dap" => "gdb",
        "lldb" | "lldb-dap" | "lldb-vscode" | "lldb-mi" => "lldb",
        "debugpy" | "python" => "debugpy",
        "go" | "dlv" | "delve" => "delve",
        "node" | "pwa-node" | "node-terminal" => "jsdebug",
        "" => return Err("the configuration has no \"type\"".into()),
        "cppvsdbg" => return Err("cppvsdbg is the Windows debugger: use cppdbg (gdb) or lldb on Linux".into()),
        other => return Err(format!("the type \"{other}\" is not supported (supported: cppdbg, gdb, lldb, debugpy, python, go, node, pwa-node)")),
    })
}

/// How a missing adapter is reported.
#[derive(Debug, Clone, PartialEq)]
pub struct Missing {
    pub dep: String,
    pub text: String,
}

/// The major version of a `gdb --version` first line ("GNU gdb (GDB) 18.1" → 18).
pub fn gdb_major(version_line: &str) -> Option<u32> {
    version_line.split_whitespace().rev().find_map(|w| w.split('.').next().and_then(|m| m.parse::<u32>().ok()).filter(|_| w.contains('.')))
}

fn which(name: &str) -> Option<String> {
    crate::agents::which(name)
}

fn first_existing(paths: &[PathBuf]) -> Option<String> {
    paths.iter().find(|p| p.nx_exists()).map(|p| p.to_string_lossy().into_owned())
}

fn home() -> PathBuf {
    crate::store::home()
}

/// The python of a project: the configuration's, its virtualenv's, else python3.
pub fn python_for(project: &str, cfg: &Value) -> String {
    if let Some(p) = cfg["python"].as_str().filter(|p| !p.is_empty()) {
        return p.to_string();
    }
    for venv in [".venv", "venv", "env"] {
        let p = Path::new(project).join(venv).join("bin/python");
        if p.nx_exists() {
            return p.to_string_lossy().into_owned();
        }
    }
    which("python3").or_else(|| which("python")).unwrap_or_else(|| "python3".into())
}

/// The js-debug DAP server (dapDebugServer.js), where it is usually unpacked.
pub fn js_debug_server() -> Option<String> {
    if let Ok(p) = std::env::var("NEXIMUS_JS_DEBUG") {
        if Path::new(&p).nx_exists() {
            return Some(p);
        }
    }
    let h = home();
    let mut c = vec![
        h.join(".local/share/js-debug/src/dapDebugServer.js"),
        h.join(".local/share/js-debug/js-debug/src/dapDebugServer.js"),
        h.join(".js-debug/src/dapDebugServer.js"),
        PathBuf::from("/usr/lib/node_modules/js-debug/src/dapDebugServer.js"),
        PathBuf::from("/usr/share/js-debug/src/dapDebugServer.js"),
    ];
    // VS Code's own copy, when it ships the standalone server
    for dir in [h.join(".vscode/extensions"), h.join(".vscode-oss/extensions")] {
        if let Ok(rd) = crate::os::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("ms-vscode.js-debug") {
                    c.push(e.path().join("src/dapDebugServer.js"));
                    c.push(e.path().join("dist/src/dapDebugServer.js"));
                }
            }
        }
    }
    first_existing(&c)
}

fn lldb_dap() -> Option<String> {
    for n in ["lldb-dap", "lldb-vscode"] {
        if let Some(p) = which(n) {
            return Some(p);
        }
    }
    // versioned names and LLVM's own folders
    let mut c: Vec<PathBuf> = Vec::new();
    for v in (14..=25).rev() {
        if let Some(p) = which(&format!("lldb-dap-{v}")).or_else(|| which(&format!("lldb-vscode-{v}"))) {
            return Some(p);
        }
        c.push(PathBuf::from(format!("/usr/lib/llvm-{v}/bin/lldb-dap")));
        c.push(PathBuf::from(format!("/usr/lib/llvm-{v}/bin/lldb-vscode")));
    }
    c.push(PathBuf::from("/usr/lib/llvm/bin/lldb-dap"));
    first_existing(&c)
}

/// How to start adapter `key` for `cfg` in `project`. Blocks (runs `gdb --version`, imports debugpy): call it off
/// the UI thread.
pub fn transport(key: &str, project: &str, cfg: &Value) -> Result<Transport, Missing> {
    let miss = |dep: &str, text: String| Missing { dep: dep.into(), text };
    match key {
        "gdb" => {
            let gdb = cfg["miDebuggerPath"].as_str().filter(|p| !p.is_empty()).map(String::from).or_else(|| which("gdb"));
            let Some(gdb) = gdb else { return Err(miss("gdb", "GDB is not installed.".into())) };
            let out = Command::new(&gdb).arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
            let first = out.lines().next().unwrap_or("");
            match gdb_major(first) {
                Some(m) if m < 14 => return Err(miss("gdb", format!("{first}: GDB 14 or newer is needed for its built-in DAP (gdb -i dap)."))),
                None if !out.is_empty() => {}
                _ => {}
            }
            Ok(Transport::Stdio { program: gdb, args: vec!["-q".into(), "-i".into(), "dap".into()], cwd: project.into(), env: vec![] })
        }
        "lldb" => {
            let Some(p) = lldb_dap() else { return Err(miss("lldb", "lldb-dap (or lldb-vscode) was not found.".into())) };
            Ok(Transport::Stdio { program: p, args: vec![], cwd: project.into(), env: vec![] })
        }
        "debugpy" => {
            let py = python_for(project, cfg);
            let ok = Command::new(&py).args(["-c", "import debugpy"]).output().map(|o| o.status.success()).unwrap_or(false);
            if !ok {
                return Err(miss("debugpy", format!("debugpy cannot be imported by {py}. Install it in the project's virtualenv (pip install debugpy) or system-wide.")));
            }
            Ok(Transport::Stdio { program: py, args: vec!["-m".into(), "debugpy.adapter".into()], cwd: project.into(), env: vec![] })
        }
        "delve" => {
            let dlv = which("dlv").or_else(|| first_existing(&[home().join("go/bin/dlv")]));
            let Some(dlv) = dlv else { return Err(miss("delve", "Delve (dlv) is not installed.".into())) };
            let port = free_port();
            let addr = format!("127.0.0.1:{port}");
            Ok(Transport::SpawnTcp { program: dlv, args: vec!["dap".into(), "--listen".into(), addr.clone()], cwd: project.into(), env: vec![], addr })
        }
        "jsdebug" => {
            let Some(node) = which("node") else { return Err(miss("node", "Node.js is not installed.".into())) };
            let Some(server) = js_debug_server() else { return Err(miss("", format!("js-debug was not found. {JS_DEBUG_HINT}"))) };
            let port = free_port();
            Ok(Transport::SpawnTcp { program: node, args: vec![server, port.to_string(), "127.0.0.1".into()], cwd: project.into(), env: vec![], addr: format!("127.0.0.1:{port}") })
        }
        other => Err(miss("", format!("unknown adapter {other}"))),
    }
}

/// Which adapters this machine has (blocking): (key, found, detail).
pub fn detect_all(project: &str) -> Vec<(&'static str, bool, String)> {
    ADAPTERS
        .iter()
        .map(|a| match transport(a.key, project, &Value::Null) {
            Ok(Transport::Stdio { program, .. }) | Ok(Transport::SpawnTcp { program, .. }) => (a.key, true, program),
            Ok(Transport::Tcp { addr }) => (a.key, true, addr),
            Err(m) => (a.key, false, m.text),
        })
        .collect()
}

// ---------- launch / attach arguments ----------

/// Keys of VS Code that are not for the adapter.
const VSCODE_ONLY: &[&str] = &["preLaunchTask", "postDebugTask", "presentation", "internalConsoleOptions", "serverReadyAction", "envFile", "windows", "osx", "linux"];

/// Split a command line into words (quotes and backslashes as a shell does, no expansion).
pub fn split_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut q: Option<char> = None;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (q, c) {
            (None, ' ' | '\t' | '\n') => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, '\'' | '"') => {
                q = Some(c);
                has = true;
            }
            (Some(x), c) if c == x => q = None,
            (None | Some('"'), '\\') => {
                if let Some(n) = it.next() {
                    cur.push(n);
                    has = true;
                }
            }
            _ => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// The arguments of a configuration as a list (VS Code takes an array, some adapters a string).
pub fn args_of(cfg: &Value) -> Vec<String> {
    match &cfg["args"] {
        Value::Array(a) => a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect(),
        Value::String(s) => split_words(s),
        _ => match &cfg["arguments"] {
            Value::String(s) => split_words(s),
            _ => vec![],
        },
    }
}

/// KEY=VALUE lines of an env file (comments, `export`, quotes).
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') {
                return None;
            }
            let l = l.strip_prefix("export ").unwrap_or(l);
            let (k, v) = l.split_once('=')?;
            let v = v.trim();
            let v = if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) { &v[1..v.len() - 1] } else { v };
            Some((k.trim().to_string(), v.to_string()))
        })
        .collect()
}

/// The environment of a configuration: "env" (object), "environment" (cppdbg: [{name, value}]) and "envFile".
pub fn env_of(cfg: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(f) = cfg["envFile"].as_str().filter(|f| !f.is_empty()) {
        if let Ok(t) = crate::os::fs::read_to_string(f) {
            out.extend(parse_env_file(&t));
        }
    }
    if let Some(a) = cfg["environment"].as_array() {
        for e in a {
            if let Some(n) = e["name"].as_str() {
                out.push((n.to_string(), e["value"].as_str().unwrap_or("").to_string()));
            }
        }
    }
    match &cfg["env"] {
        Value::Object(m) => {
            for (k, v) in m {
                out.push((k.clone(), v.as_str().map(String::from).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() })));
            }
        }
        Value::Array(a) => {
            for e in a.iter().filter_map(|e| e.as_str()) {
                if let Some((k, v)) = e.split_once('=') {
                    out.push((k.into(), v.into()));
                }
            }
        }
        _ => {}
    }
    // the last value of a name wins
    let mut seen = std::collections::HashSet::new();
    let mut dedup: Vec<(String, String)> = out.into_iter().rev().filter(|(k, _)| seen.insert(k.clone())).collect();
    dedup.reverse();
    dedup
}

fn env_object(env: &[(String, String)]) -> Value {
    Value::Object(env.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

fn pid_of(cfg: &Value) -> Option<i64> {
    for k in ["processId", "pid"] {
        match &cfg[k] {
            Value::Number(n) => return n.as_i64(),
            Value::String(s) => {
                if let Ok(n) = s.trim().parse() {
                    return Some(n);
                }
            }
            _ => {}
        }
    }
    None
}

/// The arguments of the `launch` or `attach` request for adapter `key` from a configuration whose variables are
/// already substituted. Unknown keys go to the adapters that read them (debugpy, delve, js-debug, lldb-dap); gdb
/// gets only what it knows.
pub fn request_args(key: &str, cfg: &Value, project: &str) -> Value {
    let attach = cfg["request"].as_str() == Some("attach");
    let mut base: Map<String, Value> = cfg.as_object().cloned().unwrap_or_default();
    for k in VSCODE_ONLY {
        base.remove(*k);
    }
    let cwd = cfg["cwd"].as_str().filter(|c| !c.is_empty()).unwrap_or(project).to_string();
    let env = env_of(cfg);
    let args = args_of(cfg);
    let stop = cfg["stopOnEntry"].as_bool().or(cfg["stopAtEntry"].as_bool()).unwrap_or(false);
    let program = cfg["program"].as_str().or(cfg["target"].as_str()).unwrap_or("").to_string();
    match key {
        "gdb" => {
            let mut m = Map::new();
            if attach {
                if let Some(pid) = pid_of(cfg) {
                    m.insert("pid".into(), json!(pid));
                }
                if let Some(t) = cfg["target"].as_str().filter(|_| pid_of(cfg).is_none()) {
                    m.insert("target".into(), json!(t));
                }
                if !program.is_empty() && cfg["target"].as_str() != Some(&program) {
                    m.insert("program".into(), json!(program));
                }
            } else {
                m.insert("program".into(), json!(program));
                m.insert("args".into(), json!(args));
                m.insert("cwd".into(), json!(cwd));
                if !env.is_empty() {
                    m.insert("env".into(), env_object(&env));
                }
                m.insert("stopAtBeginningOfMainSubprogram".into(), json!(stop));
            }
            Value::Object(m)
        }
        "lldb" => {
            for k in ["environment", "MIMode", "miDebuggerPath", "setupCommands", "externalConsole", "stopAtEntry", "type", "name", "request"] {
                base.remove(k);
            }
            if attach {
                if let Some(pid) = pid_of(cfg) {
                    base.remove("processId");
                    base.insert("pid".into(), json!(pid));
                }
            } else {
                base.insert("program".into(), json!(program));
                base.insert("args".into(), json!(args));
                base.insert("cwd".into(), json!(cwd));
                base.insert("env".into(), json!(env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()));
                base.insert("stopOnEntry".into(), json!(stop));
            }
            Value::Object(base)
        }
        "debugpy" => {
            base.insert("type".into(), json!("debugpy"));
            if !attach {
                base.insert("args".into(), json!(args));
                base.insert("cwd".into(), json!(cwd));
                base.insert("env".into(), env_object(&env));
                // output comes back as events (there is no terminal to run it in)
                base.insert("console".into(), json!("internalConsole"));
                base.insert("redirectOutput".into(), json!(true));
                if !base.contains_key("python") {
                    base.insert("python".into(), json!(python_for(project, cfg)));
                }
            } else if let Some(pid) = pid_of(cfg) {
                base.insert("processId".into(), json!(pid));
            }
            Value::Object(base)
        }
        "delve" => {
            base.insert("type".into(), json!("go"));
            if attach {
                base.entry("mode").or_insert(json!("local"));
                if let Some(pid) = pid_of(cfg) {
                    base.insert("processId".into(), json!(pid));
                }
            } else {
                base.entry("mode").or_insert(json!("debug"));
                if program.is_empty() {
                    base.insert("program".into(), json!(project));
                }
                base.insert("args".into(), json!(args));
                base.insert("cwd".into(), json!(cwd));
                base.insert("env".into(), env_object(&env));
                base.insert("stopOnEntry".into(), json!(stop));
            }
            Value::Object(base)
        }
        "jsdebug" => {
            base.insert("type".into(), json!("pwa-node"));
            if !attach {
                base.insert("args".into(), json!(args));
                base.insert("cwd".into(), json!(cwd));
                base.insert("env".into(), env_object(&env));
                base.insert("console".into(), json!("internalConsole"));
                base.entry("outputCapture").or_insert(json!("std"));
            }
            Value::Object(base)
        }
        _ => Value::Object(base),
    }
}

/// The adapter id given in `initialize` (some adapters check it).
pub fn adapter_id(key: &str) -> &'static str {
    match key {
        "gdb" => "gdb",
        "lldb" => "lldb-dap",
        "debugpy" => "debugpy",
        "delve" => "go",
        "jsdebug" => "pwa-node",
        _ => "neximus",
    }
}

/// The REPL of gdb runs gdb commands: an expression is evaluated as a watch when the command is unknown.
pub fn repl_retry_as_watch(key: &str, error: &str) -> bool {
    key == "gdb" && (error.contains("Undefined command") || error.contains("Ambiguous command"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_map_to_adapters() {
        assert_eq!(for_config(&json!({"type": "cppdbg"})).unwrap(), "gdb");
        assert_eq!(for_config(&json!({"type": "cppdbg", "MIMode": "lldb"})).unwrap(), "lldb");
        assert_eq!(for_config(&json!({"type": "lldb"})).unwrap(), "lldb");
        assert_eq!(for_config(&json!({"type": "gdb"})).unwrap(), "gdb");
        assert_eq!(for_config(&json!({"type": "python"})).unwrap(), "debugpy");
        assert_eq!(for_config(&json!({"type": "debugpy"})).unwrap(), "debugpy");
        assert_eq!(for_config(&json!({"type": "go"})).unwrap(), "delve");
        assert_eq!(for_config(&json!({"type": "node"})).unwrap(), "jsdebug");
        assert_eq!(for_config(&json!({"type": "pwa-node"})).unwrap(), "jsdebug");
        assert!(for_config(&json!({"type": "cppvsdbg"})).is_err());
        assert!(for_config(&json!({"type": "chrome"})).is_err());
    }

    #[test]
    fn gdb_repl_expressions() {
        assert!(repl_retry_as_watch("gdb", "Undefined command: \"a+b\".  Try \"help\"."));
        assert!(repl_retry_as_watch("gdb", "Ambiguous command \"a * 10\": actions, add-auto-load-safe-path"));
        assert!(!repl_retry_as_watch("gdb", "No symbol \"zz\" in current context."));
        assert!(!repl_retry_as_watch("lldb", "Undefined command"));
    }

    #[test]
    fn gdb_versions() {
        assert_eq!(gdb_major("GNU gdb (GDB) 18.1"), Some(18));
        assert_eq!(gdb_major("GNU gdb (Ubuntu 12.1-0ubuntu1~22.04) 12.1"), Some(12));
        assert_eq!(gdb_major("GNU gdb (GDB) Fedora Linux 14.2-1.fc40"), Some(14));
    }

    #[test]
    fn words_and_env_files() {
        assert_eq!(split_words(r#"a "b c" 'd e' f\ g"#), vec!["a", "b c", "d e", "f g"]);
        assert_eq!(split_words("  "), Vec::<String>::new());
        assert_eq!(split_words(r#""""#), vec![""]);
        let env = parse_env_file("# x\nexport A=1\nB=\"two words\"\n\nC='3'\nbad line\n");
        assert_eq!(env, vec![("A".into(), "1".into()), ("B".into(), "two words".into()), ("C".into(), "3".into())]);
    }

    #[test]
    fn cppdbg_becomes_gdb_arguments() {
        let cfg = json!({
            "name": "C", "type": "cppdbg", "request": "launch", "program": "/p/app", "args": ["-v", "x y"],
            "cwd": "/p", "stopAtEntry": true, "environment": [{"name": "A", "value": "1"}], "MIMode": "gdb",
            "setupCommands": [{"text": "-enable-pretty-printing"}], "preLaunchTask": "build"
        });
        let a = request_args("gdb", &cfg, "/p");
        assert_eq!(a, json!({"program": "/p/app", "args": ["-v", "x y"], "cwd": "/p", "env": {"A": "1"}, "stopAtBeginningOfMainSubprogram": true}));
        let a = request_args("lldb", &cfg, "/p");
        assert_eq!(a["env"], json!(["A=1"]));
        assert_eq!(a["stopOnEntry"], true);
        assert!(a.get("setupCommands").is_none() && a.get("MIMode").is_none() && a.get("preLaunchTask").is_none());
        // attach by pid, as a string from a pick
        let a = request_args("gdb", &json!({"type": "cppdbg", "request": "attach", "processId": "4242", "program": "/p/app"}), "/p");
        assert_eq!(a, json!({"pid": 4242, "program": "/p/app"}));
    }

    #[test]
    fn python_go_node_keep_their_own_keys() {
        let cfg = json!({"name": "Py", "type": "python", "request": "launch", "module": "pkg.main", "justMyCode": false, "env": {"X": "1"}, "python": "/v/bin/python"});
        let a = request_args("debugpy", &cfg, "/p");
        assert_eq!(a["type"], "debugpy");
        assert_eq!(a["module"], "pkg.main");
        assert_eq!(a["justMyCode"], false);
        assert_eq!(a["console"], "internalConsole");
        assert_eq!(a["cwd"], "/p");
        assert_eq!(a["env"], json!({"X": "1"}));
        let a = request_args("delve", &json!({"type": "go", "request": "launch", "buildFlags": "-tags=x"}), "/p");
        assert_eq!(a["mode"], "debug");
        assert_eq!(a["program"], "/p");
        assert_eq!(a["buildFlags"], "-tags=x");
        let a = request_args("jsdebug", &json!({"type": "node", "request": "launch", "program": "/p/i.js", "args": "--port 3"}), "/p");
        assert_eq!(a["type"], "pwa-node");
        assert_eq!(a["args"], json!(["--port", "3"]));
    }
}
