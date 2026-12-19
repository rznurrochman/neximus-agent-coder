use super::*;
use std::cell::RefCell;
use std::fs;

const DAY: i64 = 86_400;

/// A fresh folder for one test (under the temp folder of the test run).
fn base(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().canonicalize().unwrap().join(format!("nx-clean-temp-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// A made-up machine under `b`; "now" is 30 days ahead, so what is made now is 30 days old.
fn env_at(b: &Path) -> Env {
    let uid = unsafe { libc::geteuid() };
    Env {
        home: b.join("home"),
        uid,
        vars: HashMap::new(),
        tmp_roots: vec![b.join("tmp"), b.join("vartmp")],
        mount_roots: vec![b.join("media")],
        pacman_dir: b.join("pacman/pkg"),
        pacman_lock: b.join("pacman/db.lck"),
        apt_dir: b.join("apt/archives"),
        dnf_dirs: vec![b.join("dnf")],
        path: vec![b.join("bin")],
        proc_root: PathBuf::from("/proc"),
        now: super::super::now_ms() / 1000 + 30 * DAY,
    }
}

fn write(p: &Path, bytes: usize) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![7u8; bytes]).unwrap();
}

/// Sets the access and change times of `p` (not following a link).
fn set_time(p: &Path, secs: i64) {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
    let t = libc::timespec { tv_sec: secs as libc::time_t, tv_nsec: 0 };
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
    assert_eq!(r, 0, "utimensat {}", p.display());
}

fn no_sudo(_: &[&str]) -> Result<String, String> {
    panic!("no root command expected")
}

fn ids(f: &Found) -> Vec<String> {
    let mut v: Vec<String> = f.items.iter().map(|i| i.id.clone()).collect();
    v.sort();
    v
}

fn reason<'a>(f: &'a Found, p: &Path) -> Option<&'a Skipped> {
    f.skipped.iter().find(|s| Path::new(&s.path) == p)
}

/// A child process of this test, killed when dropped.
struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_open(pid: u32, file: &Path) {
    for _ in 0..100 {
        if let Ok(rd) = fs::read_dir(format!("/proc/{pid}/fd")) {
            if rd.flatten().any(|e| fs::read_link(e.path()).map(|t| t == file).unwrap_or(false)) {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the child never opened {}", file.display());
}

#[test]
fn cleaner_temp_options_and_sudo_kinds() {
    let o: TempOptions = serde_json::from_str("{\"tmp\":true}").unwrap();
    assert_eq!(o, TempOptions { tmp: true, ..Default::default() });
    let back: TempOptions = serde_json::from_str(&serde_json::to_string(&o).unwrap()).unwrap();
    assert_eq!(back, o);
    let it = |k: &str| Item { section: Some(Section::Temp), kind: k.into(), ..Default::default() };
    assert!(needs_sudo(&it("tmp-root")) && needs_sudo(&it("pkgcache")));
    for k in ["tmp", "appcache", "trash", "devcache"] {
        assert!(!needs_sudo(&it(k)), "{k}");
    }
    assert!(!needs_sudo(&Item { section: Some(Section::Cache), kind: "pkgcache".into(), ..Default::default() }));
    for n in [".X11-unix", ".ICE-unix", ".X0-lock", "systemd-private-abc-bluetooth.service-x", "ssh-XXXX", "tmux-1000", "pulse-abc", "keyring-x", "runtime-me", "neximus-1", "snap-private-tmp", "x.sock"] {
        assert!(special_tmp(n), "{n}");
    }
    for n in ["old-build", "rust_mozprofile", "foo.txt", "screenshot.png"] {
        assert!(!special_tmp(n), "{n}");
    }
    assert_eq!(jetbrains_process("PyCharm2024.3"), "pycharm");
    assert_eq!(jetbrains_process("IntelliJIdea2025.1"), "idea");
    assert_eq!(jetbrains_process("RustRover2024.2"), "rustrover");
}

#[test]
fn cleaner_temp_vercmp_like_pacman() {
    use std::cmp::Ordering::*;
    assert_eq!(vercmp("1.0-1", "1.0-1"), Equal);
    assert_eq!(vercmp("1.10-1", "1.9-1"), Greater);
    assert_eq!(vercmp("1.0-2", "1.0-1"), Greater);
    assert_eq!(vercmp("1:0.5-1", "2.0-1"), Greater);
    assert_eq!(vercmp("1.0rc1-1", "1.0-1"), Less);
    assert_eq!(vercmp("1.0.1-1", "1.0-1"), Greater);
    assert_eq!(vercmp("1.0a-1", "1.0b-1"), Less);
    assert_eq!(vercmp("2024.01.02-1", "2024.1.10-1"), Less);
    assert_eq!(pacman_parts("foo-bar-1.2-3-x86_64.pkg.tar.zst"), Some(("foo-bar".into(), "1.2-3".into(), "x86_64".into())));
    assert_eq!(pacman_parts("x.pkg.tar.zst"), None);
}

#[test]
fn cleaner_temp_tmp_entries() {
    let b = base("tmp");
    let env = env_at(&b);
    let tmp = b.join("tmp");
    let vt = b.join("vartmp");
    write(&tmp.join("old-file"), 5000);
    write(&tmp.join("old-dir/a/b/f"), 20_000);
    write(&tmp.join("old-dir/g"), 10);
    write(&vt.join("var-old"), 10);
    // made within the last day (by the made-up clock): newer than the cutoff
    write(&tmp.join("recent-dir/inner"), 10);
    set_time(&tmp.join("recent-dir/inner"), env.now - 3600);
    // 5 days old: kept with 10 days, offered with 3
    write(&tmp.join("five-days"), 10);
    set_time(&tmp.join("five-days"), env.now - 5 * DAY);
    // session folders: never offered, never even listed
    for s in [".X11-unix/X0", ".ICE-unix/1", "systemd-private-abc/tmp/x", "tmux-1000/default", "ssh-abc/agent"] {
        write(&tmp.join(s), 1);
    }
    // a folder with a live socket inside
    fs::create_dir_all(tmp.join("sock-dir")).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(tmp.join("sock-dir/s")).unwrap();
    // a link to a big folder outside: only the link is offered, the target is never touched
    write(&b.join("outside/precious"), 200_000);
    std::os::unix::fs::symlink(b.join("outside"), tmp.join("link")).unwrap();
    // a file held open by a running program, a folder that is one's working folder
    write(&tmp.join("busy-dir/held.txt"), 10);
    fs::create_dir_all(tmp.join("busy-cwd")).unwrap();
    let held = tmp.join("busy-dir/held.txt");
    let tail = Child(std::process::Command::new("tail").arg("-f").arg(&held).stdout(std::process::Stdio::null()).spawn().unwrap());
    let sleep = Child(std::process::Command::new("sleep").arg("60").current_dir(tmp.join("busy-cwd")).spawn().unwrap());
    wait_open(tail.0.id(), &held);
    let procs = platform::processes();
    let cancel = AtomicBool::new(false);
    let o = TempOptions { tmp: true, tmp_days: 10, ..Default::default() };
    let f = scan_in(&o, &env, &procs, &cancel, &mut |_| {});
    let p = |s: &str| tmp.join(s).to_string_lossy().into_owned();
    let mut want = vec![format!("t:tmp:{}", p("link")), format!("t:tmp:{}", p("old-dir")), format!("t:tmp:{}", p("old-file")), format!("t:tmp:{}", vt.join("var-old").to_string_lossy())];
    want.sort();
    assert_eq!(ids(&f), want);
    assert!(f.items.iter().all(|i| i.section == Some(Section::Temp) && i.kind == "tmp"));
    let dir = f.items.iter().find(|i| i.path == p("old-dir")).unwrap();
    assert_eq!(dir.files, 2);
    assert!(dir.size >= 20_000, "{}", dir.size);
    assert!(dir.note.contains("temporary folder") && dir.note.contains("30 days"), "{}", dir.note);
    let link = f.items.iter().find(|i| i.path == p("link")).unwrap();
    assert!(link.size <= 4096 && link.files == 1, "the link itself, not its target");
    assert!(reason(&f, &tmp.join("recent-dir")).unwrap().reason.contains("last 10 days"));
    assert!(reason(&f, &tmp.join("recent-dir")).unwrap().detail.contains("recent-dir/inner"));
    assert!(reason(&f, &tmp.join("five-days")).is_some());
    assert!(reason(&f, &tmp.join("sock-dir")).unwrap().reason.contains("socket"));
    let busy = reason(&f, &tmp.join("busy-dir")).unwrap();
    assert!(busy.reason.contains("open") && busy.detail.contains("tail"), "{busy:?}");
    assert!(reason(&f, &tmp.join("busy-cwd")).unwrap().detail.contains("sleep"));
    for s in [".X11-unix", ".ICE-unix", "systemd-private-abc", "tmux-1000", "ssh-abc"] {
        assert!(reason(&f, &tmp.join(s)).is_none() && !f.items.iter().any(|i| i.path == p(s)), "{s}");
    }
    // 3 days: the five-day-old file too
    let f3 = scan_in(&TempOptions { tmp: true, tmp_days: 3, ..Default::default() }, &env, &procs, &cancel, &mut |_| {});
    assert!(f3.items.iter().any(|i| i.path == p("five-days")));
    // nothing ticked: nothing
    assert!(scan_in(&TempOptions::default(), &env, &procs, &cancel, &mut |_| {}).items.is_empty());

    // deleting: the items go, the link's target stays; never with sudo
    let log = RunLog::create(&b.join("logs"), "test");
    for it in &f.items {
        assert!(matches!(delete_in(it, &log, &no_sudo, &env, &procs), Gone::All(_)), "{}", it.path);
    }
    assert!(!tmp.join("old-dir").exists() && !tmp.join("old-file").exists() && fs::symlink_metadata(tmp.join("link")).is_err());
    assert!(b.join("outside/precious").exists());
    // checked again before deleting: open, outside the temp folders, a session folder
    let fake = |path: &Path| Item { id: "t:tmp:x".into(), section: Some(Section::Temp), kind: "tmp".into(), path: path.to_string_lossy().into_owned(), ..Default::default() };
    assert!(matches!(delete_in(&fake(&tmp.join("busy-dir")), &log, &no_sudo, &env, &procs), Gone::Skipped(ref w) if w.contains("tail")));
    assert!(matches!(delete_in(&fake(&b.join("outside")), &log, &no_sudo, &env, &procs), Gone::Skipped(_)));
    assert!(matches!(delete_in(&fake(&tmp.join(".X11-unix")), &log, &no_sudo, &env, &procs), Gone::Skipped(_)));
    assert!(matches!(delete_in(&fake(&tmp.join("sock-dir")), &log, &no_sudo, &env, &procs), Gone::Skipped(_)));
    assert!(matches!(delete_in(&fake(&tmp.join("old-dir/../busy-dir")), &log, &no_sudo, &env, &procs), Gone::Skipped(_)));
    assert!(held.exists() && tmp.join("sock-dir/s").exists() && tmp.join(".X11-unix/X0").exists());
    let text = fs::read_to_string(&log.path).unwrap();
    assert!(text.contains("DELETED") && text.contains("[tmp]") && text.contains("SKIPPED"));
    drop(tail);
    drop(sleep);

    // other users' entries (here: a made-up uid, so this user's files look like someone else's)
    let mut other = env.clone();
    other.uid = env.uid.wrapping_add(4242);
    write(&tmp.join("root-old/x"), 10);
    let mine_only = scan_in(&TempOptions { tmp: true, tmp_days: 10, ..Default::default() }, &other, &[], &cancel, &mut |_| {});
    assert!(mine_only.items.is_empty());
    assert!(mine_only.notes.iter().any(|n| n.contains("root or other users")), "{:?}", mine_only.notes);
    let fr = scan_in(&TempOptions { tmp: true, tmp_days: 10, tmp_root: true, ..Default::default() }, &other, &[], &cancel, &mut |_| {});
    let ri = fr.items.iter().find(|i| i.path == p("root-old")).expect("root-old listed");
    assert_eq!(ri.kind, "tmp-root");
    assert!(ri.label.contains("owner:") && ri.note.contains("sudo") && needs_sudo(ri));
    let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
    let sudo = |a: &[&str]| -> Result<String, String> {
        calls.borrow_mut().push(a.iter().map(|s| s.to_string()).collect());
        Ok(String::new())
    };
    assert!(matches!(delete_in(ri, &log, &sudo, &other, &[]), Gone::All(_)));
    assert_eq!(*calls.borrow(), vec![vec!["rm".to_string(), "-rf".into(), "--one-file-system".into(), "--".into(), p("root-old")]]);
    // never a path outside the temp folders, never a session folder, even as root
    let mut bad = ri.clone();
    bad.path = b.join("outside").to_string_lossy().into_owned();
    assert!(matches!(delete_in(&bad, &log, &sudo, &other, &[]), Gone::Skipped(_)));
    bad.path = p(".X11-unix");
    assert!(matches!(delete_in(&bad, &log, &sudo, &other, &[]), Gone::Skipped(_)));
    assert_eq!(calls.borrow().len(), 1);
    let fail = |_: &[&str]| -> Result<String, String> { Err("needs the sudo password".into()) };
    assert!(matches!(delete_in(ri, &log, &fail, &other, &[]), Gone::Failed(_)));
    let _ = fs::remove_dir_all(&b);
}

#[test]
fn cleaner_temp_app_dev_and_trash() {
    let b = base("home");
    let mut env = env_at(&b);
    let h = env.home.clone();
    let c = h.join(".cache");
    write(&c.join("thumbnails/large/a.png"), 3000);
    write(&c.join("mozilla/firefox/abc.default/cache2/entries/x"), 4000);
    write(&c.join("some-app/blob"), 100);
    write(&c.join("pip/http/x"), 100); // Global caches
    write(&c.join("neximus/x"), 100); // the app's own
    write(&c.join("nx-ports/build.lock"), 1);
    write(&c.join("JetBrains/PyCharm2024.3/caches/x"), 500); // the dev part
    write(&c.join("ccache/0/1/obj"), 700);
    write(&c.join("ccache/ccache.conf"), 10);
    fs::create_dir_all(c.join("empty")).unwrap();
    write(&c.join("google-chrome/Default/Cache/data_0"), 100);
    write(&c.join("loose-file"), 100);
    std::os::unix::fs::symlink(b.join("elsewhere"), c.join("linked")).unwrap();
    // VS Code: caches and logs, never the settings
    let code = h.join(".config/Code");
    for s in ["Cache/x", "CachedData/x", "logs/20260101/main.log", "User/settings.json", "User/globalStorage/state.vscdb"] {
        write(&code.join(s), 100);
    }
    write(&h.join(".config/Cursor/GPUCache/x"), 100);
    // pub cache (PUB_CACHE), the Android SDK cache (not the emulators)
    env.vars.insert("PUB_CACHE".into(), b.join("pub").to_string_lossy().into_owned());
    write(&b.join("pub/hosted/pub.dev/http-1.0/lib.dart"), 100);
    write(&b.join("pub/bin/tool"), 100);
    write(&h.join(".android/cache/sdkbin-1_abc"), 100);
    write(&h.join(".android/avd/pixel.avd/userdata.img"), 100);
    // Trash: home and a drive
    for n in ["a.txt", "b"] {
        write(&h.join(format!(".local/share/Trash/files/{n}")), 100);
        write(&h.join(format!(".local/share/Trash/info/{n}.trashinfo")), 10);
    }
    write(&h.join(".local/share/Trash/directorysizes"), 10);
    write(&b.join(format!("media/USB/.Trash-{}/files/c", env.uid)), 100);
    write(&b.join(format!("media/USB/.Trash-{}/info/c.trashinfo", env.uid)), 10);
    write(&b.join("media/USB/.Trash-99999/files/someone-else"), 100);
    // the browser holds its cache open; Cursor "runs"
    let held = c.join("google-chrome/Default/Cache/data_0");
    let tail = Child(std::process::Command::new("tail").arg("-f").arg(&held).stdout(std::process::Stdio::null()).spawn().unwrap());
    wait_open(tail.0.id(), &held);
    // (only this test's own processes: a browser or editor the user runs now must not change the result)
    let mut procs: Vec<Proc> = platform::processes().into_iter().filter(|p| p.pid == tail.0.id()).collect();
    assert_eq!(procs.len(), 1);
    procs.push(Proc { pid: 999_999_999, name: "cursor".into(), cwd: None });
    let cancel = AtomicBool::new(false);
    let o = TempOptions { app_cache: true, dev: true, trash: true, ..Default::default() };
    let f = scan_in(&o, &env, &procs, &cancel, &mut |_| {});
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut want = vec![
        format!("t:appcache:{}", s(&c.join("mozilla"))),
        format!("t:appcache:{}", s(&c.join("some-app"))),
        format!("t:appcache:{}", s(&c.join("thumbnails"))),
        format!("t:devcache:{}", s(&code.join("Cache"))),
        format!("t:devcache:{}", s(&code.join("CachedData"))),
        format!("t:devcache:{}", s(&code.join("logs"))),
        format!("t:devcache:{}", s(&c.join("JetBrains/PyCharm2024.3"))),
        format!("t:devcache:{}", s(&b.join("pub/hosted"))),
        format!("t:devcache:{}", s(&h.join(".android/cache"))),
        format!("t:devcache:{}", s(&c.join("ccache"))),
        format!("t:trash:{}", s(&h.join(".local/share/Trash"))),
        format!("t:trash:{}", s(&b.join(format!("media/USB/.Trash-{}", env.uid)))),
    ];
    want.sort();
    assert_eq!(ids(&f), want);
    let by = |id_end: &Path| f.items.iter().find(|i| Path::new(&i.path) == id_end).unwrap();
    assert_eq!(by(&c.join("mozilla")).label, "Firefox cache");
    assert_eq!(by(&c.join("thumbnails")).label, "Thumbnails (picture previews)");
    assert_eq!(by(&code.join("logs")).label, "VS Code · logs");
    assert_eq!(by(&h.join(".local/share/Trash")).label, "Trash (2 items)");
    assert_eq!(by(&b.join(format!("media/USB/.Trash-{}", env.uid))).label, "Trash on USB (1 item)");
    let cc = by(&c.join("ccache"));
    assert_eq!(cc.files, 1, "ccache.conf is not counted");
    assert!(f.items.iter().all(|i| i.size > 0 && i.files > 0 && i.section == Some(Section::Temp)));
    assert_eq!(reason(&f, &c.join("pip")).unwrap().reason, "listed under Global caches");
    assert!(reason(&f, &c.join("google-chrome")).unwrap().detail.contains("tail"));
    assert!(reason(&f, &h.join(".config/Cursor/GPUCache")).unwrap().reason.contains("Cursor is running"));

    // deleting
    let log = RunLog::create(&b.join("logs"), "test");
    for it in &f.items {
        assert!(matches!(delete_in(it, &log, &no_sudo, &env, &procs), Gone::All(_)), "{}", it.path);
    }
    assert!(!c.join("mozilla").exists() && !code.join("Cache").exists() && !code.join("logs").exists());
    assert!(code.join("User/settings.json").exists() && code.join("User/globalStorage/state.vscdb").exists());
    assert!(c.join("ccache/ccache.conf").exists() && !c.join("ccache/0").exists());
    assert!(b.join("pub/bin/tool").exists() && !b.join("pub/hosted").exists());
    assert!(h.join(".android/avd/pixel.avd/userdata.img").exists() && !h.join(".android/cache").exists());
    assert!(c.join("pip/http/x").exists() && c.join("neximus/x").exists() && c.join("google-chrome/Default/Cache/data_0").exists());
    let t = h.join(".local/share/Trash");
    assert!(t.join("files").is_dir() && t.join("info").is_dir(), "the Trash folders stay");
    assert_eq!(fs::read_dir(t.join("files")).unwrap().count() + fs::read_dir(t.join("info")).unwrap().count(), 0);
    assert!(!t.join("directorysizes").exists());
    assert!(b.join("media/USB/.Trash-99999/files/someone-else").exists());
    // checked again: not one of the places, busy
    let fake = |kind: &str, p: &Path| Item { id: format!("t:{kind}:x"), section: Some(Section::Temp), kind: kind.into(), path: s(p), ..Default::default() };
    for (k, p) in [("devcache", code.join("User")), ("appcache", c.join("pip")), ("appcache", c.join("neximus")), ("appcache", h.join(".config")), ("trash", b.join("media/USB/.Trash-99999")), ("devcache", h.join(".android/avd"))] {
        assert!(matches!(delete_in(&fake(k, &p), &log, &no_sudo, &env, &procs), Gone::Skipped(_)), "{k} {}", p.display());
        assert!(p.exists());
    }
    assert!(matches!(delete_in(&fake("appcache", &c.join("google-chrome")), &log, &no_sudo, &env, &procs), Gone::Skipped(ref w) if w.contains("tail")));
    write(&h.join(".config/Cursor/GPUCache/x"), 1);
    assert!(matches!(delete_in(&fake("devcache", &h.join(".config/Cursor/GPUCache")), &log, &no_sudo, &env, &procs), Gone::Skipped(ref w) if w.contains("Cursor")));
    drop(tail);
    let _ = fs::remove_dir_all(&b);
}

fn script(dir: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn cleaner_temp_package_caches() {
    let b = base("pkg");
    let env = env_at(&b);
    let pk = env.pacman_dir.clone();
    for (f, n) in [("foo-1.0-1-x86_64.pkg.tar.zst", 10_000), ("foo-1.0-1-x86_64.pkg.tar.zst.sig", 100), ("foo-1.10-1-x86_64.pkg.tar.zst", 10_000), ("foo-1.9-1-x86_64.pkg.tar.zst", 10_000), ("bar-2.0-1-any.pkg.tar.zst", 10_000)] {
        write(&pk.join(f), n);
    }
    let cancel = AtomicBool::new(false);
    let o = TempOptions { packages: true, ..Default::default() };
    // without paccache: the versions older than the 2 newest, with their signatures
    let f = scan_in(&o, &env, &[], &cancel, &mut |_| {});
    assert_eq!(ids(&f), vec!["t:pkgcache:pacman".to_string()]);
    let it = &f.items[0];
    assert_eq!(it.label, "pacman package cache (keeps the 2 newest versions)");
    assert_eq!(it.files, 2);
    assert!(it.size >= 10_000 && it.note.contains("1 older package file") && it.note.contains("sudo"), "{}", it.note);
    assert!(needs_sudo(it));
    let calls: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let sudo = |a: &[&str]| -> Result<String, String> {
        calls.borrow_mut().push(a.join(" "));
        Ok(String::new())
    };
    let log = RunLog::create(&b.join("logs"), "test");
    assert!(matches!(delete_in(it, &log, &sudo, &env, &[]), Gone::All(n) if n == it.size));
    let old = pk.join("foo-1.0-1-x86_64.pkg.tar.zst");
    assert_eq!(calls.borrow().last().unwrap(), &format!("rm -f -- {} {}.sig", old.display(), old.display()));
    // with paccache: its dry run decides, its remove deletes
    script(&b.join("bin"), "paccache", "for a; do case \"$prev\" in -c) d=$a;; esac; prev=$a; done\ncase \" $* \" in *\" -d \"*) printf '==> Candidate packages:\\n'; printf '%s\\0' \"$d/foo-1.9-1-x86_64.pkg.tar.zst\"; printf '\\n==> finished dry run: 1 candidates (disk space saved: 9.8 KiB)\\n';; esac");
    let f = scan_in(&o, &env, &[], &cancel, &mut |_| {});
    let it = &f.items[0];
    assert_eq!(it.files, 1);
    assert!(it.note.contains("paccache"));
    assert!(matches!(delete_in(it, &log, &sudo, &env, &[]), Gone::All(_)));
    assert_eq!(calls.borrow().last().unwrap(), &format!("paccache -r -k2 -c {}", pk.display()));
    // pacman running: left alone
    write(&env.pacman_lock, 0);
    let f = scan_in(&o, &env, &[], &cancel, &mut |_| {});
    assert!(f.items.is_empty() && reason(&f, &pk).unwrap().detail.contains("lock"));
    assert!(matches!(delete_in(it, &log, &sudo, &env, &[]), Gone::Skipped(_)));
    fs::remove_file(&env.pacman_lock).unwrap();
    fs::remove_dir_all(&pk).unwrap();
    // apt and dnf: only with their programs
    write(&env.apt_dir.join("vim_9.0_amd64.deb"), 5000);
    write(&env.apt_dir.join("partial/x.deb"), 100);
    write(&b.join("dnf/fedora-abc/packages/vim-9.0.rpm"), 5000);
    assert!(scan_in(&o, &env, &[], &cancel, &mut |_| {}).items.is_empty());
    script(&b.join("bin"), "apt-get", "exit 0");
    script(&b.join("bin"), "dnf", "exit 0");
    let f = scan_in(&o, &env, &[], &cancel, &mut |_| {});
    assert_eq!(ids(&f), vec!["t:pkgcache:apt".to_string(), format!("t:pkgcache:dnf:{}", b.join("dnf").display())]);
    let apt = f.items.iter().find(|i| i.id == "t:pkgcache:apt").unwrap();
    assert_eq!(apt.files, 2);
    assert!(apt.label.contains("apt"));
    for i in &f.items {
        assert!(matches!(delete_in(i, &log, &sudo, &env, &[]), Gone::All(_)));
    }
    let n = calls.borrow().len();
    assert_eq!(&calls.borrow()[n - 2..], &["apt-get clean".to_string(), "dnf clean packages".to_string()]);
    // a package manager running: skipped
    let procs = vec![Proc { pid: 7, name: "apt-get".into(), cwd: None }];
    let f = scan_in(&o, &env, &procs, &cancel, &mut |_| {});
    assert!(f.items.is_empty() && f.skipped.len() == 2);
    // never another folder
    let mut bad = apt.clone();
    bad.path = b.join("dnf").to_string_lossy().into_owned();
    assert!(matches!(delete_in(&bad, &log, &sudo, &env, &[]), Gone::Skipped(_)));
    assert_eq!(calls.borrow().len(), n);
    let _ = fs::remove_dir_all(&b);
}
