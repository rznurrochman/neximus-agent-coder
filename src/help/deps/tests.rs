#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use crate::views::help::helpcore::distro::Distro;

fn cmd(key: &str, d: &Distro) -> Option<String> {
    install_cmd(dep(key).unwrap(), d).map(|c| c.shown)
}

#[test]
fn keys_are_unique_and_grouped() {
    let mut keys: Vec<&str> = DEPS.iter().map(|d| d.key).collect();
    keys.sort();
    let n = keys.len();
    keys.dedup();
    assert_eq!(n, keys.len());
    for d in DEPS {
        assert!(GROUPS.iter().any(|g| g.0 == d.group), "{}", d.key);
        assert!(!d.uses[0].is_empty() && !d.uses[1].is_empty(), "{}", d.key);
        for m in d.menus {
            assert!(crate::VIEWS.iter().any(|v| v.0 == *m), "{} names menu {m}", d.key);
        }
    }
}

#[test]
fn every_dep_installs_on_the_known_families() {
    for fam in [Family::Arch, Family::Debian, Family::Fedora, Family::Suse] {
        let d = Distro::of(fam);
        for x in DEPS {
            assert!(install_cmd(x, &d).is_some(), "{} on {:?}", x.key, fam);
        }
    }
}

#[test]
fn package_names_per_distro() {
    let arch = Distro::of(Family::Arch);
    let deb = Distro::of(Family::Debian);
    let fed = Distro::of(Family::Fedora);
    let suse = Distro::of(Family::Suse);
    assert_eq!(cmd("qemu-img", &arch).unwrap(), "sudo pacman -S --needed qemu-img");
    assert_eq!(cmd("qemu-img", &deb).unwrap(), "sudo apt update && sudo apt install qemu-utils");
    assert_eq!(cmd("ovmf", &arch).unwrap(), "sudo pacman -S --needed edk2-ovmf");
    assert_eq!(cmd("ovmf", &deb).unwrap(), "sudo apt update && sudo apt install ovmf");
    assert_eq!(cmd("libvirt", &deb).unwrap(), "sudo apt update && sudo apt install libvirt-daemon-system libvirt-clients");
    assert_eq!(cmd("swtpm", &arch).unwrap(), "sudo pacman -S --needed swtpm");
    assert_eq!(cmd("ssh", &fed).unwrap(), "sudo dnf install openssh-clients");
    assert_eq!(cmd("docker", &deb).unwrap(), "sudo apt update && sudo apt install docker.io");
    assert_eq!(cmd("git", &suse).unwrap(), "sudo zypper install git");
    // a whole command for a family
    assert!(cmd("vscode", &deb).unwrap().contains("linux-deb-x64"));
    assert_eq!(cmd("kubectl", &arch).unwrap(), "sudo pacman -S --needed kubectl");
    assert!(cmd("kubectl", &deb).unwrap().starts_with("curl -fLO"));
    // nothing packaged on the family: the fallback
    assert_eq!(cmd("rust-analyzer", &deb).unwrap(), "rustup component add rust-analyzer");
    assert_eq!(cmd("rust-analyzer", &arch).unwrap(), "sudo pacman -S --needed rust-analyzer");
    // npm: the shown command and the script differ
    let ts = install_cmd(dep("typescript-language-server").unwrap(), &arch).unwrap();
    assert_eq!(ts.shown, "npm install -g typescript-language-server typescript");
    assert!(ts.script.contains("--prefix \"$HOME/.local\""));
    // the agent CLIs come from Settings > Agent CLIs
    assert_eq!(cmd("codex", &fed).unwrap(), "npm install -g @openai/codex@latest");
    assert!(cmd("claude", &deb).unwrap().contains("claude.ai/install.sh"));
    // the same command everywhere
    assert_eq!(cmd("docker-group", &suse).unwrap(), "sudo usermod -aG docker \"$USER\"");
}

#[test]
fn unknown_distro() {
    let d = Distro::of(Family::Unknown);
    assert_eq!(cmd("git", &d), None);
    assert!(package_names(dep("qemu-img").unwrap()).contains("Debian / Ubuntu: qemu-utils"));
    assert_eq!(cmd("rust-analyzer", &d).unwrap(), "rustup component add rust-analyzer");
    assert!(cmd("oh-my-posh", &d).unwrap().contains("ohmyposh.dev/install.sh"));
}

#[test]
fn aur_and_gpu() {
    let mut arch = Distro::of(Family::Arch);
    arch.gpus = vec![Gpu::Intel, Gpu::Nvidia];
    assert_eq!(cmd("vulkan-driver", &arch).unwrap(), "sudo pacman -S --needed vulkan-intel nvidia-utils");
    let mut deb = Distro::of(Family::Debian);
    deb.gpus = vec![Gpu::Amd];
    assert_eq!(cmd("vulkan-driver", &deb).unwrap(), "sudo apt update && sudo apt install mesa-vulkan-drivers");
    assert_eq!(pkg_cmd(Family::Arch, "aur:mongosh-bin", Some("paru")), "paru -S --needed mongosh-bin");
    assert!(pkg_cmd(Family::Arch, "aur:mongosh-bin", None).contains("aur.archlinux.org/mongosh-bin.git"));
    arch.desktop = "kde".into();
    assert_eq!(cmd("terminal", &arch).unwrap(), "sudo pacman -S --needed konsole");
}

#[test]
fn versions() {
    assert_eq!(version_line("\x1b[32mgit version 2.47.0\x1b[0m\n"), "git version 2.47.0");
    assert_eq!(version_line("\n\nWARNING: x\nv22.1.0\n"), "v22.1.0");
}

// ---------- v2: groups, requirements, presets, plans, scripts ----------

use super::super::distro::Family as Fam;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Every item installed except `missing`.
fn statuses(missing: &[&str]) -> HashMap<String, Status> {
    DEPS.iter()
        .map(|d| {
            let state = if missing.contains(&d.key) { State::Missing } else { State::Ok };
            (d.key.to_string(), Status { state, ..Status::default() })
        })
        .collect()
}

fn all_missing() -> HashMap<String, Status> {
    statuses(&DEPS.iter().map(|d| d.key).collect::<Vec<_>>())
}

fn keys(p: &Plan) -> Vec<&str> {
    p.steps.iter().map(|s| s.key.as_str()).collect()
}

fn no_opts() -> HashMap<String, Vec<String>> {
    HashMap::new()
}

/// A fresh folder for a test that runs bash.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nx-deps-{}-{name}", std::process::id()));
    let _ = crate::os::fs::remove_dir_all(&d);
    crate::os::fs::create_dir_all(&d).unwrap();
    d
}

fn bash_n(script: &str, what: &str) {
    // one folder per call: tests run in parallel and each removes its folder first
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = scratch(&format!("bash-n-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let f = dir.join("s.sh");
    crate::os::fs::write(&f, script).unwrap();
    let out = crate::os::process::Command::new("bash").arg("-n").arg(&f).output().unwrap();
    assert!(out.status.success(), "bash -n {what}: {}", String::from_utf8_lossy(&out.stderr));
    if let Some(sc) = crate::agents::which("shellcheck") {
        let out = crate::os::process::Command::new(sc).args(["-s", "bash", "-S", "warning"]).arg(&f).output().unwrap();
        assert!(out.status.success(), "shellcheck {what}: {}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
fn groups_have_items_and_new_groups_are_by_function() {
    let gk: Vec<&str> = GROUPS.iter().map(|g| g.0).collect();
    assert_eq!(gk, ["base", "agents", "editors", "langs", "build", "mobile", "lsp", "quality", "containers", "virt", "remote", "shell"]);
    for (g, en, id) in GROUPS {
        assert!(!en.is_empty() && !id.is_empty());
        assert!(DEPS.iter().any(|d| d.group == *g), "group {g} is empty");
    }
    // a few homes
    let group = |k: &str| dep(k).unwrap().group;
    assert_eq!(group("node"), "langs");
    assert_eq!(group("php"), "langs");
    assert_eq!(group("flutter"), "mobile");
    assert_eq!(group("csharp-ls"), "lsp");
    assert_eq!(group("gh"), "quality");
    assert_eq!(group("kubectl"), "containers");
    assert_eq!(group("ripgrep"), "base");
    assert_eq!(group("cmake"), "build");
    assert_eq!(group("wine"), "build");
    assert_eq!(group("wine-pyinstaller"), "build");
}

#[test]
fn requirements_exist_and_have_no_cycles() {
    for d in DEPS {
        for r in d.requires {
            assert!(dep(r).is_some(), "{} requires unknown {r}", d.key);
            assert_ne!(*r, d.key);
        }
    }
    // depth-first search with colours
    fn visit(k: &str, state: &mut HashMap<String, u8>, path: &mut Vec<String>) {
        match state.get(k) {
            Some(2) => return,
            Some(1) => panic!("cycle: {} -> {k}", path.join(" -> ")),
            _ => {}
        }
        state.insert(k.to_string(), 1);
        path.push(k.to_string());
        for r in dep(k).unwrap().requires {
            visit(r, state, path);
        }
        path.pop();
        state.insert(k.to_string(), 2);
    }
    let mut state = HashMap::new();
    for d in DEPS {
        visit(d.key, &mut state, &mut Vec::new());
    }
}

#[test]
fn texts_in_both_languages() {
    for d in DEPS {
        assert_eq!(d.lts[0].is_empty(), d.lts[1].is_empty(), "{}", d.key);
        assert_eq!(d.post[0].is_empty(), d.post[1].is_empty(), "{}", d.key);
        if let Some(o) = d.options {
            assert!(!o.label[0].is_empty() && !o.label[1].is_empty());
        }
    }
    for k in ["node", "java", "go", "rust", "php", "dotnet", "python", "android-sdk", "android-emulator", "flutter", "csharp-ls", "netcoredbg", "composer"] {
        assert!(!dep(k).unwrap().lts[0].is_empty(), "{k} has no version policy");
    }
}

#[test]
fn presets() {
    for d in DEPS {
        for p in d.presets {
            assert!(PRESETS.iter().any(|x| x.0 == *p), "{} names preset {p}", d.key);
        }
    }
    assert_eq!(preset_keys("web-php"), ["node", "php", "composer", "intelephense"]);
    assert_eq!(preset_keys("android-flutter"), ["java", "cmake", "ninja", "pkg-config", "clang", "android-sdk", "android-emulator", "flutter", "kvm"]);
    assert_eq!(preset_keys("build-tools"), ["cc-toolchain", "cmake", "ninja", "pkg-config", "clang"]);
    assert_eq!(preset_keys("windows-exe"), ["wine", "wine-pyinstaller"]);
    assert_eq!(preset_keys("dotnet"), ["dotnet", "csharp-ls", "netcoredbg"]);
    assert_eq!(preset_keys("agent-basics"), ["git", "ssh", "curl", "unzip", "ripgrep", "claude", "codex", "gemini", "node", "python", "gh"]);
    assert!(preset_keys("missing").is_empty());
    for (k, en, id) in PRESETS {
        assert!(!en.is_empty() && !id.is_empty());
        assert!(*k == "missing" || !preset_keys(k).is_empty());
    }
}

#[test]
fn plan_adds_requirements_in_order() {
    let deb = Distro::of(Fam::Debian);
    let st = statuses(&["java", "android-sdk", "android-emulator", "flutter"]);
    let p = plan(&["flutter"], &no_opts(), &deb, &st);
    assert_eq!(keys(&p), ["java", "android-sdk", "flutter"]);
    assert!(p.steps[0].added_by_requirement && p.steps[1].added_by_requirement && !p.steps[2].added_by_requirement);
    assert_eq!(p.steps[2].requires, ["android-sdk"]);
    // JDK → SDK → emulator → Flutter, whatever the order asked
    let p = plan(&["flutter", "android-emulator", "java"], &no_opts(), &deb, &st);
    assert_eq!(keys(&p), ["java", "android-sdk", "android-emulator", "flutter"]);
    assert!(!p.steps[0].added_by_requirement && p.steps[1].added_by_requirement);
    // npm tools after Node
    let p = plan(&["codex", "pyright"], &no_opts(), &deb, &statuses(&["node", "codex", "pyright"]));
    assert_eq!(keys(&p), ["node", "codex", "pyright"]);
    // everything missing: every requirement comes before its item
    let p = plan(&DEPS.iter().map(|d| d.key).collect::<Vec<_>>(), &no_opts(), &deb, &all_missing());
    let pos: HashMap<&str, usize> = keys(&p).iter().enumerate().map(|(i, k)| (*k, i)).collect();
    for s in &p.steps {
        for r in &s.requires {
            assert!(pos[r.as_str()] < pos[s.key.as_str()], "{r} after {}", s.key);
        }
    }
    assert_eq!(p.steps.len(), DEPS.len());
}

#[test]
fn plan_skips_installed_unknown_and_unavailable() {
    let deb = Distro::of(Fam::Debian);
    let st = statuses(&["java"]);
    let p = plan(&["git", "java", "nope"], &no_opts(), &deb, &st);
    assert_eq!(keys(&p), ["java"]);
    assert_eq!(p.skipped, ["git"]);
    assert_eq!(p.unknown, ["nope"]);
    // asked again on purpose
    let mut o = no_opts();
    o.insert("_force".into(), vec!["git".into()]);
    assert_eq!(keys(&plan(&["git", "java"], &o, &deb, &st)), ["git", "java"]);
    // a relogin pending counts as installed
    let mut st = statuses(&[]);
    st.get_mut("docker-group").unwrap().state = State::Warn;
    assert!(plan(&["docker-group"], &no_opts(), &deb, &st).steps.is_empty());
    // no installer here: listed, and its dependents are skipped by the script
    let unk = Distro::of(Fam::Unknown);
    let p = plan(&["php", "composer"], &no_opts(), &unk, &statuses(&["php", "composer"]));
    assert_eq!(p.unavailable, ["php"]);
    assert_eq!(keys(&p), ["composer"]);
    assert_eq!(p.steps[0].requires, ["php"]);
    assert!(p.script.contains("NX_STATE['php']=unavailable"));
    bash_n(&p.script, "unavailable");
}

#[test]
fn sudo_only_when_needed() {
    let deb = Distro::of(Fam::Debian);
    let st = statuses(&["java", "go", "node", "rust", "php", "dotnet", "flutter", "android-sdk"]);
    for user_level in [&["java", "go"][..], &["node", "rust"], &["dotnet"], &["flutter"]] {
        let p = plan(user_level, &no_opts(), &deb, &st);
        assert!(!p.needs_sudo, "{user_level:?}");
        assert!(!p.script.contains("sudo -v"), "{user_level:?}");
    }
    let st = statuses(&["java", "git", "php"]);
    for root in [&["git"][..], &["php"], &["java", "git"]] {
        let p = plan(root, &no_opts(), &deb, &st);
        assert!(p.needs_sudo, "{root:?}");
        assert_eq!(p.script.matches("if ! sudo -v; then").count(), 1, "{root:?}");
    }
    let mut arch = Distro::of(Fam::Arch);
    arch.aur_helper = Some("paru".into());
    assert!(super::plan::needs_sudo("nx_run paru -S --needed --noconfirm x"));
    assert!(!super::plan::needs_sudo("echo pseudo-sudo"));
    assert!(plan(&["git"], &no_opts(), &arch, &statuses(&["git"])).steps[0].script.contains("pacman -S --needed --noconfirm git"));
}

#[test]
fn php_extension_packages_per_family() {
    use super::php::{ext_map, ext_packages};
    let o: Vec<String> = ["intl", "redis", "exif"].iter().map(|s| s.to_string()).collect();
    assert_eq!(ext_packages(Fam::Debian, &o), ["php$v-intl", "php$v-redis", "php$v-common"]);
    assert_eq!(ext_packages(Fam::Fedora, &o), ["php-intl", "php-pecl-redis6", "php-common"]);
    assert_eq!(ext_packages(Fam::Arch, &o), ["php-intl", "php-redis"]);
    assert_eq!(ext_packages(Fam::Suse, &o), ["php8-intl", "php8-redis", "php8-exif"]);
    for (k, _, _) in PHP_EXT {
        assert!(ext_map(k).is_some(), "{k}");
    }
    let defaults = dep("php").unwrap().options.unwrap().defaults();
    assert_eq!(defaults, ["mbstring", "xml", "curl", "zip", "intl", "gd", "bcmath", "opcache", "mysql", "sqlite3", "exif"]);
    // the bodies: repository, packages, enabling (Arch) and the php -m check
    let body = |f: Fam, o: &[String]| super::php::body(&Distro::of(f), o).unwrap().1;
    let deb = body(Fam::Debian, &o);
    assert!(deb.contains("packages.sury.org") && deb.contains("ppa:ondrej/php"));
    assert!(deb.contains("php$v-cli php$v-fpm php$v-common php$v-intl php$v-redis php$v-common"));
    assert!(deb.contains("nx_php_check \"php$v\" intl:intl redis:redis exif:exif"));
    assert!(body(Fam::Fedora, &o).contains("remi-release") && body(Fam::Fedora, &o).contains("php:remi-$v"));
    assert!(body(Fam::Arch, &o).contains("nx_php_enable intl igbinary redis exif"));
    assert!(body(Fam::Suse, &o).contains("php8 php8-cli php8-fpm php8-intl php8-redis php8-exif"));
    assert!(super::php::body(&Distro::of(Fam::Unknown), &o).is_none());
    // no options: the defaults
    assert!(body(Fam::Debian, &[]).contains("opcache:zendopcache,opcache"));
    // php -m
    let m = super::php::ext_status_from("[PHP Modules]\nCore\ncurl\nmbstring\nPDO\npdo_sqlite\n\n[Zend Modules]\nZend OPcache\n");
    assert_eq!(m["curl"], true);
    assert_eq!(m["opcache"], true);
    assert_eq!(m["sqlite3"], true);
    assert_eq!(m["intl"], false);
    assert_eq!(m.len(), PHP_EXT.len());
    // the plan takes the ticked extensions
    let mut opts = no_opts();
    opts.insert("php".into(), vec!["pgsql".into()]);
    let p = plan(&["php"], &opts, &Distro::of(Fam::Debian), &statuses(&["php"]));
    assert!(p.steps[0].script.contains("php$v-pgsql") && !p.steps[0].script.contains("php$v-intl"));
}

#[test]
fn every_generated_script_parses() {
    for f in [Fam::Arch, Fam::Debian, Fam::Fedora, Fam::Suse, Fam::Unknown] {
        let mut d = Distro::of(f);
        d.pretty = format!("test {f:?}");
        let p = plan(&DEPS.iter().map(|d| d.key).collect::<Vec<_>>(), &no_opts(), &d, &all_missing());
        bash_n(&p.script, &format!("plan {f:?}"));
        if f == Fam::Arch {
            d.aur_helper = None;
        }
        for x in DEPS {
            if let Some(c) = install_cmd(x, &d) {
                if matches!(x.install, Install::Script(_)) {
                    bash_n(&c.script, &format!("{} on {f:?}", x.key));
                }
            }
        }
    }
}

/// Runs bash with a clean test environment (HOME, XDG folders, a fake sudo that records calls).
fn run_bash(dir: &Path, script: &str, extra_path: Option<&Path>, env: &[(&str, &str)]) -> (bool, String) {
    let home = dir.join("home");
    let bin = dir.join("fakebin");
    crate::os::fs::create_dir_all(&home).unwrap();
    crate::os::fs::create_dir_all(&bin).unwrap();
    let sudo = bin.join("sudo");
    crate::os::fs::write(&sudo, format!("#!/bin/sh\necho \"$*\" >> '{}'\necho 'sudo: disabled in tests' >&2\nexit 1\n", dir.join("sudo.log").display())).unwrap();
    crate::os::fs::set_permissions(&sudo, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let f = dir.join("run.sh");
    crate::os::fs::write(&f, script).unwrap();
    let mut path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    if let Some(p) = extra_path {
        path = format!("{}:{path}", p.display());
    }
    let tmp = dir.join("tmp");
    crate::os::fs::create_dir_all(&tmp).unwrap();
    let mut cmd = crate::os::process::Command::new("bash");
    cmd.arg(&f)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("TMPDIR", &tmp)
        .env("PATH", path)
        .env_remove("ANDROID_HOME")
        .env_remove("ANDROID_SDK_ROOT")
        .env_remove("NEXIMUS_DEPS_DRY_RUN");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), s)
}

#[test]
fn profile_block_is_idempotent() {
    let dir = scratch("profile");
    let home = dir.join("home");
    crate::os::fs::create_dir_all(home.join(".config/fish")).unwrap();
    crate::os::fs::create_dir_all(home.join(".local/share/java/temurin-25/bin")).unwrap();
    std::os::unix::fs::symlink("temurin-25", home.join(".local/share/java/current")).unwrap();
    crate::os::fs::create_dir_all(home.join("Android/Sdk/platform-tools")).unwrap();
    crate::os::fs::write(home.join(".profile"), "# mine\nexport FOO=1").unwrap();
    crate::os::fs::write(home.join(".bash_profile"), "# bash's own\n").unwrap();
    let script = format!("{}\nnx_profile\n", super::scripts::prelude());
    let (ok1, out1) = run_bash(&dir, &script, None, &[]);
    assert!(ok1, "{out1}");
    let first = crate::os::fs::read_to_string(home.join(".profile")).unwrap();
    let (ok2, out2) = run_bash(&dir, &script, None, &[]);
    assert!(ok2, "{out2}");
    let second = crate::os::fs::read_to_string(home.join(".profile")).unwrap();
    assert_eq!(first, second);
    assert!(first.starts_with("# mine\nexport FOO=1\n# >>> neximus deps >>>\n"), "{first}");
    assert_eq!(first.matches("# >>> neximus deps >>>").count(), 1);
    assert_eq!(crate::os::fs::read_to_string(home.join(".bash_profile")).unwrap().matches("# <<< neximus deps <<<").count(), 1);
    assert!(crate::os::fs::read_to_string(home.join(".config/fish/conf.d/neximus-deps.fish")).unwrap().contains("JAVA_HOME"));
    // the block is POSIX sh and sets what exists
    let check = crate::os::process::Command::new("sh")
        .arg("-c")
        .arg(". \"$HOME/.profile\"; echo \"J=$JAVA_HOME A=$ANDROID_HOME D=${DOTNET_ROOT:-none}\"; echo \"P=$PATH\"")
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("ANDROID_HOME")
        .env_remove("JAVA_HOME")
        .env_remove("DOTNET_ROOT")
        .output()
        .unwrap();
    let o = String::from_utf8_lossy(&check.stdout);
    let h = home.display().to_string();
    assert!(o.contains(&format!("J={h}/.local/share/java/current A={h}/Android/Sdk D=none")), "{o}");
    assert!(o.contains(&format!("P={h}/.local/share/java/current/bin:{h}/Android/Sdk/platform-tools:/usr/bin:/bin")), "{o}");
    let _ = crate::os::fs::remove_dir_all(&dir);
}

/// A curl that answers the version lookups with canned data (no network in tests).
const FAKE_CURL: &str = r#"#!/bin/sh
url=""
for a in "$@"; do case "$a" in http*) url=$a ;; esac; done
echo "$url" >> "$FAKE_LOG"
case "$url" in
  *api.adoptium.net/v3/info/available_releases*) echo '{"available_lts_releases": [8, 11, 17, 21, 25], "most_recent_lts": 25}' ;;
  *go.dev/VERSION*) printf 'go1.27.3\ntime 2026-11-01T00:00:00Z\n' ;;
  *nodejs.org/dist/index.json*) echo '[{"version":"v27.2.0","files":["linux-x64"],"lts":false},{"version":"v26.3.0","files":["linux-x64"],"lts":"Zinc"},{"version":"v24.9.0","lts":"Krypton"}]' ;;
  *repository2-3.xml*) echo '<url>commandlinetools-linux-11076708_latest.zip</url><url>commandlinetools-linux-13114758_latest.zip</url>' ;;
  *releases_linux.json*) printf '{\n "current_release": {\n  "beta": "1111111111111111111111111111111111111111",\n  "stable": "abcdefabcdefabcdefabcdefabcdefabcdefabcd"\n },\n "releases": [\n  {\n   "hash": "1111111111111111111111111111111111111111",\n   "channel": "beta",\n   "archive": "beta/linux/flutter_linux_3.100.0-0.1.pre-beta.tar.xz",\n   "sha256": "11"\n  },\n  {\n   "hash": "abcdefabcdefabcdefabcdefabcdefabcdefabcd",\n   "channel": "stable",\n   "version": "3.99.0",\n   "archive": "stable/linux/flutter_linux_3.99.0-stable.tar.xz",\n   "sha256": "abcd"\n  }\n ]\n}\n' ;;
  *php.net/releases*) echo '{"8":{"announcement":true,"version":"8.5.2","source":[{"filename":"php-8.5.2.tar.gz"}]},"7":{"version":"7.4.33"}}' ;;
  *dotnet-install.sh*) printf '#!/bin/sh\necho "dotnet-install: Payload URL: https://builds.dotnet.microsoft.com/dotnet/Sdk/fake/dotnet-sdk-linux-x64.tar.gz ($*)"\n' ;;
  *) echo "fake curl: no canned answer for $url" >&2; exit 22 ;;
esac
"#;

#[test]
fn dry_run_prints_downloads_and_writes_nothing() {
    if crate::os::process::Command::new("uname").arg("-m").output().map(|o| String::from_utf8_lossy(&o.stdout).trim() != "x86_64").unwrap_or(true) {
        return; // the emulator image and the Flutter tarball are x86_64 only
    }
    let dir = scratch("dry");
    let fake = dir.join("fakecurl");
    crate::os::fs::create_dir_all(&fake).unwrap();
    crate::os::fs::write(fake.join("curl"), FAKE_CURL).unwrap();
    crate::os::fs::set_permissions(fake.join("curl"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let want = ["java", "android-sdk", "android-emulator", "flutter", "dotnet", "csharp-ls", "netcoredbg", "go", "rust", "node", "php", "git"];
    let mut d = Distro::of(Fam::Debian);
    d.pretty = "Debian test".into();
    let p = plan(&want, &no_opts(), &d, &statuses(&want));
    assert!(p.needs_sudo);
    let log = dir.join("curl.log");
    let (ok, out) = run_bash(&dir, &p.script, Some(&fake), &[("NEXIMUS_DEPS_DRY_RUN", "1"), ("FAKE_LOG", log.to_str().unwrap())]);
    assert!(ok, "{out}");
    for s in [
        "[dry run] download https://api.adoptium.net/v3/binary/latest/25/ga/linux/x64/jdk/hotspot/normal/eclipse",
        "[dry run] download https://dl.google.com/android/repository/commandlinetools-linux-13114758_latest.zip",
        "<newest ^build-tools[;/]",
        "[dry run] download https://storage.googleapis.com/flutter_infra_release/releases/stable/linux/flutter_linux_3.99.0-stable.tar.xz",
        "dotnet-sdk-linux-x64.tar.gz (--channel LTS",
        "dotnet-sdk-linux-x64.tar.gz (--channel STS",
        "[dry run] download https://go.dev/dl/go1.27.3.linux-amd64.tar.gz",
        "Node.js: the current LTS is v26.3.0.",
        "install v26.3.0",
        "PHP 8.5",
        "[dry run] download https://packages.sury.org/debsuryorg-archive-keyring.deb",
        "apt-get install -y  php$v-cli".trim_start_matches("apt-get install -y  "),
        "[dry run] sudo -v",
        "[dry run] sudo DEBIAN_FRONTEND=noninteractive apt-get install -y git",
        "12 ok, 0 failed, 0 skipped",
    ] {
        if s.contains("php$v") {
            continue;
        }
        assert!(out.contains(s), "missing {s:?} in:\n{out}");
    }
    assert!(out.contains("php8.5-cli php8.5-fpm php8.5-common php8.5-mbstring"), "{out}");
    // nothing written, sudo never called
    let home = dir.join("home");
    assert_eq!(crate::os::fs::read_dir(&home).unwrap().count(), 0, "the dry run wrote into HOME");
    assert!(!dir.join("sudo.log").nx_exists(), "sudo was called");
    let _ = crate::os::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_step_skips_its_dependents_only() {
    let dir = scratch("fail");
    let mut d = Distro::of(Fam::Debian);
    d.pretty = "Debian test".into();
    // git needs sudo (fails: the fake sudo), java does not need git
    let p = plan(&["git", "composer"], &no_opts(), &d, &statuses(&["git", "php", "composer"]));
    assert_eq!(keys(&p), ["git", "php", "composer"]);
    // run without the up-front sudo (it would stop everything): only the steps
    let script = p.script.replace("if ! sudo -v; then", "if false; then").replace("  ( while kill -0 \"$$\" 2>/dev/null; do sudo -n -v 2>/dev/null; sleep 50; done ) &\n", "");
    assert!(!script.contains("while kill -0"));
    let (ok, out) = run_bash(&dir, &script, None, &[]);
    assert!(!ok);
    assert!(out.contains("✗ Git failed"), "{out}");
    assert!(out.contains("PHP (CLI + FPM) failed") || out.contains("✗ PHP"), "{out}");
    assert!(out.contains("Composer: skipped, needs PHP (CLI + FPM) (failed)"), "{out}");
    assert!(out.contains("0 ok, 2 failed, 1 skipped"), "{out}");
    let _ = crate::os::fs::remove_dir_all(&dir);
}

#[test]
fn version_policy() {
    use super::policy::*;
    let at = |k: &str, v: &str| policy_at(k, v, 2026, 11);
    assert_eq!(at("node", "v22.11.0"), Some(Policy { code: "older-lts", want: "v26".into() }));
    assert_eq!(at("node", "v26.1.0"), None);
    assert_eq!(policy_at("node", "v24.1.0", 2026, 10), None);
    assert_eq!(at("java", "openjdk version \"17.0.2\" 2022-01-18"), Some(Policy { code: "older-lts", want: "25".into() }));
    assert_eq!(at("java", "openjdk version \"1.8.0_392\""), Some(Policy { code: "older-lts", want: "25".into() }));
    assert_eq!(at("java", "openjdk version \"25.0.1\" 2025-10-21 LTS"), None);
    assert_eq!(at("go", "go version go1.25.4 linux/amd64"), Some(Policy { code: "unsupported", want: "1.26".into() }));
    assert_eq!(at("go", "go version go1.26.2 linux/amd64"), None);
    assert_eq!(at("python", "Python 3.10.12"), Some(Policy { code: "eol", want: "3.11".into() }));
    assert_eq!(at("python", "Python 3.13.1"), None);
    assert_eq!(at("php", "PHP 8.1.2 (cli)"), Some(Policy { code: "eol", want: "8.2".into() }));
    assert_eq!(at("php", "PHP 8.4.5 (cli)"), None);
    assert_eq!(at("git", "git version 1.0"), None);
    assert_eq!(at("node", ""), None);
    assert_eq!(dotnet_policy(&[8], (2026, 12)), Some(Policy { code: "older-lts", want: ".NET 10".into() }));
    assert_eq!(dotnet_policy(&[10], (2026, 12)), Some(Policy { code: "sts-missing", want: ".NET 11".into() }));
    assert_eq!(dotnet_policy(&[10, 11], (2026, 12)), None);
    assert_eq!(dotnet_policy(&[10], (2026, 6)), None);
    assert_eq!(java_lts(2025, 10), 25);
    assert_eq!(java_lts(2027, 10), 29);
    assert_eq!(dotnet_majors(2025, 12), (10, 10));
    assert_eq!(go_latest(2026, 1), 25);
    assert!(Policy { code: "older-lts", want: "v26".into() }.text()[1].contains("LTS"));
    assert_eq!(numbers("v22.11.0"), [22, 11, 0]);
}

#[test]
fn json_for_the_pages() {
    let c = catalog_json("id");
    assert_eq!(c["groups"].as_array().unwrap().len(), GROUPS.len());
    assert_eq!(c["groups"][3]["label"], "Bahasa & runtime");
    assert_eq!(c["items"].as_array().unwrap().len(), DEPS.len());
    let php = c["items"].as_array().unwrap().iter().find(|i| i["key"] == "php").unwrap();
    assert_eq!(php["options"]["items"].as_array().unwrap().len(), PHP_EXT.len());
    assert_eq!(php["requires"][0], "curl");
    assert!(php["install"]["debian"]["shown"].as_str().unwrap().contains("sury"));
    assert_eq!(php["install"]["debian"]["needs_sudo"], true);
    assert!(php["install"]["unknown"].is_null());
    let java = c["items"].as_array().unwrap().iter().find(|i| i["key"] == "java").unwrap();
    assert_eq!(java["install"]["arch"]["needs_sudo"], false);
    assert_eq!(c["presets"].as_array().unwrap().iter().find(|p| p["key"] == "missing").unwrap()["dynamic"], true);
    let mut st = statuses(&["php"]);
    st.get_mut("node").unwrap().policy = Some(Policy { code: "older-lts", want: "v26".into() });
    let s = status_json(&st);
    assert_eq!(s["items"]["php"]["state"], "missing");
    assert_eq!(s["items"]["node"]["policy"]["want"], "v26");
    assert_eq!(s["summary"]["missing"], 1);
    let p = plan(&["php"], &no_opts(), &Distro::of(Fam::Debian), &st).to_json();
    assert_eq!(p["steps"][0]["key"], "php");
    assert_eq!(p["needs_sudo"], true);
    assert!(p["script"].as_str().unwrap().starts_with("#!/usr/bin/env bash"));
}

#[test]
fn dates() {
    use super::policy::civil;
    assert_eq!(civil(0), (1970, 1, 1));
    assert_eq!(civil(11_016), (2000, 2, 29));
    assert_eq!(civil(20_000), (2024, 10, 4));
    assert_eq!(civil(20_785), (2026, 11, 28));
}

/// Writes plan scripts for a real run in a throwaway container: `NX_DEPS_OUT=/dir cargo test write_container_plans
/// -- --ignored`. Debian 12 without curl / unzip: curl, unzip, Node.js LTS (fnm) and PHP from sury with four
/// extensions.
#[test]
#[ignore]
fn write_container_plans() {
    let Ok(out) = std::env::var("NX_DEPS_OUT") else { return };
    let mut d = Distro::of(Fam::Debian);
    d.pretty = "Debian GNU/Linux 12 (bookworm)".into();
    let mut opts = no_opts();
    opts.insert("php".into(), ["mbstring", "xml", "curl", "bcmath"].iter().map(|s| s.to_string()).collect());
    let p = plan(&["php", "node"], &opts, &d, &statuses(&["curl", "unzip", "php", "node"]));
    crate::os::fs::write(Path::new(&out).join("debian-php-node.sh"), &p.script).unwrap();
    crate::os::fs::write(Path::new(&out).join("debian-php-node.json"), serde_json::to_string_pretty(&p.to_json()).unwrap()).unwrap();
    // Node again (it is there): libatomic first, then the LTS checked by running node
    let mut force = no_opts();
    force.insert("_force".into(), vec!["node".into()]);
    let p = plan(&["node"], &force, &d, &statuses(&["libatomic"]));
    crate::os::fs::write(Path::new(&out).join("debian-node-again.sh"), &p.script).unwrap();
    // more extensions on the installed PHP (asked on purpose)
    let mut o = no_opts();
    o.insert("_force".into(), vec!["php".into()]);
    o.insert("php".into(), ["mbstring", "sqlite3", "intl", "zip"].iter().map(|s| s.to_string()).collect());
    let p = plan(&["php"], &o, &d, &statuses(&[]));
    crate::os::fs::write(Path::new(&out).join("debian-php-ext.sh"), &p.script).unwrap();
    for f in [Fam::Arch, Fam::Debian, Fam::Fedora, Fam::Suse] {
        let p = plan(&DEPS.iter().map(|d| d.key).collect::<Vec<_>>(), &no_opts(), &Distro::of(f), &all_missing());
        crate::os::fs::write(Path::new(&out).join(format!("all-{f:?}.sh").to_lowercase()), &p.script).unwrap();
    }
}

/// `sdkmanager --list` in both formats: the old one (`a;b | version | description`) and the one of command-line tools
/// 24+ (`a/b   version   description`, a wrapper of `android sdk`). The newest stable path is picked, release
/// candidates are left out by their version column, and avdmanager gets the `;` form.
#[test]
fn sdk_pick_reads_both_sdkmanager_formats() {
    let old = "Installed packages:\n  Path | Version | Description | Location\n  ------- | ------- | ------- | -------\n  cmdline-tools;latest | 13.0 | Tools | cmdline-tools/latest\n\nAvailable Packages:\n  build-tools;35.0.0 | 35.0.0 | BT 35\n  build-tools;36.0.0-rc1 | 36.0.0 rc1 | BT 36 rc\n  ndk;26.3.11579264 | 26.3.11579264 | NDK\n  ndk;27.0.11718014 | 27.0.11718014 rc1 | NDK\n  platforms;android-35 | 2 | Platform 35\n  system-images;android-35;google_apis;x86_64 | 9 | Image\n";
    let new = "WARNING: The SDK Manager CLI tool (sdkmanager) is deprecated. Android CLI will be used instead.\n\nInstalled packages:\n  cmdline-tools/latest      unknown  ->  24.0.0  Android SDK Command-line Tools (latest)\nAvailable packages:\n  build-tools/37.0.0        37.0.0                Android SDK Build-Tools 37\n  build-tools/38.0.0-rc1    38.0.0-rc.1           Android SDK Build-Tools 38-rc1\n  ndk/30.0.16138531         30.0.16138531-rc.3    NDK (Side by side)\n  ndk/30.0.16248370         30.0.16248370         NDK (Side by side)\n  platforms/android-37.2    2.0.0                 Android SDK Platform 37.2\n  platforms/android-38.0-beta1 1.0.0              Android SDK Platform 38 beta\n  system-images/android-36/google_apis/x86_64 7.0.0 Google APIs Intel x86_64 Atom System Image\n";
    for (name, tool, list, want) in [
        ("old", "sdkmanager", old, "build-tools;35.0.0|ndk;26.3.11579264|platforms;android-35|system-images;android-35;google_apis;x86_64|system-images;android-35;google_apis;x86_64"),
        ("new", "sdkmanager", new, "build-tools/37.0.0|ndk/30.0.16248370|platforms/android-37.2|system-images/android-36/google_apis/x86_64|system-images;android-36;google_apis;x86_64"),
        // the Android CLI: `android --sdk=SDK sdk list --all`, the same columns (any other arguments: no list)
        ("cli", "android", new, "build-tools/37.0.0|ndk/30.0.16248370|platforms/android-37.2|system-images/android-36/google_apis/x86_64|system-images;android-36;google_apis;x86_64"),
    ] {
        let dir = scratch(&format!("sdkpick-{name}"));
        let sm = dir.join(tool);
        let guard = if tool == "android" { "[ \"$2 $3 $4\" = \"sdk list --all\" ] || exit 2\n" } else { "[ \"$2\" = --list ] || exit 2\n" };
        crate::os::fs::write(&sm, format!("#!/bin/sh\n{guard}cat <<'LIST'\n{list}LIST\n")).unwrap();
        crate::os::fs::set_permissions(&sm, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let body = format!(
            r#"sm='{}'
bt=$(nx_sdk_pick "$sm" x '^build-tools[;/][0-9]+\.[0-9]+\.[0-9]+$')
ndk=$(nx_sdk_pick "$sm" x '^ndk[;/][0-9]+\.[0-9]+\.[0-9]+$')
pf=$(nx_sdk_pick "$sm" x '^platforms[;/]android-[0-9]+(\.[0-9]+)?$')
img=$(nx_sdk_pick "$sm" x '^system-images[;/]android-[0-9]+[;/]google_apis[;/]x86_64$')
echo "RESULT $bt|$ndk|$pf|$img|$(nx_sdk_semi "$img")""#,
            sm.display()
        );
        let (ok, out) = run_bash(&dir, &scripts::standalone(&body), None, &[]);
        assert!(ok, "{name}: {out}");
        assert!(out.contains(&format!("RESULT {want}")), "{name}: {out}");
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}

/// Wine and the Windows .exe builds, in a dry run: Wine first (its prefix, the fonts when ticked), then Python for
/// Windows from python.org, PyInstaller and build-exe; nothing written.
#[test]
fn wine_and_exe_builds_dry_run() {
    let dir = scratch("wine");
    let mut d = Distro::of(Fam::Debian);
    d.pretty = "Debian test".into();
    let mut opts = no_opts();
    opts.insert("wine".into(), vec!["corefonts".into()]);
    let p = plan(&["wine-pyinstaller"], &opts, &d, &statuses(&["wine", "wine-pyinstaller"]));
    assert_eq!(keys(&p), ["wine", "wine-pyinstaller"]);
    assert!(p.needs_sudo);
    assert!(!p.steps[1].needs_sudo, "the build prefix needs no sudo");
    let script = p.script.replace("if ! sudo -v; then", "if false; then").replace("  ( while kill -0 \"$$\" 2>/dev/null; do sudo -n -v 2>/dev/null; sleep 50; done ) &\n", "");
    let (ok, out) = run_bash(&dir, &script, None, &[("NEXIMUS_DEPS_DRY_RUN", "1")]);
    assert!(ok, "{out}");
    for s in [
        "[dry run] sudo DEBIAN_FRONTEND=noninteractive apt-get install -y wine wine64 winetricks",
        "wineboot --init",
        "winetricks -q corefonts",
        "[dry run] download https://www.python.org/ftp/python/3.12.10/python-3.12.10-amd64.exe",
        "-m pip install --upgrade --disable-pip-version-check pip pyinstaller",
        "[dry run] write ~/.local/bin/build-exe",
        "2 ok, 0 failed, 0 skipped",
    ] {
        assert!(out.contains(s), "missing {s:?} in:\n{out}");
    }
    assert_eq!(crate::os::fs::read_dir(dir.join("home")).unwrap().count(), 0, "the dry run wrote into HOME");
    // without the option: no fonts; Arch checks [multilib] before pacman
    let mut a = Distro::of(Fam::Arch);
    a.pretty = "Arch test".into();
    let p = plan(&["wine"], &no_opts(), &a, &statuses(&["wine"]));
    assert!(!p.script.contains("corefonts"));
    assert!(p.script.contains("'^\\[multilib\\]' /etc/pacman.conf") && p.script.contains("sudo pacman -S --needed --noconfirm wine wine-mono wine-gecko winetricks"));
    // build-exe is the user's tool, with the default Python version in place
    let b = scripts::build_exe_script();
    assert!(b.starts_with("#!/usr/bin/env bash") && b.contains("PY_VERSION=\"${PY_VERSION:-3.12.10}\"") && !b.contains("@PY@"));
    let _ = crate::os::fs::remove_dir_all(&dir);
}

/// Command-line tools without sdkmanager: the Android CLI installs (`android --sdk=SDK sdk install`, packages in the
/// `/` form) and needs no license step.
#[test]
fn sdk_install_through_the_android_cli() {
    let dir = scratch("sdkcli");
    let sdk = dir.join("sdk");
    let bin = sdk.join("cmdline-tools/latest/bin");
    crate::os::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("calls.log");
    let android = bin.join("android");
    crate::os::fs::write(&android, format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display())).unwrap();
    crate::os::fs::set_permissions(&android, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let body = format!(
        r#"sdk='{}'
sm=$(nx_sdk_tool "$sdk")
echo "TOOL $(basename "$sm")"
nx_sdk_accept "$sm" "$sdk"
nx_sdk_install "$sm" "$sdk" platform-tools 'build-tools;37.0.0' ndk/30.0.16248370"#,
        sdk.display()
    );
    let (ok, out) = run_bash(&dir, &scripts::standalone(&body), None, &[]);
    assert!(ok, "{out}");
    assert!(out.contains("TOOL android"), "{out}");
    let calls = crate::os::fs::read_to_string(&log).unwrap();
    assert_eq!(calls.trim(), format!("--sdk={} sdk install platform-tools build-tools/37.0.0 ndk/30.0.16248370", sdk.display()));
    let _ = crate::os::fs::remove_dir_all(&dir);
}
