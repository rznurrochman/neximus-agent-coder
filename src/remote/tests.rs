//! A check against a throwaway sshd of this user on 127.0.0.1 (temporary keys and files only):
//! `NEXIMUS_SSHD_TEST=1 cargo test sshd -- --nocapture`. Skipped without the variable or without /usr/bin/sshd.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::fs::RemoteFs;
use super::*;
use serde_json::json;
use std::path::Path;
use crate::os::process::{Command, Stdio};
use std::time::Duration;

/// A throwaway sshd of this user on 127.0.0.1 (temporary host key, user key and files), stopped and removed when
/// dropped. It holds ENV_LOCK (it sets NEXIMUS_SSH_DIR). None without NEXIMUS_SSHD_TEST or /usr/bin/sshd.
pub(crate) struct TestSshd {
    pub tmp: std::path::PathBuf,
    pub ssh_dir: std::path::PathBuf,
    pub port: u16,
    /// the saved server (no host key saved yet)
    pub srv: serde_json::Value,
    child: crate::os::process::Child,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TestSshd {
    pub fn start(tag: &str, offset: u16) -> Option<TestSshd> {
        if std::env::var("NEXIMUS_SSHD_TEST").is_err() || !Path::new("/usr/bin/sshd").nx_exists() {
            return None;
        }
        let lock = super::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("nx-{tag}-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&tmp);
        let ssh_dir = tmp.join("ssh");
        crate::os::fs::create_dir_all(&ssh_dir).unwrap();
        std::env::set_var("NEXIMUS_SSH_DIR", &ssh_dir);
        for k in ["SSH_ASKPASS", "SSH_ASKPASS_REQUIRE", "NEXIMUS_SSH_PASSWORD", "NEXIMUS_SSH_ONCE"] {
            std::env::remove_var(k);
        }
        let host_key = tmp.join("host_ed25519");
        assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&host_key).status().unwrap().success());
        keys::generate("id_ed25519", "ed25519", None, "test", "").unwrap();
        let auth = tmp.join("authorized_keys");
        crate::os::fs::write(&auth, keys::public_key("id_ed25519").unwrap() + "\n").unwrap();
        let port = 22000 + (std::process::id() % 1900) as u16 + offset;
        let child = Command::new("/usr/bin/sshd")
            .args(["-D", "-e", "-f", "/dev/null"])
            .arg("-o").arg(format!("Port={port}"))
            .arg("-o").arg("ListenAddress=127.0.0.1")
            .arg("-o").arg(format!("HostKey={}", host_key.display()))
            .arg("-o").arg(format!("AuthorizedKeysFile={}", auth.display()))
            .arg("-o").arg("StrictModes=no")
            .arg("-o").arg("UsePAM=no")
            .arg("-o").arg("MaxStartups=50")
            .arg("-o").arg(format!("PidFile={}", tmp.join("pid").display()))
            .arg("-o").arg("Subsystem=sftp internal-sftp")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let user = std::env::var("USER").unwrap();
        let id = if tag == "sshd" { "t1".to_string() } else { format!("t-{tag}") };
        let srv = json!({"id": id, "name": "local", "protocol": "ssh", "host": "127.0.0.1", "port": port, "username": user,
            "identityFile": ssh_dir.join("id_ed25519").to_string_lossy(), "passwordEnc": "", "knownHostKey": ""});
        Some(TestSshd { tmp, ssh_dir, port, srv, child, _lock: lock })
    }

    /// The server with its host key saved (as after "Trust").
    pub fn trusted(&self) -> serde_json::Value {
        let fp = match ssh::connect(&self.srv, &ssh::Login::default()) {
            Err(ssh::ConnectError::HostKey(k)) => k.fingerprint,
            Err(e) => panic!("expected a host key question, got {e}"),
            Ok(_) => panic!("expected a host key question"),
        };
        let mut v = self.srv.clone();
        v["knownHostKey"] = json!(fp);
        v
    }
}

impl Drop for TestSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = crate::os::fs::remove_dir_all(&self.tmp);
    }
}

#[test]
fn sshd() {
    let Some(d) = TestSshd::start("sshd", 0) else { return };
    let (tmp, ssh_dir, srv) = (d.tmp.clone(), d.ssh_dir.clone(), d.srv.clone());

    let result = std::panic::catch_unwind(|| {
        // an unknown host key first
        let fp = match ssh::connect(&srv, &ssh::Login::default()) {
            Err(ssh::ConnectError::HostKey(k)) => {
                assert!(!k.changed);
                assert!(k.fingerprint.starts_with("SHA256:"));
                k.fingerprint
            }
            Err(e) => panic!("expected a host key question, got {e}"),
            Ok(_) => panic!("expected a host key question"),
        };
        // a key saved with the server that is not this one: "changed"
        let mut other = srv.clone();
        other["knownHostKey"] = json!("SHA256:other");
        assert!(matches!(ssh::connect(&other, &ssh::Login::default()), Err(ssh::ConnectError::HostKey(k)) if k.changed));
        let c = ssh::connect(&srv, &ssh::Login { trust: Some(fp.clone()), ..Default::default() }).unwrap();
        assert_eq!(c.trusted.as_deref(), Some(fp.as_str()));
        let out = c.exec("echo hi; echo err >&2; exit 3", Duration::from_secs(10)).unwrap();
        assert_eq!(out.stdout.trim(), "hi");
        assert_eq!(out.stderr.trim(), "err");
        assert_eq!(out.code, 3);
        // the key saved with the server is trusted from now on
        let mut saved = srv.clone();
        saved["knownHostKey"] = json!(fp);
        let c2 = ssh::connect(&saved, &ssh::Login::default()).unwrap();
        assert!(c2.trusted.is_none());
        // only another key: refused
        keys::generate("other", "ed25519", None, "", "").unwrap();
        let r = ssh::connect(&saved, &ssh::Login { key_only: Some((ssh_dir.join("other"), None)), ..Default::default() });
        assert!(matches!(r, Err(ssh::ConnectError::Auth { .. })));

        // SFTP
        let mut f = fs::SftpFs::new(c.sftp().unwrap());
        let home = f.home().unwrap();
        assert!(home.starts_with('/'));
        let base = fs::join_remote(&tmp.to_string_lossy(), "remote");
        f.mkdir(&base).unwrap();
        f.write(&fs::join_remote(&base, "a.txt"), b"hello\n").unwrap();
        assert_eq!(f.read(&fs::join_remote(&base, "a.txt"), 100).unwrap(), b"hello\n");
        f.rename(&fs::join_remote(&base, "a.txt"), &fs::join_remote(&base, "b.txt")).unwrap();
        f.chmod(&fs::join_remote(&base, "b.txt"), 0o600).unwrap();
        let list = f.list(&base).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "b.txt");
        assert_eq!(list[0].perms(), "-rw-------");
        assert_eq!(f.stat(&base).map(|s| s.0), Some(true));
        let local = tmp.join("down.txt");
        let mut seen = 0;
        f.download(&fs::join_remote(&base, "b.txt"), &local, &mut |n| {
            seen = n;
            true
        })
        .unwrap();
        assert_eq!(seen, 6);
        assert_eq!(crate::os::fs::read(&local).unwrap(), b"hello\n");

        // a Files session and a folder transfer through the queue
        transfers::clear_finished();
        let (start, trusted) = sessions::connect(&saved, None).unwrap();
        assert_eq!(start, home);
        assert!(trusted.is_none());
        let up = tmp.join("up");
        crate::os::fs::create_dir_all(up.join("sub")).unwrap();
        crate::os::fs::write(up.join("sub/x.bin"), vec![7u8; 300_000]).unwrap();
        crate::os::fs::write(up.join("y.txt"), "y").unwrap();
        transfers::transfer("t1", "local", "#22d3ee", transfers::Direction::Upload, &[(up.to_string_lossy().into_owned(), fs::join_remote(&base, "up"))], false).unwrap();
        let back = tmp.join("back");
        crate::os::fs::create_dir_all(&back).unwrap();
        for _ in 0..100 {
            if transfers::list().iter().all(|j| !j.state.active()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let jobs = transfers::list();
        assert_eq!(jobs[0].state, transfers::JobState::Done, "{:?}", jobs[0].error);
        assert_eq!(jobs[0].files, 2);
        assert_eq!(jobs[0].total, Some(300_001));
        transfers::transfer("t1", "local", "#22d3ee", transfers::Direction::Download, &[(back.join("up").to_string_lossy().into_owned(), fs::join_remote(&base, "up"))], false).unwrap();
        for _ in 0..100 {
            if transfers::list().iter().all(|j| !j.state.active()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(crate::os::fs::read(back.join("up/sub/x.bin")).unwrap().len(), 300_000);
        sessions::with("t1", |fs| fs.remove_dir(&base)).unwrap();
        assert!(!Path::new(&base).nx_exists());
        sessions::disconnect("t1");

        // the terminal: the system ssh, with the askpass helper asking the host key question in the terminal
        let mut t = srv.clone();
        t["remoteCommand"] = json!("echo NX-OK");
        t["args"] = json!(format!("-o UserKnownHostsFile={} -o StrictHostKeyChecking=ask", tmp.join("kh").display()));
        let (exe, args, env) = ssh::terminal_launch(&t, Some("not-used")).unwrap();
        for (k, v) in env {
            std::env::set_var(k, v);
        }
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, out) = pty::run(&exe, &argv, &[(r"\(yes/no[^)]*\)\?\s*$", "yes".into())], Duration::from_secs(20)).unwrap();
        assert!(out.contains("NX-OK"), "{out}");
        assert_eq!(code, 0, "{out}");
        assert!(crate::os::fs::read_to_string(tmp.join("kh")).unwrap().contains("ssh-ed25519"));
    });
    drop(d);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

// ---------- the fast ways of the transfer queue ----------

fn wait_idle(secs: u64) {
    let t = std::time::Instant::now();
    while transfers::list().iter().any(|j| j.state.active()) {
        assert!(t.elapsed() < Duration::from_secs(secs), "transfers still running after {secs}s");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs one transfer through the queue (the list emptied first) and returns its finished job.
fn run_one(sid: &str, dir: transfers::Direction, local: &Path, remote: &Path, method: Option<&str>) -> transfers::Job {
    transfers::clear_finished();
    transfers::testing::force(method);
    transfers::transfer(sid, "local", "#22d3ee", dir, &[(local.to_string_lossy().into_owned(), remote.to_string_lossy().into_owned())], false).unwrap();
    wait_idle(600);
    transfers::testing::force(None);
    transfers::list().pop().unwrap()
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(fa), Ok(fb)) = (crate::os::fs::File::open(a), crate::os::fs::File::open(b)) else { return false };
    if fa.metadata().map(|m| m.len()).ok() != fb.metadata().map(|m| m.len()).ok() {
        return false;
    }
    let (mut ra, mut rb) = (std::io::BufReader::with_capacity(1 << 20, fa), std::io::BufReader::with_capacity(1 << 20, fb));
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = ra.read(&mut ba).unwrap();
        if n == 0 {
            return true;
        }
        rb.read_exact(&mut bb[..n]).unwrap();
        if ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// Every file of `a` is in `b` with the same bytes (and as many files).
fn same_tree(a: &Path, b: &Path) -> Result<(), String> {
    fn files(root: &Path, dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for e in crate::os::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if e.file_type().unwrap().nx_is_dir() {
                files(root, &p, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let (mut fa, mut fb) = (Vec::new(), Vec::new());
    files(a, a, &mut fa);
    files(b, b, &mut fb);
    fa.sort();
    fb.sort();
    if fa != fb {
        return Err(format!("{} files in {}, {} in {}", fa.len(), a.display(), fb.len(), b.display()));
    }
    for f in fa {
        if !same_file(&a.join(&f), &b.join(&f)) {
            return Err(format!("{} differs", f.display()));
        }
    }
    Ok(())
}

/// `n` small text files in folders of 100, plus a compressible 5 MB file and an incompressible 2 MB one.
fn make_tree(dir: &Path, n: usize, size: usize) {
    for i in 0..n {
        let d = dir.join(format!("d{:03}", i / 100));
        crate::os::fs::create_dir_all(&d).unwrap();
        let line = format!("line of file {i}: the quick brown fox jumps over the lazy dog\n");
        crate::os::fs::write(d.join(format!("f{i:05}.txt")), line.repeat(size / line.len() + 1).as_bytes()[..size].to_vec()).unwrap();
    }
    crate::os::fs::write(dir.join("log.txt"), "2026-11-17 12:00:00 INFO request served in 3 ms\n".repeat(110_000)).unwrap();
    crate::os::fs::write(dir.join("noise.bin"), xfer::noise(2 << 20)).unwrap();
}

/// A file of `mb` MB that does not compress.
fn make_big(path: &Path, mb: usize) {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(crate::os::fs::File::create(path).unwrap());
    for i in 0..mb {
        f.write_all(&xfer::noise((1 << 20) + i)[..1 << 20]).unwrap();
    }
}

/// tar (plain, zstd, gzip), parallel SFTP, rsync and a zstd stream, both ways, through the queue; the automatic
/// choice; resuming an interrupted big file. `NEXIMUS_SSHD_TEST=1 cargo test fast_transfers -- --nocapture`
#[test]
fn fast_transfers() {
    let Some(d) = TestSshd::start("fast", 3) else { return };
    let saved = d.trusted();
    let sid = server::id(&saved);
    let tmp = d.tmp.clone();
    let result = std::panic::catch_unwind(|| {
        use transfers::{Direction::*, JobState};
        sessions::connect(&saved, None).unwrap();
        let src = tmp.join("src");
        make_tree(&src, 300, 3000);
        let remote = tmp.join("remote");
        crate::os::fs::create_dir_all(&remote).unwrap();
        let back = tmp.join("back");
        crate::os::fs::create_dir_all(&back).unwrap();
        let lt = xfer::local_tools();
        let mut ways = vec!["tar", "sftp4", "sftp", "legacy"];
        if lt.zstd {
            ways.push("tar+zstd");
        }
        if lt.gzip {
            ways.push("tar+gzip");
        }
        if lt.rsync {
            ways.push("rsync");
        }
        for way in ways {
            let r = remote.join(format!("up-{way}"));
            let j = run_one(&sid, Upload, &src, &r, Some(way));
            assert_eq!(j.state, JobState::Done, "{way} up: {:?}", j.error);
            assert_eq!(j.files, 302, "{way}");
            assert_eq!(j.bytes, j.total.unwrap(), "{way}");
            same_tree(&src, &r).unwrap_or_else(|e| panic!("{way} up: {e}"));
            let l = back.join(format!("down-{way}"));
            let j = run_one(&sid, Download, &l, &r, Some(way));
            assert_eq!(j.state, JobState::Done, "{way} down: {:?}", j.error);
            same_tree(&src, &l).unwrap_or_else(|e| panic!("{way} down: {e}"));
            println!("{way}: method shown {:?}", j.method);
        }
        // the automatic choice: a new folder goes as one tar stream (localhost is a fast link: no compression)
        let auto = remote.join("auto");
        let j = run_one(&sid, Upload, &src, &auto, None);
        assert_eq!(j.state, JobState::Done, "{:?}", j.error);
        assert!(j.method.starts_with("tar"), "{}", j.method);
        same_tree(&src, &auto).unwrap();
        // the same folder again: it is there, so rsync (when the system ssh logs in with the same settings)
        crate::os::fs::write(src.join("d000/f00000.txt"), "changed").unwrap();
        let j = run_one(&sid, Upload, &src, &auto, None);
        assert_eq!(j.state, JobState::Done, "{:?}", j.error);
        if lt.rsync {
            // ("rsync -z" when the measured link was slow: a busy machine makes even localhost look slow)
            assert!(j.method == "rsync" || j.method == "rsync -z", "{}", j.method);
        }
        same_tree(&src, &auto).unwrap();
        let j = run_one(&sid, Download, &back.join("auto"), &auto, None);
        assert_eq!(j.state, JobState::Done, "{:?}", j.error);
        assert!(j.method.starts_with("tar"), "{}", j.method);
        same_tree(&src, &back.join("auto")).unwrap();
        // a compressible file as a zstd stream, both ways
        if lt.zstd {
            let j = run_one(&sid, Upload, &src.join("log.txt"), &remote.join("log.txt"), Some("ssh+zstd"));
            assert_eq!(j.state, JobState::Done, "{:?}", j.error);
            assert!(same_file(&src.join("log.txt"), &remote.join("log.txt")));
            let j = run_one(&sid, Download, &back.join("log.txt"), &remote.join("log.txt"), Some("ssh+zstd"));
            assert_eq!(j.state, JobState::Done, "{:?}", j.error);
            assert!(same_file(&src.join("log.txt"), &back.join("log.txt")));
        }
        // a big file: several SFTP connections, each with a part
        let big = tmp.join("big.bin");
        make_big(&big, 96);
        let j = run_one(&sid, Upload, &big, &remote.join("big.bin"), None);
        assert_eq!(j.state, JobState::Done, "{:?}", j.error);
        assert_eq!(j.method, "sftp ×4");
        assert!(same_file(&big, &remote.join("big.bin")));
        let j = run_one(&sid, Download, &back.join("big.bin"), &remote.join("big.bin"), None);
        assert_eq!(j.method, "sftp ×4");
        assert!(same_file(&big, &back.join("big.bin")));
        // interrupted half-way, then tried again: it goes on from what arrived whole
        let target = remote.join("big-resumed.bin");
        let big = tmp.join("big-resume.bin");
        make_big(&big, 512);
        transfers::clear_finished();
        transfers::testing::force(Some("sftp4"));
        transfers::transfer(&sid, "local", "#22d3ee", Upload, &[(big.to_string_lossy().into_owned(), target.to_string_lossy().into_owned())], false).unwrap();
        let t = std::time::Instant::now();
        let id = loop {
            let j = transfers::list().pop().unwrap();
            if j.bytes > 0 || !j.state.active() || t.elapsed() > Duration::from_secs(60) {
                transfers::cancel(&j.id);
                break j.id;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        wait_idle(60);
        transfers::testing::force(None);
        let j = transfers::list().pop().unwrap();
        let have = crate::os::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        if j.state == JobState::Cancelled && have < 512 << 20 {
            assert_eq!(transfers::testing::partial_count(), usize::from(have > 0));
            transfers::retry(&id).unwrap();
            wait_idle(60);
            let j = transfers::list().pop().unwrap();
            assert_eq!(j.state, JobState::Done, "{:?}", j.error);
            if have > 0 {
                assert!(j.method.ends_with("(resumed)"), "{}", j.method);
            }
            assert!(same_file(&big, &target));
            assert_eq!(transfers::testing::partial_count(), 0);
            println!("resumed from {have} bytes: {}", j.method);
        } else {
            println!("the big file was done before it could be cancelled: resume not checked");
        }
        // a target that cannot be made: an error, after every way was tried
        let j = run_one(&sid, Upload, &src, Path::new("/proc/nx-no-such/dir"), None);
        assert_eq!(j.state, JobState::Error);
        assert!(!j.error.clone().unwrap_or_default().is_empty());
        println!("error shown: {:?}", j.error);
        transfers::clear_finished();
        sessions::disconnect(&sid);
    });
    transfers::testing::force(None);
    sessions::disconnect(&sid);
    drop(d);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

/// Speeds against the local sshd: `NEXIMUS_SSHD_TEST=1 NEXIMUS_XFER_BENCH=1 cargo test --release bench_transfers -- --nocapture`
/// (5000 small files and one 1 GB file, each way, by each method; NEXIMUS_XFER_BENCH_MB sets the big file's size).
#[test]
fn bench_transfers() {
    if std::env::var("NEXIMUS_XFER_BENCH").is_err() {
        return;
    }
    let Some(d) = TestSshd::start("bench", 6) else { return };
    let saved = d.trusted();
    let sid = server::id(&saved);
    let tmp = d.tmp.clone();
    let result = std::panic::catch_unwind(|| {
        use transfers::{Direction::*, JobState};
        sessions::connect(&saved, None).unwrap();
        let lt = xfer::local_tools();
        let src = tmp.join("small");
        make_tree(&src, 5000, 4096);
        let mb: usize = std::env::var("NEXIMUS_XFER_BENCH_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(1024);
        let bigdir = tmp.join("bigdir");
        crate::os::fs::create_dir_all(&bigdir).unwrap();
        make_big(&bigdir.join("big.bin"), mb);
        let remote = tmp.join("remote");
        let back = tmp.join("back");
        crate::os::fs::create_dir_all(&remote).unwrap();
        crate::os::fs::create_dir_all(&back).unwrap();
        let mut report = Vec::new();
        let mut time = |label: String, dir: transfers::Direction, local: &Path, rem: &Path, way: Option<&str>, check: &Path| {
            let t = std::time::Instant::now();
            let j = run_one(&sid, dir, local, rem, way);
            let secs = t.elapsed().as_secs_f64();
            assert_eq!(j.state, JobState::Done, "{label}: {:?}", j.error);
            let got = if dir == Upload { rem } else { local };
            let ok = if check.nx_is_dir() { same_tree(check, got).is_ok() } else { same_file(check, got) };
            assert!(ok, "{label}: content differs");
            let line = format!("{label:<40} {:>8.2} s {:>9.1} MB/s  [{}]", secs, j.total.unwrap_or(0) as f64 / secs / 1e6, j.method);
            println!("{line}");
            report.push(line);
        };
        let mut small_ways = vec![Some("legacy"), Some("sftp4"), Some("tar")];
        if lt.zstd {
            small_ways.push(Some("tar+zstd"));
        }
        if lt.rsync {
            small_ways.push(Some("rsync"));
        }
        small_ways.push(None);
        for way in &small_ways {
            let name = way.unwrap_or("auto");
            let r = remote.join(format!("small-{name}"));
            let l = back.join(format!("small-{name}"));
            time(format!("5000 files up   {name}"), Upload, &src, &r, *way, &src);
            time(format!("5000 files down {name}"), Download, &l, &r, *way, &src);
            let _ = crate::os::fs::remove_dir_all(&r);
            let _ = crate::os::fs::remove_dir_all(&l);
        }
        // the same tree again, when it is there already (rsync's case)
        let r = remote.join("small-again");
        time("5000 files up   first copy (auto)".into(), Upload, &src, &r, None, &src);
        crate::os::fs::write(src.join("d000/f00000.txt"), "changed").unwrap();
        time("5000 files up   again, 1 changed (auto)".into(), Upload, &src, &r, None, &src);
        let _ = crate::os::fs::remove_dir_all(&r);
        let big = bigdir.join("big.bin");
        let mut big_ways = vec![Some("legacy"), Some("sftp"), Some("sftp4")];
        if lt.rsync {
            big_ways.push(Some("rsync"));
        }
        big_ways.push(None);
        for way in &big_ways {
            let name = way.unwrap_or("auto");
            let r = remote.join(format!("big-{name}.bin"));
            let l = back.join(format!("big-{name}.bin"));
            crate::os::fs::create_dir_all(&back).unwrap();
            time(format!("{mb} MB file up   {name}"), Upload, &big, &r, *way, &big);
            time(format!("{mb} MB file down {name}"), Download, &l, &r, *way, &big);
            let _ = crate::os::fs::remove_file(&r);
            let _ = crate::os::fs::remove_file(&l);
        }
        let r = remote.join("bigdir-tar");
        time(format!("{mb} MB folder up   tar"), Upload, &bigdir, &r, Some("tar"), &bigdir);
        let l = back.join("bigdir-tar");
        time(format!("{mb} MB folder down tar"), Download, &l, &r, Some("tar"), &bigdir);
        println!("\n{}", report.join("\n"));
        transfers::clear_finished();
    });
    transfers::testing::force(None);
    sessions::disconnect(&sid);
    drop(d);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

/// FTP, explicit FTPS and implicit FTPS against a small test server:
/// `NEXIMUS_FTPD_SCRIPT=/path/ftpd.py cargo test ftp_modes -- --nocapture` (needs python3 and openssl).
#[test]
fn ftp_modes() {
    let Ok(script) = std::env::var("NEXIMUS_FTPD_SCRIPT") else { return };
    let tmp = std::env::temp_dir().join(format!("nx-ftpd-{}", std::process::id()));
    let root = tmp.join("root");
    crate::os::fs::create_dir_all(&root).unwrap();
    let (cert, key) = (tmp.join("cert.pem"), tmp.join("key.pem"));
    assert!(Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost", "-keyout"])
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success());
    for (i, mode) in ["plain", "explicit", "implicit"].iter().enumerate() {
        let port = 23000 + (std::process::id() % 1000) as u16 * 3 + i as u16;
        let mut server = Command::new("python3").arg("-I").arg(&script).arg(port.to_string()).arg(&root).arg(mode).arg(&cert).arg(&key).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
        {
            use std::io::BufRead;
            let mut line = String::new();
            std::io::BufReader::new(server.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "ready");
        }
        let protocol = match *mode {
            "plain" => "ftp",
            "explicit" => "ftps",
            _ => "ftps-implicit",
        };
        let srv = json!({"id": "f", "name": "ftp", "protocol": protocol, "host": "127.0.0.1", "port": port, "username": "u", "ftpInsecure": true});
        let r = std::panic::catch_unwind(|| {
            let err = fs::open_ftp(&srv, "wrong").err().unwrap();
            assert!(err.starts_with("Login failed"), "{mode}: {err}");
            let mut f = fs::open_ftp(&srv, "pw").unwrap_or_else(|e| panic!("{mode}: {e}"));
            assert_eq!(f.home().unwrap(), "/");
            f.mkdir("/d").unwrap();
            f.write("/d/a.txt", b"hello\nworld\n").unwrap();
            assert_eq!(f.read("/d/a.txt", 100).unwrap(), b"hello\nworld\n", "{mode}: binary, no CRLF");
            f.rename("/d/a.txt", "/d/b.txt").unwrap();
            f.chmod("/d/b.txt", 0o640).unwrap();
            let list = f.list("/d").unwrap();
            assert_eq!(list.len(), 1, "{mode}");
            assert_eq!(list[0].name, "b.txt");
            assert_eq!(list[0].size, Some(12));
            assert_eq!(f.stat("/d"), Some((true, None)));
            assert_eq!(f.stat("/d/b.txt"), Some((false, Some(12))));
            let big = tmp.join(format!("big-{mode}"));
            crate::os::fs::write(&big, vec![9u8; 200_000]).unwrap();
            let mut last = 0;
            f.upload(&big, "/d/big", &mut |n| {
                last = n;
                true
            })
            .unwrap();
            assert_eq!(last, 200_000);
            let back = tmp.join(format!("back-{mode}"));
            f.download("/d/big", &back, &mut |_| true).unwrap();
            assert_eq!(crate::os::fs::read(&back).unwrap().len(), 200_000);
            f.remove_dir("/d").unwrap();
            assert!(f.stat("/d").is_none());
        });
        let _ = server.kill();
        let _ = server.wait();
        if let Err(e) = r {
            let _ = crate::os::fs::remove_dir_all(&tmp);
            std::panic::resume_unwind(e);
        }
    }
    let _ = crate::os::fs::remove_dir_all(&tmp);
}
