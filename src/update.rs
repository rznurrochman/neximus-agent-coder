//! Updates from the releases of the public repository (github.com/rznurrochman/neximus-agent-coder), checked only
//! when the user asks (Settings › Version › Check for updates; the phone app's Settings; the server's /api/update).
//!
//! A release carries `neximus-<v>-x86_64.AppImage`, `neximus-android-<v>.apk`, `neximus-server-<v>-x86_64.tar.gz`
//! and `SHA256SUMS`. On the desktop, after the user confirms: the AppImage is downloaded, checked against
//! SHA256SUMS, and handed to the installer that came inside the running AppImage (scripts/install.sh, copied out
//! first: the AppImage's mount goes away when the app quits). The installer runs on its own (setsid): it backs up
//! the data, checks the new version reads it, quits this app, replaces ~/.local/bin/neximus.AppImage and opens the
//! new version. Agents keep running in the terminal daemon. The server package is never installed from here (it
//! needs root): its update command is shown.
//!
//! Every call goes through the system's curl and blocks: call it off the UI thread. NEXIMUS_UPDATE_API (tests)
//! points the release lookup at another base URL.
use crate::os::posix::libc;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use crate::os::process::{Command, Stdio};

pub const REPO: &str = "rznurrochman/neximus-agent-coder";
pub const RELEASES_PAGE: &str = "https://github.com/rznurrochman/neximus-agent-coder/releases";

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Release {
    /// "v0.5.5"
    pub tag: String,
    /// "0.5.5"
    pub version: String,
    pub name: String,
    /// the release notes (Markdown)
    pub notes: String,
    /// its page on GitHub
    pub url: String,
    /// "2026-12-10T08:00:00Z"
    pub published: String,
    pub assets: Vec<Asset>,
}

impl Release {
    /// The asset of a kind: "appimage", "apk", "server", "sums".
    pub fn asset(&self, kind: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| {
            let n = a.name.as_str();
            match kind {
                "appimage" => n.starts_with("neximus-") && n.ends_with("-x86_64.AppImage"),
                "apk" => n.starts_with("neximus-android-") && n.ends_with(".apk"),
                "server" => n.starts_with("neximus-server-") && n.ends_with(".tar.gz"),
                "sums" => n == "SHA256SUMS",
                _ => false,
            }
        })
    }
}

/// Reads GitHub's release JSON.
pub fn parse_release(v: &Value) -> Option<Release> {
    let tag = v["tag_name"].as_str()?.to_string();
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let assets = v["assets"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| Some(Asset { name: x["name"].as_str()?.to_string(), size: x["size"].as_u64().unwrap_or(0), url: x["browser_download_url"].as_str()?.to_string() })).collect())
        .unwrap_or_default();
    Some(Release { version: tag.trim_start_matches(['v', 'V']).to_string(), tag, name: s("name"), notes: s("body"), url: s("html_url"), published: s("published_at"), assets })
}

/// `a` is a newer version than `b` ("0.5.10" > "0.5.9"; "0.6.0" > "0.6.0-beta1").
pub fn newer(a: &str, b: &str) -> bool {
    fn key(v: &str) -> (Vec<u64>, u8) {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let (main, pre) = match v.split_once(['-', '+']) {
            Some((m, p)) => (m, !p.is_empty()),
            None => (v, false),
        };
        (main.split('.').map(|x| x.parse().unwrap_or(0)).collect(), if pre { 0 } else { 1 })
    }
    !a.trim().is_empty() && key(a) > key(b)
}

fn api_base() -> (String, bool) {
    match std::env::var("NEXIMUS_UPDATE_API").ok().filter(|v| !v.is_empty()) {
        Some(b) => (b.trim_end_matches('/').to_string(), true),
        None => ("https://api.github.com".to_string(), false),
    }
}

/// GET a URL with curl: (HTTP status, body). `test`: plain http allowed (NEXIMUS_UPDATE_API).
fn get(url: &str, test: bool, timeout: u32) -> Result<(u16, Vec<u8>), String> {
    let mut args: Vec<String> = vec!["-sSL".into(), "--max-time".into(), timeout.to_string(), "-w".into(), "\n%{http_code}".into()];
    if !test {
        args.extend(["--proto".into(), "=https".into(), "--proto-redir".into(), "=https".into()]);
    }
    args.extend(["-H".into(), "Accept: application/vnd.github+json".into(), "-H".into(), "User-Agent: Neximus-Agent-Coder".into(), "--".into(), url.into()]);
    let out = Command::new("curl").args(&args).stdin(Stdio::null()).output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("Could not reach GitHub: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let mut body = out.stdout;
    let pos = body.iter().rposition(|&b| b == b'\n').unwrap_or(0);
    let code = String::from_utf8_lossy(&body[pos..]).trim().parse().unwrap_or(0);
    body.truncate(pos);
    Ok((code, body))
}

/// The newest release (not drafts, not pre-releases).
pub fn latest() -> Result<Release, String> {
    let (base, test) = api_base();
    let (code, body) = get(&format!("{base}/repos/{REPO}/releases/latest"), test, 20)?;
    match code {
        200 => {}
        404 => return Err("No release has been published yet.".into()),
        403 | 429 => return Err("GitHub is limiting requests from this address for now. Try again later.".into()),
        c => return Err(format!("GitHub answered HTTP {c}.")),
    }
    let v: Value = serde_json::from_slice(&body).map_err(|e| format!("GitHub's answer could not be read: {e}"))?;
    parse_release(&v).ok_or_else(|| "GitHub's answer has no release.".to_string())
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Check {
    pub current: String,
    pub latest: Option<Release>,
    pub newer: bool,
    pub error: Option<String>,
}

/// Compares the newest release with this build.
pub fn check() -> Check {
    let current = crate::version::VERSION.to_string();
    match latest() {
        Ok(r) => Check { newer: newer(&r.version, &current), latest: Some(r), current, error: None },
        Err(e) => Check { current, latest: None, newer: false, error: Some(e) },
    }
}

/// The lines of SHA256SUMS ("<hex>  <name>"): name → hex.
pub fn parse_sums(text: &str) -> std::collections::HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (h, n) = l.trim().split_once(char::is_whitespace)?;
            let n = n.trim().trim_start_matches('*');
            (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| (n.to_string(), h.to_lowercase()))
        })
        .collect()
}

/// The SHA-256 of a file, as hex.
pub fn sha256_file(p: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut f = crate::os::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The command that updates the server package (shown, never run here: it needs root).
pub fn server_command(r: &Release) -> Option<String> {
    let a = r.asset("server")?;
    let dir = a.name.trim_end_matches(".tar.gz");
    Some(format!("curl -fLO {} && tar -xzf {} && sudo bash {dir}/install.sh", a.url, a.name))
}

// ---------- the desktop install ----------

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Progress {
    pub version: String,
    /// download | verify | install | done | failed
    pub stage: String,
    pub percent: Option<u8>,
    pub text: String,
    pub error: Option<String>,
}

static STATE: Mutex<Option<Progress>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn install_state() -> Option<Progress> {
    STATE.lock().clone()
}

/// Stops a download that is under way (the installer, once started, is not stopped).
pub fn cancel_install() {
    CANCEL.store(true, Ordering::Relaxed);
}

fn set(p: Progress) {
    *STATE.lock() = Some(p);
}

/// Where the update is prepared: ~/.cache/neximus-update.
pub fn work_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".cache")).join("neximus-update")
}

/// The installer that came with this build: <AppImage>/usr/share/neximus/install.sh (next to the binary's
/// ../share/neximus), else the sources' scripts/install.sh.
pub fn bundled_installer() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let near = exe.parent()?.parent()?.join("share/neximus/install.sh");
    if crate::os::fs::metadata(&near).is_ok() {
        return Some(near);
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/install.sh");
    crate::os::fs::metadata(&src).is_ok().then_some(src)
}

/// Why this copy cannot update itself (None: it can): only an installed AppImage can.
pub fn cannot_install() -> Option<String> {
    if std::env::var_os("APPIMAGE").is_none() {
        return Some("This copy of Neximus was not started from its AppImage (built from the sources): download the new version from the releases page instead.".into());
    }
    if bundled_installer().is_none() {
        return Some("The installer is missing from this build: download the new version from the releases page.".into());
    }
    None
}

/// Downloads, checks and installs a release (after the user confirmed). Returns at once; `install_state` follows it.
pub fn start_install(r: Release) -> Result<(), String> {
    if let Some(why) = cannot_install() {
        return Err(why);
    }
    if matches!(install_state().map(|p| p.stage), Some(s) if s == "download" || s == "verify" || s == "install") {
        return Err("An update is already under way.".into());
    }
    let app = r.asset("appimage").cloned().ok_or("This release has no AppImage.")?;
    let sums = r.asset("sums").cloned().ok_or("This release has no SHA256SUMS: it cannot be checked, so it is not installed.")?;
    CANCEL.store(false, Ordering::Relaxed);
    let v = r.version.clone();
    set(Progress { version: v.clone(), stage: "download".into(), percent: Some(0), text: format!("Downloading {}…", app.name), error: None });
    std::thread::spawn(move || {
        if let Err(e) = run_install(&v, &app, &sums) {
            set(Progress { version: v.clone(), stage: "failed".into(), percent: None, text: "The update did not finish.".into(), error: Some(e) });
        }
    });
    Ok(())
}

fn run_install(v: &str, app: &Asset, sums: &Asset) -> Result<(), String> {
    let inst = bundled_installer().ok_or("The installer is missing from this build.")?;
    run_install_in(v, app, sums, &work_dir(), &inst, api_base().1)
}

/// The steps of an install in `dir` with the installer `inst` (`test`: plain http allowed).
fn run_install_in(v: &str, app: &Asset, sums: &Asset, dir: &Path, inst: &Path, test: bool) -> Result<(), String> {
    let dir = dir.to_path_buf();
    crate::os::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !app.name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err("Unexpected file name in the release.".into());
    }
    // the checksums first (small)
    let (code, body) = get(&sums.url, test, 60)?;
    if code != 200 {
        return Err(format!("SHA256SUMS: HTTP {code}."));
    }
    let want = parse_sums(&String::from_utf8_lossy(&body)).get(&app.name).cloned().ok_or_else(|| format!("SHA256SUMS does not list {}.", app.name))?;
    // the AppImage, with progress from the size of the partial file
    let part = dir.join(format!("{}.part", app.name));
    let done = dir.join(&app.name);
    let _ = crate::os::fs::remove_file(&part);
    let mut args: Vec<String> = vec!["-fsSL".into(), "--retry".into(), "2".into(), "-o".into(), part.to_string_lossy().into_owned()];
    if !test {
        args.extend(["--proto".into(), "=https".into(), "--proto-redir".into(), "=https".into()]);
    }
    args.extend(["--".into(), app.url.clone()]);
    let mut child = Command::new("curl").args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("curl: {e}"))?;
    let status = loop {
        if CANCEL.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = crate::os::fs::remove_file(&part);
            set(Progress { version: v.into(), stage: "failed".into(), percent: None, text: "Cancelled.".into(), error: None });
            return Ok(());
        }
        if let Ok(Some(s)) = child.try_wait() {
            break s;
        }
        let got = crate::os::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let pct = if app.size > 0 { Some(((got * 100) / app.size).min(99) as u8) } else { None };
        set(Progress { version: v.into(), stage: "download".into(), percent: pct, text: format!("Downloading {} ({} of {} MB)…", app.name, got >> 20, app.size >> 20), error: None });
        std::thread::sleep(Duration::from_millis(300));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            use std::io::Read;
            let _ = e.read_to_string(&mut err);
        }
        let _ = crate::os::fs::remove_file(&part);
        return Err(format!("The download failed: {}", err.trim()));
    }
    set(Progress { version: v.into(), stage: "verify".into(), percent: None, text: "Checking the download (SHA-256)…".into(), error: None });
    let got = sha256_file(&part)?;
    if got != want {
        let _ = crate::os::fs::remove_file(&part);
        return Err(format!("The download does not match SHA256SUMS ({got} instead of {want}): it was removed, nothing was installed."));
    }
    crate::os::fs::rename(&part, &done).map_err(|e| e.to_string())?;
    {
        use crate::os::posix::fs::PermissionsExt;
        let _ = crate::os::fs::set_permissions(&done, crate::os::fs::Permissions::from_mode(0o755));
    }
    // the installer, copied out of the AppImage (its mount goes when this app quits)
    let script = dir.join("install.sh");
    crate::os::fs::copy(inst, &script).map_err(|e| format!("install.sh: {e}"))?;
    let log = dir.join("install.log");
    set(Progress { version: v.into(), stage: "install".into(), percent: None, text: format!("Installing Neximus {v}: your data is backed up, then Neximus closes and opens again…"), error: None });
    launch_installer(&script, &done, &log)
}

/// Starts install.sh on its own session (it outlives this app, which it quits), its output into `log`.
fn launch_installer(script: &Path, appimage: &Path, log: &Path) -> Result<(), String> {
    use crate::os::process::CommandExt;
    let out = crate::os::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut c = Command::new("bash");
    c.arg(script).arg(appimage).current_dir(crate::store::home()).stdin(Stdio::null()).stdout(out).stderr(err);
    // the installer must not inherit the AppImage's environment (it would treat the new file as this one)
    for k in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        c.env_remove(k);
    }
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().map_err(|e| format!("The installer did not start: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.5.10", "0.5.9"));
        assert!(newer("v0.6.0", "0.5.4"));
        assert!(newer("0.6.0", "0.6.0-beta1"));
        assert!(!newer("0.5.4", "0.5.4"));
        assert!(!newer("0.5.3", "0.5.4"));
        assert!(!newer("", "0.5.4"));
    }

    #[test]
    fn release_json() {
        let v = serde_json::json!({
            "tag_name": "v0.5.5", "name": "Neximus 0.5.5", "body": "- notes", "html_url": "https://github.com/x/y/releases/tag/v0.5.5",
            "published_at": "2026-12-10T08:00:00Z",
            "assets": [
                {"name": "neximus-0.5.5-x86_64.AppImage", "size": 42000000, "browser_download_url": "https://github.com/a.AppImage"},
                {"name": "neximus-android-0.5.5.apk", "size": 40000000, "browser_download_url": "https://github.com/a.apk"},
                {"name": "neximus-server-0.5.5-x86_64.tar.gz", "size": 60000000, "browser_download_url": "https://github.com/s.tar.gz"},
                {"name": "SHA256SUMS", "size": 300, "browser_download_url": "https://github.com/SHA256SUMS"}
            ]
        });
        let r = parse_release(&v).unwrap();
        assert_eq!(r.version, "0.5.5");
        assert_eq!(r.asset("appimage").unwrap().size, 42000000);
        assert_eq!(r.asset("apk").unwrap().name, "neximus-android-0.5.5.apk");
        assert!(r.asset("sums").is_some());
        assert_eq!(server_command(&r).unwrap(), "curl -fLO https://github.com/s.tar.gz && tar -xzf neximus-server-0.5.5-x86_64.tar.gz && sudo bash neximus-server-0.5.5-x86_64/install.sh");
        assert!(parse_release(&serde_json::json!({"message": "Not Found"})).is_none());
    }

    #[test]
    fn sums_file() {
        let h = "a".repeat(64);
        let m = parse_sums(&format!("{h}  neximus-0.5.5-x86_64.AppImage\n{h} *neximus-android-0.5.5.apk\nbad line\n"));
        assert_eq!(m.get("neximus-0.5.5-x86_64.AppImage"), Some(&h));
        assert_eq!(m.get("neximus-android-0.5.5.apk"), Some(&h));
        assert_eq!(m.len(), 2);
        let dir = std::env::temp_dir().join(format!("nx-update-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x");
        crate::os::fs::write(&f, b"abc").unwrap();
        assert_eq!(sha256_file(&f).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// A local "GitHub": the release's files served over http by python, the install checked with a fake installer.
    #[test]
    fn download_check_and_install() {
        if crate::agents::which("python3").is_none() || crate::agents::which("curl").is_none() {
            return;
        }
        let t = std::env::temp_dir().join(format!("nx-update-e2e-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&t);
        let files = t.join("www");
        crate::os::fs::create_dir_all(&files).unwrap();
        let body = vec![7u8; 300_000];
        crate::os::fs::write(files.join("neximus-9.9.9-x86_64.AppImage"), &body).unwrap();
        let good = sha256_file(&files.join("neximus-9.9.9-x86_64.AppImage")).unwrap();
        crate::os::fs::write(files.join("SHA256SUMS"), format!("{good}  neximus-9.9.9-x86_64.AppImage\n")).unwrap();
        crate::os::fs::write(files.join("BADSUMS"), format!("{}  neximus-9.9.9-x86_64.AppImage\n", "0".repeat(64))).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut server = std::process::Command::new("python3")
            .args(["-I", "-m", "http.server", &port.to_string(), "--bind", "127.0.0.1", "--directory"])
            .arg(&files)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let base = format!("http://127.0.0.1:{port}");
        for _ in 0..100 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let app = Asset { name: "neximus-9.9.9-x86_64.AppImage".into(), size: body.len() as u64, url: format!("{base}/neximus-9.9.9-x86_64.AppImage") };
        let sums = Asset { name: "SHA256SUMS".into(), size: 100, url: format!("{base}/SHA256SUMS") };
        let marker = t.join("installed-with");
        let inst = t.join("fake-install.sh");
        crate::os::fs::write(&inst, format!("#!/bin/sh\necho \"$1\" > '{}'\n", marker.display())).unwrap();
        let work = t.join("work");
        // a wrong checksum: nothing is kept, nothing installed
        let bad = Asset { url: format!("{base}/BADSUMS"), ..sums.clone() };
        let e = run_install_in("9.9.9", &app, &bad, &work, &inst, true).unwrap_err();
        assert!(e.contains("does not match"), "{e}");
        assert!(!work.join("neximus-9.9.9-x86_64.AppImage").exists());
        // the right one: downloaded, kept executable, the installer started with its path
        run_install_in("9.9.9", &app, &sums, &work, &inst, true).unwrap();
        let installed = work.join("neximus-9.9.9-x86_64.AppImage");
        assert_eq!(crate::os::fs::read(&installed).unwrap().len(), body.len());
        for _ in 0..100 {
            if marker.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(crate::os::fs::read_to_string(&marker).unwrap().trim(), installed.to_string_lossy());
        assert_eq!(install_state().map(|p| p.stage), Some("install".to_string()));
        let _ = server.kill();
        let _ = server.wait();
        let _ = crate::os::fs::remove_dir_all(&t);
    }
}
