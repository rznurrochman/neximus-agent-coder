//! Format Document / Format Selection (the editor's right-click menu; never automatic) with the formatter of the
//! language: the project's Prettier (its version and its .prettierrc), rustfmt, gofmt, dart format, ruff or black,
//! php-cs-fixer, clang-format, shfmt. The text goes to the tool's standard input and the formatted text comes back
//! on its standard output; the file on disk is not touched. A language without one of these is left to its
//! language server (`Choice::UseLsp`); a missing Prettier / rustfmt / ruff is named with how to install it.
use crate::os::posix::libc;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// How long a formatter may take before it is stopped.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// The start of the error when a tool cannot format only a selection: the app then asks the language server
/// (rangeFormatting).
pub const NO_RANGE: &str = "Format Selection is not supported by ";

/// The formatter of a file.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    /// Prettier: the project's node_modules/.bin/prettier, else one on the PATH
    Prettier { bin: PathBuf },
    /// another tool, with its arguments for a whole document (`run` adds those of a selection)
    Tool { name: String, bin: PathBuf, args: Vec<String> },
    /// no formatter here: ask the language server (textDocument/formatting)
    UseLsp,
    /// the formatter of this language is not installed: the tool and how to install it
    Missing { tool: String, hint: String },
}

const PRETTIER: &[&str] = &[
    "js",
    "jsx",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "mts",
    "cts",
    "css",
    "scss",
    "less",
    "html",
    "htm",
    "vue",
    "json",
    "jsonc",
    "json5",
    "yaml",
    "yml",
    "md",
    "markdown",
    "mdx",
    "graphql",
    "gql",
    "handlebars",
    "hbs",
];
/// Prettier formats these only with a plugin installed in the project.
const PRETTIER_PLUGINS: &[(&str, &str)] = &[("svelte", "prettier-plugin-svelte"), ("astro", "prettier-plugin-astro")];
const CLANG: &[&str] = &["c", "h", "cc", "cpp", "cxx", "c++", "hpp", "hh", "hxx", "h++", "m", "mm", "ino", "java", "cs", "proto"];
const SHELL: &[&str] = &["sh", "bash", "mksh", "bats"];

/// The folders searched for a formatter: the PATH, then the usual places of user installs (~/.local/bin, cargo,
/// bun, npm's global folder, Go, the Flutter SDK).
pub fn search_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| !d.as_os_str().is_empty()).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for d in [".local/bin", ".cargo/bin", ".bun/bin", ".npm-global/bin", "go/bin", "development/flutter/bin", "flutter/bin", "snap/flutter/common/flutter/bin", ".pub-cache/bin"] {
            v.push(home.join(d));
        }
    }
    if let Some(f) = std::env::var_os("FLUTTER_ROOT") {
        v.push(PathBuf::from(f).join("bin"));
    }
    v
}

fn executable(p: &Path) -> bool {
    use crate::os::posix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The first executable `name` in `dirs`.
pub fn find_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| executable(p))
}

/// The folders from the file's folder up to the project root (both included); for a file outside the project, its
/// folder and a few above it.
fn upwards(path: &Path, root: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let inside = path.starts_with(root);
    let mut d = path.parent();
    while let Some(dir) = d {
        v.push(dir.to_path_buf());
        if (inside && dir == root) || (!inside && v.len() >= 6) {
            break;
        }
        d = dir.parent();
    }
    v
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default()
}

/// The edition of the nearest Cargo.toml (following `edition.workspace = true` up to the workspace), else 2021.
pub fn rust_edition(path: &Path, root: &Path) -> String {
    for dir in upwards(path, root) {
        let Ok(toml) = std::fs::read_to_string(dir.join("Cargo.toml")) else { continue };
        for line in toml.lines() {
            let t = line.trim();
            if let Some(r) = t.strip_prefix("edition") {
                let r = r.trim_start();
                if r.starts_with(".workspace") || r.starts_with('.') {
                    break;
                }
                if let Some(v) = r.strip_prefix('=') {
                    let v = v.trim().trim_matches(['"', '\'']);
                    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                        return v.to_string();
                    }
                }
            }
        }
    }
    "2021".to_string()
}

/// The formatter of a file of a project (looking at this machine's PATH and user folders).
pub fn formatter_for(path: &Path, project_root: &Path) -> Choice {
    formatter_for_in(path, project_root, &search_dirs())
}

/// The same, with the folders to search for installed tools given (tests).
pub fn formatter_for_in(path: &Path, root: &Path, dirs: &[PathBuf]) -> Choice {
    let ext = ext_of(path);
    let up = upwards(path, root);
    let p = path.to_string_lossy().into_owned();
    let tool = |name: &str, bin: PathBuf, args: Vec<String>| Choice::Tool { name: name.to_string(), bin, args };
    let plugin = PRETTIER_PLUGINS.iter().find(|(e, _)| *e == ext);
    if PRETTIER.contains(&ext.as_str()) || plugin.is_some() {
        if let Some((_, pkg)) = plugin {
            if !up.iter().any(|d| d.join("node_modules").join(pkg).is_dir()) {
                return Choice::UseLsp;
            }
        }
        if let Some(bin) = up.iter().map(|d| d.join("node_modules/.bin/prettier")).find(|b| executable(b)) {
            return Choice::Prettier { bin };
        }
        if let Some(bin) = find_in("prettier", dirs) {
            return Choice::Prettier { bin };
        }
        return Choice::Missing { tool: "prettier".into(), hint: "npm i -g prettier".into() };
    }
    match ext.as_str() {
        "rs" => {
            let Some(bin) = find_in("rustfmt", dirs) else {
                return Choice::Missing { tool: "rustfmt".into(), hint: "rustup component add rustfmt".into() };
            };
            let mut args = vec!["--emit".to_string(), "stdout".into(), "--edition".into(), rust_edition(path, root)];
            if let Some(cfg) = up.iter().flat_map(|d| [d.join("rustfmt.toml"), d.join(".rustfmt.toml")]).find(|f| f.is_file()) {
                args.push("--config-path".into());
                args.push(cfg.to_string_lossy().into_owned());
            }
            tool("rustfmt", bin, args)
        }
        "go" => find_in("gofmt", dirs).map(|bin| tool("gofmt", bin, vec![])).unwrap_or(Choice::UseLsp),
        "dart" => find_in("dart", dirs).map(|bin| tool("dart", bin, vec!["format".into(), format!("--stdin-name={p}")])).unwrap_or(Choice::UseLsp),
        "py" | "pyi" => {
            if let Some(bin) = find_in("ruff", dirs) {
                return tool("ruff", bin, vec!["format".into(), "--stdin-filename".into(), p, "-".into()]);
            }
            if let Some(bin) = find_in("black", dirs) {
                return tool("black", bin, vec!["-q".into(), "--stdin-filename".into(), p, "-".into()]);
            }
            Choice::Missing { tool: "ruff".into(), hint: "pip install ruff   (or: pipx install ruff)".into() }
        }
        "php" => {
            let bin = up.iter().map(|d| d.join("vendor/bin/php-cs-fixer")).find(|b| executable(b)).or_else(|| find_in("php-cs-fixer", dirs));
            let Some(bin) = bin else { return Choice::UseLsp };
            let mut args = vec!["fix".to_string(), "--quiet".into(), "--using-cache=no".into(), "--no-interaction".into()];
            if let Some(cfg) = up.iter().flat_map(|d| [".php-cs-fixer.php", ".php-cs-fixer.dist.php", ".php_cs", ".php_cs.dist"].map(|n| d.join(n))).find(|f| f.is_file()) {
                args.push(format!("--config={}", cfg.to_string_lossy()));
            }
            tool("php-cs-fixer", bin, args)
        }
        e if CLANG.contains(&e) => find_in("clang-format", dirs).map(|bin| tool("clang-format", bin, vec![format!("--assume-filename={p}")])).unwrap_or(Choice::UseLsp),
        e if SHELL.contains(&e) => find_in("shfmt", dirs).map(|bin| tool("shfmt", bin, vec!["--filename".into(), p])).unwrap_or(Choice::UseLsp),
        _ => Choice::UseLsp,
    }
}

/// Whether the tool can format a part of the text only (else a selection is formatted by the language server,
/// unless it is the whole text).
#[allow(dead_code)] // public API (tests, later callers)
pub fn supports_range(choice: &Choice) -> bool {
    match choice {
        Choice::Prettier { .. } => true,
        Choice::Tool { name, .. } => matches!(name.as_str(), "ruff" | "black" | "clang-format"),
        _ => false,
    }
}

fn floor_boundary(text: &str, i: usize) -> usize {
    let mut i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// (1-based line, 1-based column in characters) of a byte offset.
fn line_col(text: &str, off: usize) -> (usize, usize) {
    let before = &text[..off];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, col)
}

/// Formats `text`, the content of `path`, with the chosen tool: the whole text, or with `range` (byte offsets of a
/// selection) only that part when the tool can (Prettier counts in UTF-16 code units, ruff in lines and columns,
/// black in lines, clang-format in bytes). The answer is the whole text, formatted; the error is the tool's first
/// lines of complaint. The tool is stopped after `timeout`.
pub fn run(choice: &Choice, path: &Path, text: &str, range: Option<(usize, usize)>, timeout: Duration) -> Result<String, String> {
    let range = range.map(|(a, b)| {
        let (a, b) = (floor_boundary(text, a), floor_boundary(text, b));
        (a.min(b), a.max(b))
    });
    // a selection of the whole text (up to blank space) is the whole text
    let range = range.filter(|(a, b)| !(text[..*a].trim().is_empty() && text[*b..].trim().is_empty()));
    let p = path.to_string_lossy().into_owned();
    let dir = path.parent().filter(|d| d.is_dir()).map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
    match choice {
        Choice::UseLsp => Err("No formatter for this file: the language server formats it".into()),
        Choice::Missing { tool, hint } => Err(format!("{tool} is not installed ({hint})")),
        Choice::Prettier { bin } => {
            let mut args = vec!["--stdin-filepath".to_string(), p];
            if let Some((a, b)) = range {
                args.push(format!("--range-start={}", text[..a].encode_utf16().count()));
                args.push(format!("--range-end={}", text[..b].encode_utf16().count()));
            }
            // run from the project that holds this Prettier (its plugins resolve from there)
            let cwd = bin.parent().and_then(Path::parent).filter(|nm| nm.file_name().is_some_and(|n| n == "node_modules")).and_then(Path::parent).map(Path::to_path_buf).unwrap_or(dir);
            exec("prettier", bin, &args, &cwd, text, timeout)
        }
        Choice::Tool { name, bin, args } => {
            let mut args = args.clone();
            if let Some((a, b)) = range {
                match name.as_str() {
                    "ruff" => {
                        let (l1, c1) = line_col(text, a);
                        let (l2, c2) = line_col(text, b);
                        args.insert(1, format!("--range={l1}:{c1}-{l2}:{c2}"));
                    }
                    "black" => {
                        let (l1, _) = line_col(text, a);
                        let (l2, c2) = line_col(text, b);
                        // a selection that ends at the start of a line does not take that line
                        let l2 = if c2 == 1 && l2 > l1 { l2 - 1 } else { l2 };
                        args.insert(0, format!("--line-ranges={l1}-{l2}"));
                    }
                    "clang-format" => {
                        args.push(format!("--offset={a}"));
                        args.push(format!("--length={}", b - a));
                    }
                    _ => return Err(format!("{NO_RANGE}{name}")),
                }
            }
            if name == "php-cs-fixer" {
                return php_cs_fixer(bin, &args, &dir, text, timeout);
            }
            exec(name, bin, &args, &dir, text, timeout)
        }
    }
}

/// php-cs-fixer only fixes files: a copy in the temporary folder, fixed, read back.
fn php_cs_fixer(bin: &Path, args: &[String], cwd: &Path, text: &str, timeout: Duration) -> Result<String, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("nx-format-{}-{nanos}.php", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let mut a = args.to_vec();
    a.push(tmp.to_string_lossy().into_owned());
    let r = exec("php-cs-fixer", bin, &a, cwd, "", timeout).and_then(|_| std::fs::read_to_string(&tmp).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&tmp);
    r
}

/// The first lines of a complaint worth showing.
fn complaint(err: &[u8], out: &[u8]) -> Option<String> {
    let pick = |b: &[u8]| {
        let s = String::from_utf8_lossy(b);
        let lines: Vec<String> = s.lines().map(|l| l.trim_end().to_string()).filter(|l| !l.trim().is_empty()).take(8).collect();
        let j = lines.join("\n");
        (!j.is_empty()).then(|| if j.chars().count() > 800 { format!("{}…", j.chars().take(800).collect::<String>()) } else { j })
    };
    pick(err).or_else(|| pick(out))
}

/// Runs a formatter: the text on its standard input, its standard output back. Stopped (with what it started) after
/// `timeout`.
fn exec(name: &str, bin: &Path, args: &[String], cwd: &Path, input: &str, timeout: Duration) -> Result<String, String> {
    use crate::os::posix::process::CommandExt;
    let mut tries = 0;
    let mut child = loop {
        let r = std::process::Command::new(bin).args(args).current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn();
        match r {
            Ok(c) => break c,
            // "text file busy": a script written a moment ago, still open in another process being started
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("{name} ({}): {e}", bin.display())),
        }
    };
    let stdin = child.stdin.take();
    let input = input.to_string();
    std::thread::spawn(move || {
        if let Some(mut s) = stdin {
            let _ = s.write_all(input.as_bytes());
        }
    });
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut v);
            }
            v
        })
    };
    let out = read(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() > timeout => {
                // our child and what it started (its own process group)
                unsafe {
                    libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} did not answer in {} s and was stopped", timeout.as_secs_f32().round() as u64));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("{name}: {e}")),
        }
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if status.success() {
        return String::from_utf8(out).map_err(|_| format!("{name} answered with text that is not UTF-8"));
    }
    Err(complaint(&err, &out).unwrap_or_else(|| format!("{name} failed ({status})")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::posix::fs::PermissionsExt;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-code-format-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A fake tool: a shell script (written under another name and renamed, so it is never run while open).
    fn script(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let t = path.with_extension("tmp-write");
        std::fs::write(&t, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&t, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&t, path).unwrap();
    }

    /// Records its arguments and folder next to itself, and answers stdin in upper case.
    const UPPER: &str = "d=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$d/args.txt\"\npwd > \"$d/cwd.txt\"\ntr 'a-z' 'A-Z'";

    fn args_of(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("args.txt")).unwrap_or_default().lines().map(String::from).collect()
    }

    #[test]
    fn prettier_of_the_project_then_path_then_missing() {
        let root = tmp("prettier");
        let file = root.join("web/src/a.ts");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // nothing installed
        assert_eq!(formatter_for_in(&file, &root, &[]), Choice::Missing { tool: "prettier".into(), hint: "npm i -g prettier".into() });
        // one on the PATH
        let bindir = root.join("bin");
        script(&bindir.join("prettier"), UPPER);
        assert_eq!(formatter_for_in(&file, &root, std::slice::from_ref(&bindir)), Choice::Prettier { bin: bindir.join("prettier") });
        // the project's, in a folder between the file and the root
        let local = root.join("web/node_modules/.bin/prettier");
        script(&local, UPPER);
        let c = formatter_for_in(&file, &root, std::slice::from_ref(&bindir));
        assert_eq!(c, Choice::Prettier { bin: local.clone() });
        let out = run(&c, &file, "let a = 1;\n", None, TIMEOUT).unwrap();
        assert_eq!(out, "LET A = 1;\n");
        let nm = root.join("web/node_modules/.bin");
        assert_eq!(args_of(&nm), vec!["--stdin-filepath".to_string(), file.to_string_lossy().into_owned()]);
        assert_eq!(std::fs::read_to_string(nm.join("cwd.txt")).unwrap().trim(), root.join("web").to_string_lossy());
        // a selection: offsets in UTF-16 code units (é is 2 bytes / 1 unit, 😀 4 bytes / 2 units)
        let text = "é😀ab\ncd\n";
        run(&c, &file, text, Some((6, 8)), TIMEOUT).unwrap();
        assert_eq!(args_of(&nm)[2..], ["--range-start=3".to_string(), "--range-end=5".to_string()]);
        // the whole text selected: no range
        run(&c, &file, text, Some((0, text.len())), TIMEOUT).unwrap();
        assert_eq!(args_of(&nm).len(), 2);
        // other files of Prettier; Svelte only with its plugin
        assert!(matches!(formatter_for_in(&root.join("web/x.scss"), &root, &[]), Choice::Prettier { .. }));
        assert!(matches!(formatter_for_in(&root.join("web/x.yaml"), &root, &[]), Choice::Prettier { .. }));
        assert_eq!(formatter_for_in(&root.join("web/App.svelte"), &root, &[]), Choice::UseLsp);
        std::fs::create_dir_all(root.join("web/node_modules/prettier-plugin-svelte")).unwrap();
        assert!(matches!(formatter_for_in(&root.join("web/App.svelte"), &root, &[]), Choice::Prettier { .. }));
        assert!(supports_range(&c));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn errors_and_timeout() {
        let root = tmp("errors");
        let bin = root.join("bin");
        script(&bin.join("prettier"), "cat > /dev/null\necho '[error] a.ts: SyntaxError: Unexpected token (1:5)' >&2\necho '[error]   > 1 | let = ;' >&2\nexit 2");
        let c = formatter_for_in(&root.join("a.ts"), &root, std::slice::from_ref(&bin));
        let e = run(&c, &root.join("a.ts"), "let = ;", None, TIMEOUT).unwrap_err();
        assert!(e.starts_with("[error] a.ts: SyntaxError: Unexpected token (1:5)\n[error]   > 1 | let = ;"), "{e}");
        script(&bin.join("prettier"), "exec sleep 30");
        let t = Instant::now();
        let e = run(&c, &root.join("a.ts"), "x", None, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("did not answer"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(5));
        // a script that starts a child of its own: the whole group is stopped
        script(&bin.join("prettier"), "sleep 30 &\nwait");
        let t = Instant::now();
        assert!(run(&c, &root.join("a.ts"), "x", None, Duration::from_millis(300)).is_err());
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(run(&Choice::UseLsp, &root.join("a.txt"), "x", None, TIMEOUT).is_err());
        assert_eq!(run(&Choice::Missing { tool: "ruff".into(), hint: "pip install ruff".into() }, &root.join("a.py"), "x", None, TIMEOUT).unwrap_err(), "ruff is not installed (pip install ruff)");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rustfmt_edition_config_and_selection() {
        let root = tmp("rustfmt");
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"a\"]\n[workspace.package]\nedition = \"2018\"\n").unwrap();
        std::fs::create_dir_all(root.join("a/src")).unwrap();
        std::fs::write(root.join("a/Cargo.toml"), "[package]\nname = \"a\"\nedition.workspace = true\n").unwrap();
        let file = root.join("a/src/lib.rs");
        assert_eq!(rust_edition(&file, &root), "2018");
        std::fs::write(root.join("a/Cargo.toml"), "[package]\nname = \"a\"\nedition = \"2024\"\n").unwrap();
        assert_eq!(rust_edition(&file, &root), "2024");
        assert_eq!(rust_edition(&root.join("elsewhere/x.rs"), &root.join("elsewhere")), "2021");
        assert_eq!(formatter_for_in(&file, &root, &[]), Choice::Missing { tool: "rustfmt".into(), hint: "rustup component add rustfmt".into() });
        let bin = root.join("bin");
        script(&bin.join("rustfmt"), UPPER);
        std::fs::write(root.join("rustfmt.toml"), "max_width = 80\n").unwrap();
        let c = formatter_for_in(&file, &root, std::slice::from_ref(&bin));
        let cfg = root.join("rustfmt.toml").to_string_lossy().into_owned();
        assert_eq!(c, Choice::Tool { name: "rustfmt".into(), bin: bin.join("rustfmt"), args: vec!["--emit".into(), "stdout".into(), "--edition".into(), "2024".into(), "--config-path".into(), cfg] });
        let text = "fn a() {}\nfn b() {}\n";
        let e = run(&c, &file, text, Some((0, 9)), TIMEOUT).unwrap_err();
        assert_eq!(e, format!("{NO_RANGE}rustfmt"));
        assert!(!supports_range(&c));
        assert_eq!(run(&c, &file, text, Some((0, text.len() - 1)), TIMEOUT).unwrap(), "FN A() {}\nFN B() {}\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_rustfmt_and_gofmt_on_literal_text() {
        let root = tmp("real");
        let dirs = vec![PathBuf::from("/usr/bin")];
        if find_in("rustfmt", &dirs).is_some() {
            std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"x\"\nedition = \"2021\"\n").unwrap();
            let c = formatter_for_in(&root.join("src/lib.rs"), &root, &dirs);
            assert_eq!(run(&c, &root.join("src/lib.rs"), "fn  main(){let x=1;}", None, TIMEOUT).unwrap(), "fn main() {\n    let x = 1;\n}\n");
            let e = run(&c, &root.join("src/lib.rs"), "fn  main({", None, TIMEOUT).unwrap_err();
            assert!(e.contains("unclosed delimiter"), "{e}");
        }
        if find_in("gofmt", &dirs).is_some() {
            let c = formatter_for_in(&root.join("main.go"), &root, &dirs);
            assert_eq!(run(&c, &root.join("main.go"), "package main\nfunc  main(){}\n", None, TIMEOUT).unwrap(), "package main\n\nfunc main() {}\n");
        }
        assert_eq!(formatter_for_in(&root.join("main.go"), &root, &[]), Choice::UseLsp);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn python_php_clang_shell_dart_choices() {
        let root = tmp("others");
        let bin = root.join("bin");
        let dirs = std::slice::from_ref(&bin);
        let py = root.join("pkg/m.py");
        assert!(matches!(formatter_for_in(&py, &root, &[]), Choice::Missing { ref tool, .. } if tool == "ruff"));
        // black (lines) when there is no ruff
        script(&bin.join("black"), UPPER);
        let c = formatter_for_in(&py, &root, dirs);
        assert!(matches!(c, Choice::Tool { ref name, .. } if name == "black"));
        let text = "a = 1\nb = 2\nc = 3\n";
        assert_eq!(run(&c, &py, text, Some((6, 12)), TIMEOUT).unwrap(), "A = 1\nB = 2\nC = 3\n");
        assert_eq!(args_of(&bin), vec!["--line-ranges=2-2".to_string(), "-q".into(), "--stdin-filename".into(), py.to_string_lossy().into_owned(), "-".into()]);
        // ruff first, with a range in lines and columns
        script(&bin.join("ruff"), UPPER);
        let c = formatter_for_in(&py, &root, dirs);
        run(&c, &py, "é = 1\nb = 2\n", Some((7, 11)), TIMEOUT).unwrap();
        assert_eq!(args_of(&bin), vec!["format".to_string(), "--range=2:1-2:5".into(), "--stdin-filename".into(), py.to_string_lossy().into_owned(), "-".into()]);
        // clang-format: bytes
        script(&bin.join("clang-format"), UPPER);
        let java = root.join("A.java");
        let c = formatter_for_in(&java, &root, dirs);
        run(&c, &java, "class A {}\nclass B {}\n", Some((11, 21)), TIMEOUT).unwrap();
        assert_eq!(args_of(&bin), vec![format!("--assume-filename={}", java.to_string_lossy()), "--offset=11".into(), "--length=10".into()]);
        assert_eq!(formatter_for_in(&root.join("a.cpp"), &root, &[]), Choice::UseLsp);
        // shfmt, dart
        assert_eq!(formatter_for_in(&root.join("x.sh"), &root, &[]), Choice::UseLsp);
        script(&bin.join("shfmt"), UPPER);
        assert!(matches!(formatter_for_in(&root.join("x.sh"), &root, dirs), Choice::Tool { ref name, .. } if name == "shfmt"));
        script(&bin.join("dart"), UPPER);
        let d = root.join("lib/main.dart");
        let c = formatter_for_in(&d, &root, dirs);
        assert_eq!(c, Choice::Tool { name: "dart".into(), bin: bin.join("dart"), args: vec!["format".into(), format!("--stdin-name={}", d.to_string_lossy())] });
        assert_eq!(run(&c, &d, "void main() {}", None, TIMEOUT).unwrap(), "VOID MAIN() {}");
        assert_eq!(run(&c, &d, "void main() {}\nvoid b() {}", Some((0, 5)), TIMEOUT).unwrap_err(), format!("{NO_RANGE}dart"));
        // php-cs-fixer: the project's, its config, on a copy of the text
        let php = root.join("app/A.php");
        assert_eq!(formatter_for_in(&php, &root, &[]), Choice::UseLsp);
        script(
            &root.join("vendor/bin/php-cs-fixer"),
            "for last; do :; done\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args.txt\"\ntr 'a-z' 'A-Z' < \"$last\" > \"$last.t\" && mv \"$last.t\" \"$last\"",
        );
        std::fs::write(root.join(".php-cs-fixer.dist.php"), "<?php return 1;").unwrap();
        let c = formatter_for_in(&php, &root, &[]);
        assert_eq!(run(&c, &php, "<?php echo 1;", None, TIMEOUT).unwrap(), "<?PHP ECHO 1;");
        let a = args_of(&root.join("vendor/bin"));
        assert_eq!(a[..5], ["fix".to_string(), "--quiet".into(), "--using-cache=no".into(), "--no-interaction".into(), format!("--config={}", root.join(".php-cs-fixer.dist.php").to_string_lossy())]);
        assert!(!Path::new(&a[5]).exists(), "the copy is removed");
        // the rest: the language server
        assert_eq!(formatter_for_in(&root.join("notes.txt"), &root, dirs), Choice::UseLsp);
        assert_eq!(formatter_for_in(&root.join("Main.kt"), &root, dirs), Choice::UseLsp);
        let _ = std::fs::remove_dir_all(&root);
    }
}
