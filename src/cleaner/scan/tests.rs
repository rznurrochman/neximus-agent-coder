//! The scan on fake project trees under the temp folder: every kind with and without its marker, and every guard.
use super::*;
use std::time::{Duration, SystemTime};

struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Tree {
        let d = std::env::temp_dir().join(format!("nx-clean-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tree(d.canonicalize().unwrap())
    }
    fn file(&self, rel: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"0123456789").unwrap();
        p
    }
    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn all_kinds() -> BTreeSet<Kind> {
    super::super::KINDS.iter().copied().collect()
}

fn original_kinds() -> BTreeSet<Kind> {
    super::super::KINDS.iter().copied().filter(|k| k.original()).collect()
}

fn run(root: &Path, kinds: BTreeSet<Kind>, days: u32, incremental: bool, procs: &[Proc], now: f64) -> Found {
    let p = Params { roots: vec![root.to_path_buf()], days, kinds, incremental };
    scan_with(&p, procs, now, Path::new("/nonexistent-home"), &AtomicBool::new(false), &mut |_| {})
}

/// (kind, path under the root) of what was found, sorted.
fn found(f: &Found) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = f.items.iter().map(|i| (i.kind.clone(), i.label.clone())).collect();
    v.sort();
    v
}

fn skipped(f: &Found, root: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = f.skipped.iter().map(|s| (Path::new(&s.path).strip_prefix(root).unwrap().to_string_lossy().into_owned(), s.reason.clone())).collect();
    v.sort();
    v
}

fn pair(k: &str, p: &str) -> (String, String) {
    (k.to_string(), p.to_string())
}

fn set_mtime(p: &Path, t: SystemTime) {
    let f = std::fs::File::options().read(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

/// Every original kind is found next to its marker, and the same folder without the marker is not.
#[test]
fn cleaner_original_kinds_need_their_marker() {
    let t = Tree::new("kinds");
    // rust: debug and a target triple's debug, release kept
    t.file("rs/Cargo.toml");
    t.file("rs/target/debug/app");
    t.file("rs/target/release/app");
    t.file("rs/target/x86_64-unknown-linux-gnu/debug/app");
    t.file("rs/target/x86_64-unknown-linux-gnu/release/app");
    // a target with CACHEDIR.TAG and no Cargo.toml (a shared target folder)
    t.file("shared/target/CACHEDIR.TAG");
    t.file("shared/target/debug/x");
    // no marker: neither
    t.file("plain/target/debug/x");
    // dotnet
    t.file("net/App/App.csproj");
    t.file("net/App/bin/Debug/a.dll");
    t.file("net/App/obj/x");
    t.file("nonet/bin/tool");
    // flutter + its android gradle build
    t.file("fl/pubspec.yaml");
    t.file("fl/build/app.apk");
    t.file("fl/.dart_tool/x");
    t.file("fl/android/build.gradle");
    t.file("fl/android/.gradle/x");
    t.file("fl/android/app/build.gradle");
    t.file("fl/android/app/build/x");
    // js
    t.file("web/package.json");
    t.file("web/node_modules/a/index.js");
    t.file("web/dist/app.js");
    t.file("web/.svelte-kit/x");
    t.file("nojs/dist/app.js");
    t.file("nojs/node_modules/a/index.js");
    t.file("nx/next.config.mjs");
    t.file("nx/out/index.html");
    // python: a venv needs pyvenv.cfg; caches anywhere
    t.file("py/.venv/pyvenv.cfg");
    t.file("py/env/pyvenv.cfg");
    t.file("py/venv/lib/x");
    t.file("py/pkg/__pycache__/m.pyc");
    t.file("py/.pytest_cache/x");
    // php: composer.json and vendor/autoload.php
    t.file("php/composer.json");
    t.file("php/vendor/autoload.php");
    t.file("php2/composer.json");
    t.file("php2/vendor/lib.php");
    let f = run(&t.0, original_kinds(), 0, false, &[], now_secs());
    assert_eq!(
        found(&f),
        vec![
            pair("dotnet", "net/App/bin"),
            pair("dotnet", "net/App/obj"),
            pair("flutter", "fl/.dart_tool"),
            pair("flutter", "fl/android/.gradle"),
            pair("flutter", "fl/android/app/build"),
            pair("flutter", "fl/build"),
            pair("js", "nx/out"),
            pair("js", "web/.svelte-kit"),
            pair("js", "web/dist"),
            pair("js", "web/node_modules"),
            pair("php", "php/vendor"),
            pair("python", "py/.pytest_cache"),
            pair("python", "py/.venv"),
            pair("python", "py/env"),
            pair("python", "py/pkg/__pycache__"),
            pair("rust", "rs/target/debug"),
            pair("rust", "rs/target/x86_64-unknown-linux-gnu/debug"),
            pair("rust", "shared/target/debug"),
        ]
    );
    let note = f.items.iter().find(|i| i.label == "rs/target/debug").unwrap().note.clone();
    assert_eq!(note, "target/debug (release kept)");
    assert!(f.skipped.is_empty(), "{:?}", f.skipped);
    // only the chosen kinds
    let f = run(&t.0, [Kind::Php].into_iter().collect(), 0, false, &[], now_secs());
    assert_eq!(found(&f), vec![pair("php", "php/vendor")]);
}

/// Go, Maven, Gradle and CMake are looked for only when chosen; without them the script's own rules hold.
#[test]
fn cleaner_extra_kinds() {
    let t = Tree::new("extra");
    t.file("goapp/go.mod");
    t.file("goapp/vendor/modules.txt");
    t.file("gonovendor/go.mod");
    t.file("gonovendor/vendor/x.go");
    t.file("mvn/pom.xml");
    t.file("mvn/target/classes/A.class");
    t.file("gr/build.gradle.kts");
    t.file("gr/build/libs/a.jar");
    t.file("gr/.gradle/x");
    t.file("fl/pubspec.yaml");
    t.file("fl/android/build.gradle");
    t.file("fl/android/app/build.gradle");
    t.file("fl/android/app/build/x");
    t.file("cpp/CMakeLists.txt");
    t.file("cpp/cmake-build-debug/a.o");
    t.file("cpp/build/CMakeCache.txt");
    t.file("cpp/out/a.o");
    t.file("cppnomarker/cmake-build-debug/a.o");
    let f = run(&t.0, all_kinds(), 0, false, &[], now_secs());
    assert_eq!(
        found(&f),
        vec![
            pair("cmake", "cpp/build"),
            pair("cmake", "cpp/cmake-build-debug"),
            pair("flutter", "fl/android/app/build"),
            pair("go", "goapp/vendor"),
            pair("gradle", "gr/.gradle"),
            pair("gradle", "gr/build"),
            pair("maven", "mvn/target"),
        ]
    );
    // as bersihkan-build.py: a pure Gradle project's build is the flutter kind's "(gradle/android)"
    let f = run(&t.0, original_kinds(), 0, false, &[], now_secs());
    assert_eq!(found(&f), vec![pair("flutter", "fl/android/app/build"), pair("flutter", "gr/.gradle"), pair("flutter", "gr/build")]);
}

/// "_" top folders, agent worktrees, git-tracked content, symlinks.
#[test]
fn cleaner_guards_underscore_worktree_git_symlink() {
    let t = Tree::new("guards");
    t.file("_archive/package.json");
    t.file("_archive/node_modules/a.js");
    t.file("app/.claude/worktrees/wt1/package.json");
    t.file("app/.claude/worktrees/wt1/node_modules/a.js");
    t.file("app/package.json");
    t.file("app/node_modules/a.js");
    t.file("app/dist/tracked.js");
    t.file("app/build/untracked.js");
    // a symlink to a project elsewhere and a symlinked build folder: never followed
    let outside = Tree::new("guards-outside");
    outside.file("p/package.json");
    outside.file("p/node_modules/a.js");
    std::os::unix::fs::symlink(outside.0.join("p"), t.0.join("linked")).unwrap();
    t.file("app2/package.json");
    std::os::unix::fs::symlink(outside.0.join("p/node_modules"), t.0.join("app2/node_modules")).unwrap();
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(t.0.join("app")).args(args).output().map(|o| o.status.success()).unwrap_or(false);
    if !git(&["init", "-q"]) {
        eprintln!("git is missing: skipped");
        return;
    }
    assert!(git(&["add", "-f", "dist/tracked.js", "package.json"]));
    let f = run(&t.0, original_kinds(), 0, false, &[], now_secs());
    assert_eq!(found(&f), vec![pair("js", "app/build"), pair("js", "app/node_modules")]);
    assert_eq!(skipped(&f, &t.0), vec![("_archive".to_string(), R_UNDERSCORE.to_string()), ("app/.claude/worktrees".to_string(), R_WORKTREE.to_string()), ("app/dist".to_string(), R_GIT.to_string())]);
    assert!(outside.0.join("p/node_modules/a.js").exists());
}

/// A project that is the working folder of a running process is left alone, with the process named.
#[test]
fn cleaner_guard_busy_process() {
    let t = Tree::new("busy");
    t.file("busy/package.json");
    t.file("busy/node_modules/a.js");
    t.dir("busy/src");
    t.file("idle/package.json");
    t.file("idle/node_modules/a.js");
    let mut child = std::process::Command::new("sleep").arg("30").current_dir(t.0.join("busy/src")).spawn().unwrap();
    let procs = platform::processes();
    let f = run(&t.0, original_kinds(), 0, false, &procs, now_secs());
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(found(&f), vec![pair("js", "idle/node_modules")]);
    let s = f.skipped.iter().find(|s| s.path.ends_with("busy/node_modules")).expect("busy skipped");
    assert_eq!(s.reason, R_BUSY);
    assert!(s.detail.contains("sleep"), "{}", s.detail);
}

/// Days: a project with a file (or build output) changed after the cutoff is skipped, naming the file; with
/// "incremental", a skipped Rust project still loses target/*/incremental.
#[test]
fn cleaner_guard_days_and_incremental() {
    let t = Tree::new("days");
    let old = SystemTime::now() - Duration::from_secs(30 * 86400);
    let paths = [
        t.file("old/Cargo.toml"),
        t.file("old/src/main.rs"),
        t.file("old/target/debug/app"),
        t.file("new/Cargo.toml"),
        t.file("new/src/main.rs"),
        t.file("new/target/debug/incremental/x"),
        t.file("new/target/debug/app"),
        t.file("newjs/package.json"),
        t.file("newjs/node_modules/a.js"),
        t.file("oldsrc-newbuild/package.json"),
        t.file("oldsrc-newbuild/dist/a.js"),
    ];
    for p in &paths {
        set_mtime(p, old);
    }
    for d in ["old", "old/src", "old/target", "old/target/debug", "new", "new/target", "new/target/debug", "new/target/debug/incremental", "newjs", "newjs/node_modules", "oldsrc-newbuild"] {
        set_mtime(&t.0.join(d), old);
    }
    // recent: a source file of "new", a file of "newjs", the build folder (not its sources) of "oldsrc-newbuild"
    set_mtime(&t.0.join("new/src/main.rs"), SystemTime::now());
    set_mtime(&t.0.join("newjs/package.json"), SystemTime::now());
    set_mtime(&t.0.join("oldsrc-newbuild/dist"), SystemTime::now());
    let f = run(&t.0, original_kinds(), 7, false, &[], now_secs());
    assert_eq!(found(&f), vec![pair("rust", "old/target/debug")]);
    let why: BTreeMap<String, String> = f.skipped.iter().map(|s| (Path::new(&s.path).strip_prefix(&t.0).unwrap().to_string_lossy().into_owned(), s.detail.clone())).collect();
    assert_eq!(why["new/target/debug"], "new/src/main.rs");
    assert_eq!(why["newjs/node_modules"], "newjs/package.json");
    assert_eq!(why["oldsrc-newbuild/dist"], "oldsrc-newbuild/dist");
    assert!(f.skipped.iter().all(|s| s.reason == r_recent(7)));
    // days 0: nothing is skipped for its age
    assert_eq!(run(&t.0, original_kinds(), 0, false, &[], now_secs()).items.len(), 4);
    // incremental: the active Rust project gives its incremental folder
    let f = run(&t.0, original_kinds(), 7, true, &[], now_secs());
    assert_eq!(found(&f), vec![pair("rust", "new/target/debug/incremental"), pair("rust", "old/target/debug")]);
    assert_eq!(f.items.iter().find(|i| i.label.ends_with("incremental")).unwrap().note, "incremental (active project)");
    assert!(Params { roots: vec![], days: 0, kinds: original_kinds(), incremental: true }.check().is_err());
}

#[test]
fn cleaner_root_check() {
    let home = std::env::temp_dir().canonicalize().unwrap().join("nx-fake-home-root-check");
    std::fs::create_dir_all(&home).unwrap();
    assert!(check_root(Path::new("/"), &home).is_err());
    assert!(check_root(&home, &home).is_err());
    assert!(check_root(Path::new("/usr"), &home).is_err(), "one level deep");
    assert!(check_root(Path::new("/no/such/folder/here"), &home).is_err());
    assert!(check_root(Path::new("/usr/share"), &home).is_ok());
    // a symlink to home is home
    let link = std::env::temp_dir().join(format!("nx-home-link-{}", std::process::id()));
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&home, &link).unwrap();
    assert!(check_root(&link, &home).is_err());
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_dir_all(&home);
    // a refused root is a note, not a scan
    let p = Params { roots: vec![PathBuf::from("/")], days: 0, kinds: original_kinds(), incremental: false };
    let f = scan_with(&p, &[], now_secs(), Path::new("/x"), &AtomicBool::new(false), &mut |_| {});
    assert!(f.items.is_empty() && f.notes.len() == 1);
}
