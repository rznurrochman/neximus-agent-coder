//! VS Code launch configurations: .vscode/launch.json of a project (JSON with comments), its variables
//! (${workspaceFolder}, ${file}, ${env:X}, ${userHome}...), the preLaunchTask of .vscode/tasks.json, templates for
//! a new configuration and the configurations offered when a project has no launch.json.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::jsonc;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// What the variables stand for.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub workspace: String,
    /// the file open in the source pane ("" = none)
    pub file: String,
    pub line: usize,
    pub selected: String,
    pub home: String,
}

impl Ctx {
    pub fn new(workspace: &str, file: &str) -> Ctx {
        Ctx { workspace: workspace.trim_end_matches('/').to_string(), file: file.to_string(), line: 0, selected: String::new(), home: crate::store::home().to_string_lossy().into_owned() }
    }

    fn var(&self, name: &str) -> Option<String> {
        let f = Path::new(&self.file);
        let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let rel = f.strip_prefix(&self.workspace).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| self.file.clone());
        Some(match name {
            "workspaceFolder" | "workspaceRoot" => self.workspace.clone(),
            "workspaceFolderBasename" => Path::new(&self.workspace).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            "file" => self.file.clone(),
            "fileBasename" => f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            "fileBasenameNoExtension" => stem(f),
            "fileExtname" => f.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default(),
            "fileDirname" => f.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "fileDirnameBasename" => f.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            "relativeFile" => rel,
            "relativeFileDirname" => Path::new(&rel).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "fileWorkspaceFolder" => self.workspace.clone(),
            "cwd" => self.workspace.clone(),
            "userHome" => self.home.clone(),
            "lineNumber" => self.line.to_string(),
            "selectedText" => self.selected.clone(),
            "pathSeparator" | "/" => "/".into(),
            "execPath" => crate::os::exe().to_string_lossy().into_owned(),
            "defaultBuildTask" => String::new(),
            _ => {
                if let Some(e) = name.strip_prefix("env:") {
                    return Some(std::env::var(e).unwrap_or_default());
                }
                if let Some(w) = name.strip_prefix("workspaceFolder:") {
                    // a folder of a multi-root workspace: the sibling folder of that name
                    let _ = w;
                    return Some(self.workspace.clone());
                }
                return None;
            }
        })
    }
}

/// Replaces the variables of one text. Unknown ones (${command:pickProcess}, ${input:x}) stay and are listed.
pub fn subst_str(s: &str, ctx: &Ctx, unresolved: &mut Vec<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find('}') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let name = &after[..j];
        match ctx.var(name) {
            Some(v) => out.push_str(&v),
            None => {
                if !unresolved.iter().any(|u| u == name) {
                    unresolved.push(name.to_string());
                }
                out.push_str(&rest[i..i + 3 + j]);
            }
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    out
}

/// Replaces the variables in every text of a value (keys stay).
pub fn substitute(v: &Value, ctx: &Ctx, unresolved: &mut Vec<String>) -> Value {
    match v {
        Value::String(s) => Value::String(subst_str(s, ctx, unresolved)),
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute(x, ctx, unresolved)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), substitute(x, ctx, unresolved))).collect()),
        other => other.clone(),
    }
}

/// The "linux" block of a configuration merged over it (VS Code's per-platform keys).
pub fn platform(cfg: &Value) -> Value {
    let mut c = cfg.clone();
    if let (Some(m), Some(l)) = (c.as_object_mut(), cfg["linux"].as_object()) {
        for (k, v) in l {
            m.insert(k.clone(), v.clone());
        }
        m.remove("linux");
        m.remove("windows");
        m.remove("osx");
    }
    c
}

pub fn launch_path(project: &str) -> PathBuf {
    Path::new(project).join(".vscode/launch.json")
}

/// The configurations of a project's launch.json: Ok(empty) when there is none, Err when it cannot be read.
pub fn load(project: &str) -> Result<Vec<Value>, String> {
    let p = launch_path(project);
    let Ok(text) = crate::os::fs::read_to_string(&p) else { return Ok(vec![]) };
    let v = jsonc::parse(&text).map_err(|e| format!(".vscode/launch.json: {e}"))?;
    Ok(v["configurations"].as_array().cloned().unwrap_or_default().into_iter().filter(|c| c.is_object()).collect())
}

/// Adds (index None) or replaces a configuration in the project's launch.json, keeping its comments.
pub fn save(project: &str, index: Option<usize>, cfg: &Value) -> Result<(), String> {
    let p = launch_path(project);
    let text = crate::os::fs::read_to_string(&p).unwrap_or_default();
    let out = match index {
        Some(i) => jsonc::replace_config(&text, i, cfg)?,
        None => jsonc::insert_config(&text, cfg)?,
    };
    jsonc::parse(&out)?;
    if let Some(d) = p.parent() {
        crate::os::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    crate::os::fs::write(&p, out).map_err(|e| format!("{}: {e}", p.display()))
}

/// A task of .vscode/tasks.json as a command to run: (command line, cwd), or why not.
pub fn find_task(project: &str, label: &str, ctx: &Ctx) -> Result<(String, String), String> {
    let p = Path::new(project).join(".vscode/tasks.json");
    let text = crate::os::fs::read_to_string(&p).map_err(|_| format!("the task \"{label}\" is not in .vscode/tasks.json (there is no tasks.json)"))?;
    let v = jsonc::parse(&text).map_err(|e| format!(".vscode/tasks.json: {e}"))?;
    let tasks = v["tasks"].as_array().cloned().unwrap_or_default();
    let t = tasks
        .iter()
        .find(|t| t["label"].as_str() == Some(label) || t["taskName"].as_str() == Some(label))
        .ok_or(format!("the task \"{label}\" is not in .vscode/tasks.json"))?;
    let t = platform(t);
    let kind = t["type"].as_str().unwrap_or("shell");
    if kind != "shell" && kind != "process" {
        return Err(format!("the task \"{label}\" is of type \"{kind}\": only shell and process tasks can run here"));
    }
    let mut un = Vec::new();
    let t = substitute(&t, ctx, &mut un);
    let cmd = t["command"].as_str().ok_or(format!("the task \"{label}\" has no command"))?;
    let args: Vec<String> = t["args"].as_array().map(|a| a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x["value"].as_str().unwrap_or("").to_string())).collect()).unwrap_or_default();
    let line = std::iter::once(cmd.to_string()).chain(args.iter().map(|a| if a.contains([' ', '"', '\'', '$']) { format!("'{}'", a.replace('\'', "'\\''")) } else { a.clone() })).collect::<Vec<_>>().join(" ");
    let cwd = t["options"]["cwd"].as_str().unwrap_or(project).to_string();
    Ok((line, cwd))
}

/// The templates of "New configuration": (label, configuration).
pub fn templates() -> Vec<(&'static str, Value)> {
    vec![
        ("C / C++ (gdb)", json!({"name": "Debug program (gdb)", "type": "cppdbg", "request": "launch", "program": "${workspaceFolder}/a.out", "args": [], "cwd": "${workspaceFolder}", "stopAtEntry": false, "MIMode": "gdb"})),
        ("C / C++ / Rust (lldb)", json!({"name": "Debug program (lldb)", "type": "lldb", "request": "launch", "program": "${workspaceFolder}/target/debug/${workspaceFolderBasename}", "args": [], "cwd": "${workspaceFolder}"})),
        ("Python file", json!({"name": "Python: current file", "type": "debugpy", "request": "launch", "program": "${file}", "args": [], "cwd": "${workspaceFolder}", "justMyCode": true})),
        ("Python module", json!({"name": "Python: module", "type": "debugpy", "request": "launch", "module": "main", "args": [], "cwd": "${workspaceFolder}"})),
        ("Go package", json!({"name": "Go: package", "type": "go", "request": "launch", "mode": "debug", "program": "${workspaceFolder}", "args": []})),
        ("Node.js program", json!({"name": "Node: program", "type": "node", "request": "launch", "program": "${workspaceFolder}/index.js", "args": [], "cwd": "${workspaceFolder}"})),
        ("Attach to a process (gdb)", json!({"name": "Attach (gdb)", "type": "cppdbg", "request": "attach", "processId": "${command:pickProcess}", "program": "${workspaceFolder}/a.out"})),
        ("Attach to a debugpy server", json!({"name": "Python: attach", "type": "debugpy", "request": "attach", "connect": {"host": "127.0.0.1", "port": 5678}})),
    ]
}

/// Configurations offered when a project has no launch.json: what its files suggest, and the open file.
pub fn suggested(project: &str, open_file: &str) -> Vec<Value> {
    let p = Path::new(project);
    let base = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = Vec::new();
    let ext = Path::new(open_file).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ext == "py" {
        out.push(json!({"name": "Python: current file", "type": "debugpy", "request": "launch", "program": "${file}", "cwd": "${workspaceFolder}"}));
    }
    if ext == "js" || ext == "mjs" || ext == "cjs" {
        out.push(json!({"name": "Node: current file", "type": "node", "request": "launch", "program": "${file}", "cwd": "${workspaceFolder}"}));
    }
    if p.join("Cargo.toml").nx_exists() {
        out.push(json!({"name": format!("Rust: target/debug/{base}"), "type": "cppdbg", "request": "launch", "program": format!("${{workspaceFolder}}/target/debug/{base}"), "cwd": "${workspaceFolder}"}));
    }
    if p.join("go.mod").nx_exists() {
        out.push(json!({"name": "Go: package", "type": "go", "request": "launch", "mode": "debug", "program": "${workspaceFolder}"}));
    }
    for main in ["main.py", "app.py", "manage.py", "__main__.py"] {
        if p.join(main).nx_exists() && !open_file.ends_with(main) {
            out.push(json!({"name": format!("Python: {main}"), "type": "debugpy", "request": "launch", "program": format!("${{workspaceFolder}}/{main}"), "cwd": "${workspaceFolder}"}));
        }
    }
    if p.join("package.json").nx_exists() {
        let main = crate::os::fs::read_to_string(p.join("package.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v["main"].as_str().map(String::from)).unwrap_or_else(|| "index.js".into());
        if p.join(&main).nx_exists() {
            out.push(json!({"name": format!("Node: {main}"), "type": "node", "request": "launch", "program": format!("${{workspaceFolder}}/{main}"), "cwd": "${workspaceFolder}"}));
        }
    }
    if (ext == "c" || ext == "cpp" || ext == "cc") && !open_file.is_empty() {
        out.push(json!({"name": "C: program of this file", "type": "cppdbg", "request": "launch", "program": "${fileDirname}/${fileBasenameNoExtension}", "cwd": "${workspaceFolder}"}));
    }
    out
}


/// The processes of this user: (pid, command line), newest first. For "attach" and ${command:pickProcess}.
pub fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for (pid, raw) in crate::os::own_processes() {
        let cmd = raw.split(|c| *c == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>().join(" ");
        if cmd.is_empty() {
            continue;
        }
        out.push((pid, cmd));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx { workspace: "/home/u/proj".into(), file: "/home/u/proj/src/main.py".into(), line: 7, selected: "x".into(), home: "/home/u".into() }
    }

    #[test]
    fn variables_are_replaced() {
        std::env::set_var("NX_DEBUG_TEST_VAR", "hello");
        let cfg = json!({
            "program": "${workspaceFolder}/build/${workspaceFolderBasename}",
            "args": ["${file}", "${relativeFile}", "${fileBasenameNoExtension}${fileExtname}", "${env:NX_DEBUG_TEST_VAR}", "${userHome}/x"],
            "cwd": "${fileDirname}",
            "processId": "${command:pickProcess}",
            "n": 3,
            "nested": {"a": ["${lineNumber}:${selectedText}"]}
        });
        let mut un = Vec::new();
        let v = substitute(&cfg, &ctx(), &mut un);
        assert_eq!(v["program"], "/home/u/proj/build/proj");
        assert_eq!(v["args"], json!(["/home/u/proj/src/main.py", "src/main.py", "main.py", "hello", "/home/u/x"]));
        assert_eq!(v["cwd"], "/home/u/proj/src");
        assert_eq!(v["processId"], "${command:pickProcess}");
        assert_eq!(v["n"], 3);
        assert_eq!(v["nested"]["a"][0], "7:x");
        assert_eq!(un, vec!["command:pickProcess"]);
        // an unknown env var is empty, an unclosed one stays
        let mut un = Vec::new();
        assert_eq!(subst_str("${env:NX_NOPE_NOT_SET}|${workspaceFolder", &ctx(), &mut un), "|${workspaceFolder");
    }

    #[test]
    fn own_process_is_listed() {
        let me = std::process::id();
        assert!(processes().iter().any(|p| p.0 == me));
    }

    #[test]
    fn linux_block_wins() {
        let c = platform(&json!({"program": "a", "linux": {"program": "b"}, "windows": {"program": "c.exe"}}));
        assert_eq!(c, json!({"program": "b"}));
    }

    #[test]
    fn load_save_and_tasks() {
        let dir = std::env::temp_dir().join(format!("nxdbg-launch-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join(".vscode")).unwrap();
        let proj = dir.to_string_lossy().into_owned();
        assert!(load(&proj).unwrap().is_empty());
        crate::os::fs::write(dir.join(".vscode/launch.json"), "{\n  // mine\n  \"configurations\": [\n    {\"name\": \"A\", \"type\": \"cppdbg\", \"request\": \"launch\",},\n  ],\n}\n").unwrap();
        assert_eq!(load(&proj).unwrap().len(), 1);
        save(&proj, None, &json!({"name": "B", "type": "debugpy", "request": "launch"})).unwrap();
        save(&proj, Some(0), &json!({"name": "A2", "type": "cppdbg", "request": "launch"})).unwrap();
        let c = load(&proj).unwrap();
        assert_eq!(c.iter().map(|c| c["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["A2", "B"]);
        assert!(crate::os::fs::read_to_string(dir.join(".vscode/launch.json")).unwrap().contains("// mine"));
        crate::os::fs::write(dir.join(".vscode/tasks.json"), r#"{"version": "2.0.0", "tasks": [{"label": "build", "type": "shell", "command": "gcc", "args": ["-g", "${workspaceFolder}/a b.c"],},]}"#).unwrap();
        let (line, cwd) = find_task(&proj, "build", &Ctx::new(&proj, "")).unwrap();
        assert_eq!(line, format!("gcc -g '{proj}/a b.c'"));
        assert_eq!(cwd, proj);
        assert!(find_task(&proj, "nope", &Ctx::new(&proj, "")).is_err());
        crate::os::fs::write(dir.join(".vscode/launch.json"), "{ \"configurations\": [ { ] }").unwrap();
        assert!(load(&proj).is_err());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
