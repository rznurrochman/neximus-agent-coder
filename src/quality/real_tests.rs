//! The real tools on small projects made in /tmp (network for the registries): run them with
//! `cargo test --bin neximus real_ -- --ignored --nocapture`. Each test returns early when its tool is missing.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use std::path::Path;
use std::sync::atomic::AtomicBool;

fn project(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nxq-real-{name}-{}", std::process::id()));
    let _ = crate::os::fs::remove_dir_all(&d);
    crate::os::fs::create_dir_all(&d).unwrap();
    d
}

fn sh(dir: &Path, cmd: &str) {
    let o = crate::os::process::Command::new("sh").args(["-c", cmd]).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
}

#[test]
#[ignore]
fn real_cargo_deps_and_lint() {
    if which("cargo").is_none() {
        return;
    }
    let d = project("cargo");
    crate::os::fs::create_dir_all(d.join("src")).unwrap();
    crate::os::fs::write(d.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nitoa = \"0.4\"\n").unwrap();
    crate::os::fs::write(d.join("src/lib.rs"), "pub fn add(a: i32, b: i32) -> i32 {\n    return a + b;\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(1, 1), 3);\n    }\n    #[test]\n    fn ok() {\n        assert_eq!(super::add(1, 1), 2);\n    }\n}\n").unwrap();
    sh(&d, "cargo generate-lockfile -q");
    let r = deps::check(&d, &AtomicBool::new(false), |_| {});
    println!("cargo deps: {:?}\nnotes: {:?}", r.pkgs.iter().map(|p| format!("{} {} {} {} {:?}", p.name, p.current, p.wanted, p.latest, p.kind)).collect::<Vec<_>>(), r.notes.iter().map(|n| &n.text).collect::<Vec<_>>());
    let itoa = r.pkgs.iter().find(|p| p.name == "itoa").expect("itoa 0.4 is outdated");
    assert!(itoa.current.starts_with("0.4."));
    assert_eq!(itoa.kind, semver::Kind::Major);
    assert!(itoa.latest.starts_with("1."));
    // clippy and the tests
    let plans = lint::detect(&d);
    let cancel = AtomicBool::new(false);
    let clippy = plans.iter().find(|p| p.key == "clippy").unwrap();
    if clippy.missing.is_none() {
        let r = lint::run_plan(clippy, &d, &cancel);
        println!("clippy: {} {} {:?}", r.status, r.summary, r.issues);
        assert!(r.issues.iter().any(|i| i.code == "clippy::needless_return" && i.file == "src/lib.rs" && i.line == 2), "{:?}", r.issues);
    }
    let test = plans.iter().find(|p| p.key == "cargo-test").unwrap();
    let r = lint::run_plan(test, &d, &cancel);
    println!("cargo test: {} {} {:?}", r.status, r.summary, r.issues);
    assert_eq!(r.status, "failed");
    assert_eq!(r.summary, "1 passed, 1 failed");
    assert!(r.issues.iter().any(|i| i.file == "src/lib.rs" && i.line == 9 && i.message.contains("tests::adds")), "{:?}", r.issues);
    crate::os::fs::remove_dir_all(&d).unwrap();
}

#[test]
#[ignore]
fn real_npm_deps() {
    if which("npm").is_none() {
        return;
    }
    let d = project("npm");
    crate::os::fs::write(d.join("package.json"), r#"{"name":"demo","version":"1.0.0","dependencies":{"left-pad":"1.1.0","minimist":"0.0.8"}}"#).unwrap();
    sh(&d, "npm install --no-audit --no-fund --silent");
    let r = deps::check(&d, &AtomicBool::new(false), |_| {});
    println!("npm: {:?}\nnotes: {:?}", r.pkgs.iter().map(|p| format!("{} {} {} {} {:?} adv={}", p.name, p.current, p.wanted, p.latest, p.kind, p.advisories.len())).collect::<Vec<_>>(), r.notes);
    let lp = r.pkgs.iter().find(|p| p.name == "left-pad").expect("left-pad 1.1.0 is outdated");
    assert_eq!(lp.current, "1.1.0");
    let mm = r.pkgs.iter().find(|p| p.name == "minimist").expect("minimist 0.0.8");
    assert!(!mm.advisories.is_empty(), "minimist 0.0.8 has advisories");
    assert!(mm.worst().unwrap() <= deps::Severity::Moderate);
    crate::os::fs::remove_dir_all(&d).unwrap();
}

#[test]
#[ignore]
fn real_go_deps_and_lint() {
    if which("go").is_none() {
        return;
    }
    let d = project("go");
    crate::os::fs::create_dir_all(d.join("pkg")).unwrap();
    crate::os::fs::write(d.join("go.mod"), "module example.com/demo\n\ngo 1.21\n\nrequire github.com/pkg/errors v0.8.1\n").unwrap();
    crate::os::fs::write(d.join("main.go"), "package main\n\nimport (\n\t\"fmt\"\n\t\"github.com/pkg/errors\"\n)\n\nfunc main() {\n\tfmt.Printf(\"%d\\n\", \"x\")\n\t_ = errors.New(\"x\")\n}\n").unwrap();
    crate::os::fs::write(d.join("pkg/add.go"), "package pkg\n\nfunc Add(a, b int) int { return a + b }\n").unwrap();
    crate::os::fs::write(d.join("pkg/add_test.go"), "package pkg\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tif Add(1, 1) != 3 {\n\t\tt.Errorf(\"got %d, want 3\", Add(1, 1))\n\t}\n}\n\nfunc TestOk(t *testing.T) {}\n").unwrap();
    sh(&d, "go mod download github.com/pkg/errors && go mod tidy");
    let r = deps::check(&d, &AtomicBool::new(false), |_| {});
    println!("go: {:?}\nnotes: {:?}", r.pkgs.iter().map(|p| format!("{} {} {} {:?} direct={}", p.name, p.current, p.latest, p.kind, p.direct)).collect::<Vec<_>>(), r.notes);
    assert!(r.pkgs.iter().any(|p| p.name == "github.com/pkg/errors" && p.current == "v0.8.1" && p.direct));
    let plans = lint::detect(&d);
    let cancel = AtomicBool::new(false);
    let vet = lint::run_plan(plans.iter().find(|p| p.key == "go-vet").unwrap(), &d, &cancel);
    println!("vet: {} {} {:?}", vet.status, vet.summary, vet.issues);
    assert!(vet.issues.iter().any(|i| i.file == "main.go" && i.line == 9), "{:?}", vet.issues);
    let test = lint::run_plan(plans.iter().find(|p| p.key == "go-test").unwrap(), &d, &cancel);
    println!("go test: {} {} {:?}", test.status, test.summary, test.issues);
    assert!(test.issues.iter().any(|i| i.file == "pkg/add_test.go" && i.line == 7), "{:?}", test.issues);
    assert!(test.summary.starts_with("1 passed, 1 failed"), "{}", test.summary);
    crate::os::fs::remove_dir_all(&d).unwrap();
}

#[test]
#[ignore]
fn real_python_deps() {
    if which("python3").is_none() {
        return;
    }
    let d = project("py");
    crate::os::fs::write(d.join("requirements.txt"), "pip\n").unwrap();
    sh(&d, "python3 -m venv .venv");
    // an old package in the venv, so that something is outdated
    sh(&d, ".venv/bin/python -m pip install -q --disable-pip-version-check six==1.15.0");
    crate::os::fs::write(d.join("requirements.txt"), "six\n").unwrap();
    let r = deps::check(&d, &AtomicBool::new(false), |_| {});
    println!("python: {:?} python={:?}\nnotes: {:?}", r.pkgs.iter().map(|p| format!("{} {} {} {:?}", p.name, p.current, p.latest, p.kind)).collect::<Vec<_>>(), r.python, r.notes);
    assert!(r.python.as_deref().is_some_and(|p| p.ends_with(".venv/bin/python")));
    assert!(r.pkgs.iter().any(|p| p.name == "six" && p.current == "1.15.0" && p.direct), "six 1.15.0 is outdated");
    crate::os::fs::remove_dir_all(&d).unwrap();
}

#[test]
#[ignore]
fn real_secret_cli_and_hook() {
    // the built binary as the hook's app: a commit with a key is stopped, a clean one goes through
    let exe = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/debug/neximus");
    if !exe.nx_exists() || which("git").is_none() {
        return;
    }
    let d = project("hook");
    let git = |args: &[&str]| {
        crate::os::process::Command::new("git")
            .args(args)
            .current_dir(&d)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env_remove("APPIMAGE")
            .env_remove("NEXIMUS_BIN")
            .output()
            .unwrap()
    };
    git(&["init", "-q", "-b", "main"]);
    hook::install(&d, &exe.to_string_lossy(), false).unwrap();
    crate::os::fs::write(d.join("ok.txt"), "hello\n").unwrap();
    git(&["add", "ok.txt"]);
    let o = git(&["commit", "-q", "-m", "ok"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    crate::os::fs::write(d.join("key.py"), format!("k = '{}{}'\n", "AKIA", "Z7QXW3RT5YUP9KMB")).unwrap();
    git(&["add", "key.py"]);
    let o = git(&["commit", "-q", "-m", "key"]);
    let err = String::from_utf8_lossy(&o.stderr);
    println!("{err}");
    assert!(!o.status.success());
    assert!(err.contains("key.py:1") && err.contains("AKIA**************MB") && !err.contains("Z7QXW3"));
    // ignored by its fingerprint: the commit goes through
    let fp = err.split("fp:").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    crate::os::fs::write(d.join(secrets::IGNORE_FILE), format!("fp:{fp}\n")).unwrap();
    git(&["add", "."]);
    let o = git(&["commit", "-q", "-m", "key, allowed"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    crate::os::fs::remove_dir_all(&d).unwrap();
}
