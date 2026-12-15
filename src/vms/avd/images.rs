//! System images: the installed ones (a scan of system-images/*/*/*), the ones sdkmanager offers (`sdkmanager --list`,
//! cached on disk for 24 h), and installing/removing them through sdkmanager with progress and cancel.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{ini_get, parse_ini, valid_pkg, SdkInfo, R};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SysImage {
    /// system-images;android-36;google_apis;x86_64
    pub pkg: String,
    /// "36", "36.1", "35-ext15", "37.2-beta1", "CANARY"
    pub api: String,
    /// the leading number of `api` (36 for "36.1"; 0 for codenames): for grouping and sorting
    pub api_level: u32,
    /// "Android 16"
    pub android_name: String,
    pub tag: String,
    /// "Google Play", "Google APIs", "AOSP (default)"…
    pub tag_label: String,
    /// the filter group: Google Play | Google APIs | AOSP | ATD | TV | Wear | Automotive | Desktop | XR | Other
    pub tag_group: String,
    pub abi: String,
    /// sdkmanager's description
    pub description: String,
    pub revision: String,
    /// installed: its size on disk; available: unknown (sdkmanager does not say), None
    pub size_mb: Option<u64>,
    pub installed: bool,
    /// runs fast here (host ABI) and has Google APIs or Google Play
    pub recommended: bool,
    pub obsolete: bool,
    /// the installed folder ("" when not installed)
    pub path: String,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Progress {
    /// 0–100, None when sdkmanager does not say
    pub percent: Option<u8>,
    pub text: String,
}

/// What the UIs show before an install: sdkmanager accepts the licences of the package for the user.
pub const LICENCE_NOTE: &str = "Installing a system image accepts its Android SDK licence terms (the Android Software Development Kit License Agreement, and for some images the Android SDK Preview or ARM licences) on your behalf, as `sdkmanager --licenses` would.";

/// "36" → "Android 16", "36.1" → "Android 16", "37.2-beta1" → "Android 17 (beta)", "CANARY" → "Android Canary".
pub fn android_name(api: &str) -> String {
    let lvl = api_level(api);
    let base = match lvl {
        0 => {
            if api.is_empty() {
                return String::new();
            }
            let code = api.split('-').next().unwrap_or(api);
            let mut c = code.to_lowercase();
            if let Some(f) = c.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            return format!("Android {c} (preview)");
        }
        1..=20 => match lvl {
            14 | 15 => "Android 4.0",
            16..=18 => "Android 4.1–4.3",
            19 | 20 => "Android 4.4",
            _ => "Android (old)",
        }
        .to_string(),
        21 => "Android 5.0".into(),
        22 => "Android 5.1".into(),
        23 => "Android 6.0".into(),
        24 => "Android 7.0".into(),
        25 => "Android 7.1".into(),
        26 => "Android 8.0".into(),
        27 => "Android 8.1".into(),
        28 => "Android 9".into(),
        29 => "Android 10".into(),
        30 => "Android 11".into(),
        31 => "Android 12".into(),
        32 => "Android 12L".into(),
        33 => "Android 13".into(),
        34 => "Android 14".into(),
        35 => "Android 15".into(),
        n => format!("Android {}", n - 20),
    };
    if api.contains("beta") {
        format!("{base} (beta)")
    } else {
        base
    }
}

/// The leading number of an API string ("36.1" → 36, "35-ext15" → 35, "CANARY" → 0).
pub fn api_level(api: &str) -> u32 {
    let d: String = api.chars().take_while(|c| c.is_ascii_digit()).collect();
    d.parse().unwrap_or(0)
}

pub fn tag_label(tag: &str) -> String {
    match tag {
        "default" => "AOSP (default)",
        "google_apis" => "Google APIs",
        "google_apis_playstore" => "Google Play",
        "google_apis_ps16k" => "Google APIs, 16 KB pages",
        "google_apis_playstore_ps16k" => "Google Play, 16 KB pages",
        "google_apis_tablet" => "Google APIs Tablet",
        "google_apis_playstore_tablet" => "Google Play Tablet",
        "google_atd" => "Google APIs ATD",
        "aosp_atd" => "AOSP ATD",
        "android-tv" => "Android TV",
        "google-tv" => "Google TV",
        "google-tv-ps16k" => "Google TV, 16 KB pages",
        "android-wear" => "Wear OS",
        "android-wear-cn" => "Wear OS (China)",
        "android-wear-signed" => "Wear OS (signed)",
        "android-automotive" => "Automotive",
        "android-automotive-playstore" => "Automotive with Google Play",
        "android-automotive-distant-display-playstore" => "Automotive distant display with Google Play",
        "android-desktop" => "Desktop",
        "ai-glasses" => "AI glasses",
        t if t.contains("xr") => "Android XR",
        t => return t.replace(['_', '-'], " "),
    }
    .to_string()
}

pub fn tag_group(tag: &str) -> &'static str {
    if tag.contains("wear") {
        "Wear"
    } else if tag.contains("-tv") || tag.starts_with("android-tv") || tag.starts_with("google-tv") {
        "TV"
    } else if tag.contains("automotive") {
        "Automotive"
    } else if tag.contains("desktop") {
        "Desktop"
    } else if tag.contains("xr") || tag.contains("glasses") {
        "XR"
    } else if tag.contains("atd") {
        "ATD"
    } else if tag.starts_with("google_apis_playstore") {
        "Google Play"
    } else if tag.starts_with("google_apis") {
        "Google APIs"
    } else if tag == "default" {
        "AOSP"
    } else {
        "Other"
    }
}

/// "system-images/android-36/google_apis/x86_64/" → "system-images;android-36;google_apis;x86_64".
pub fn pkg_from_sysdir(sysdir: &str) -> Option<String> {
    let p: Vec<&str> = sysdir.trim_matches('/').split('/').collect();
    let pkg = p.join(";");
    (p.len() == 4 && valid_pkg(&pkg)).then_some(pkg)
}

/// A SysImage from a package path (the rest filled by the caller).
pub fn from_pkg(pkg: &str, host_abi: &str) -> Option<SysImage> {
    if !valid_pkg(pkg) {
        return None;
    }
    let p: Vec<&str> = pkg.split(';').collect();
    let api = p[1].trim_start_matches("android-").to_string();
    let tag = p[2].to_string();
    let abi = p[3].to_string();
    Some(SysImage {
        pkg: pkg.to_string(),
        api_level: api_level(&api),
        android_name: android_name(&api),
        api,
        tag_label: tag_label(&tag),
        tag_group: tag_group(&tag).into(),
        recommended: abi == host_abi && (tag == "google_apis" || tag == "google_apis_playstore"),
        tag,
        abi,
        ..Default::default()
    })
}

/// The installed system images (a scan of the SDK; no Java).
pub fn installed(sdk: &SdkInfo) -> Vec<SysImage> {
    let base = sdk.root.join("system-images");
    let mut out = Vec::new();
    let dirs = |p: &Path| -> Vec<String> {
        crate::os::fs::read_dir(p).map(|rd| rd.flatten().filter(|e| e.path().nx_is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
    };
    for api in dirs(&base) {
        for tag in dirs(&base.join(&api)) {
            for abi in dirs(&base.join(&api).join(&tag)) {
                let dir = base.join(&api).join(&tag).join(&abi);
                let has = ["source.properties", "package.xml", "system.img"].iter().any(|f| dir.join(f).nx_exists());
                let pkg = format!("system-images;{api};{tag};{abi}");
                let Some(mut img) = has.then(|| from_pkg(&pkg, &sdk.host_abi)).flatten() else { continue };
                let props = crate::os::fs::read_to_string(dir.join("source.properties")).map(|t| parse_ini(&t)).unwrap_or_default();
                img.description = ini_get(&props, "Pkg.Desc").unwrap_or_default().to_string();
                img.revision = ini_get(&props, "Pkg.Revision").unwrap_or_default().to_string();
                if let Some(d) = ini_get(&props, "SystemImage.TagDisplay").filter(|d| !d.is_empty()) {
                    if img.tag_group == "Other" {
                        img.tag_label = d.to_string();
                    }
                }
                img.installed = true;
                img.size_mb = Some(super::mb(super::disk_usage(&dir)));
                img.path = dir.to_string_lossy().into_owned();
                out.push(img);
            }
        }
    }
    sort(&mut out);
    out
}

/// Newest API first, then the recommended tags, then the ABI.
pub fn sort(v: &mut [SysImage]) {
    let tag_rank = |t: &str| match t {
        "google_apis_playstore" => 0,
        "google_apis" => 1,
        "default" => 2,
        _ => 3,
    };
    v.sort_by(|a, b| {
        b.api_level
            .cmp(&a.api_level)
            .then_with(|| b.api.cmp(&a.api))
            .then_with(|| tag_rank(&a.tag).cmp(&tag_rank(&b.tag)))
            .then_with(|| a.tag.cmp(&b.tag))
            .then_with(|| b.recommended.cmp(&a.recommended))
            .then_with(|| a.abi.cmp(&b.abi))
    });
}

/// Parses `sdkmanager --list [--include_obsolete]`: the system image rows of its sections (Installed packages,
/// Available Packages, … Obsolete …). Progress lines (`\r`), other packages and unknown lines are skipped.
pub fn parse_list(text: &str, host_abi: &str) -> Vec<SysImage> {
    let mut out: Vec<SysImage> = Vec::new();
    let mut section = String::new();
    for line in text.split(['\n', '\r']) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if !line.starts_with(' ') && t.ends_with(':') && !t.contains('|') {
            section = t.to_lowercase();
            continue;
        }
        let cols: Vec<&str> = t.split('|').map(str::trim).collect();
        if cols.len() < 3 || !cols[0].starts_with("system-images;") {
            continue;
        }
        let Some(mut img) = from_pkg(cols[0], host_abi) else { continue };
        img.revision = cols[1].to_string();
        img.description = cols[2].to_string();
        img.installed = section.starts_with("installed");
        img.obsolete = section.contains("obsolete");
        if section.contains("updates") {
            continue;
        }
        match out.iter_mut().find(|o| o.pkg == img.pkg) {
            Some(o) => {
                o.installed |= img.installed;
                if !img.installed {
                    o.revision = img.revision; // the available revision
                }
            }
            None => out.push(img),
        }
    }
    sort(&mut out);
    out
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    time: u64,
    sdkmanager: String,
    images: Vec<SysImage>,
}

const CACHE_SECS: u64 = 24 * 3600;

/// The system images sdkmanager offers (installed ones marked), from a cache of at most 24 h unless `refresh`.
pub fn available(sdk: &SdkInfo, refresh: bool) -> R<Vec<SysImage>> {
    let sm = sdk.tool("sdkmanager")?;
    let cache_path = sdk.cache_dir.join("available.json");
    let cached: Option<Cache> = crate::os::fs::read(&cache_path).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let mut images = match cached {
        Some(c) if !refresh && c.sdkmanager == sm.to_string_lossy() && super::now_secs().saturating_sub(c.time) < CACHE_SECS => c.images,
        _ => {
            sdk.need_java()?;
            let _g = SDK_LOCK.lock();
            let o = super::run(sdk, sm, &[format!("--sdk_root={}", sdk.root.display()), "--list".into(), "--include_obsolete".into()], None, Duration::from_secs(300))?;
            if !o.ok() {
                return Err(o.error("sdkmanager --list"));
            }
            let images = parse_list(&o.text(), &sdk.host_abi);
            if images.is_empty() {
                return Err("sdkmanager listed no system images (no network?).".into());
            }
            let c = Cache { time: super::now_secs(), sdkmanager: sm.to_string_lossy().into_owned(), images: images.clone() };
            let _ = crate::os::fs::create_dir_all(&sdk.cache_dir);
            let _ = super::write_atomic(&cache_path, &serde_json::to_vec(&c).unwrap_or_default());
            images
        }
    };
    // the installed state as it is now (the cache may be older than an install)
    let inst = installed(sdk);
    for img in images.iter_mut() {
        match inst.iter().find(|i| i.pkg == img.pkg) {
            Some(i) => {
                img.installed = true;
                img.size_mb = i.size_mb;
                img.path = i.path.clone();
            }
            None => {
                img.installed = false;
                img.size_mb = None;
                img.path.clear();
            }
        }
    }
    for i in inst {
        if !images.iter().any(|x| x.pkg == i.pkg) {
            images.push(i);
        }
    }
    sort(&mut images);
    Ok(images)
}

/// One sdkmanager at a time: it locks the SDK, a second one fails.
pub(crate) static SDK_LOCK: Mutex<()> = Mutex::new(());

/// Parses a progress line of sdkmanager: `[=====      ] 42% Downloading x86_64-36_r07.zip...`.
pub fn parse_progress(line: &str) -> Option<Progress> {
    // the bar may follow other text on the same line ("Accept? (y/N): [===   ] 25% …")
    line.match_indices('[').find_map(|(i, _)| bar(&line[i + 1..]))
}

fn bar(rest: &str) -> Option<Progress> {
    let (bar, after) = rest.split_once(']')?;
    if !bar.chars().all(|c| c == '=' || c == ' ' || c == '-' || c == '>') {
        return None;
    }
    let after = after.trim();
    let (pct, text) = after.split_once('%').map(|(p, r)| (p.trim().parse::<u8>().ok(), r.trim())).unwrap_or((None, after));
    pct?;
    Some(Progress { percent: pct.map(|p| p.min(100)), text: text.trim_end_matches('.').trim().to_string() })
}

/// Installs a system image: `sdkmanager --install <pkg>`, answering "y" to its licence questions (the UI said so,
/// see LICENCE_NOTE). `progress` gets every progress line; `cancel` stops it (the process group is killed). The
/// whole output goes to `<state_dir>/sdkmanager.log`.
pub fn install(sdk: &SdkInfo, pkg: &str, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> R<()> {
    sdkmanager_op(sdk, pkg, "--install", progress, cancel)?;
    if !sdk.root.join(pkg.replace(';', "/")).nx_is_dir() {
        return Err(format!("sdkmanager finished, but {pkg} is not installed (see {}).", sdk.state_dir.join("sdkmanager.log").display()));
    }
    Ok(())
}

/// Removes a system image: `sdkmanager --uninstall <pkg>`. (`avds::using_image` lists the AVDs it breaks.)
pub fn uninstall(sdk: &SdkInfo, pkg: &str, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> R<()> {
    sdkmanager_op(sdk, pkg, "--uninstall", progress, cancel)?;
    if sdk.root.join(pkg.replace(';', "/")).nx_is_dir() {
        return Err(format!("sdkmanager finished, but {pkg} is still there."));
    }
    Ok(())
}

fn sdkmanager_op(sdk: &SdkInfo, pkg: &str, op: &str, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> R<()> {
    if !valid_pkg(pkg) {
        return Err(format!("Not a valid system image package: \"{pkg}\"."));
    }
    let start = if op == "--install" { format!("Installing {pkg}…") } else { format!("Removing {pkg}…") };
    sdkmanager_run(sdk, &[op.to_string(), pkg.to_string()], &format!("sdkmanager {op} {pkg}"), &start, true, progress, cancel)
}

/// Runs sdkmanager (`--sdk_root=<sdk> <args>`) as the one SDK job of the moment: waits for the others, reports its
/// progress lines, logs everything to `<state_dir>/sdkmanager.log`, stops on `cancel` (the process group is killed).
/// `yes`: its licence questions are answered "y" (the UI showed them and the user agreed); otherwise its stdin is
/// closed, so a question is answered no and the job fails instead of waiting.
pub(crate) fn sdkmanager_run(sdk: &SdkInfo, args: &[String], what: &str, start: &str, yes: bool, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> R<()> {
    use std::io::Write;
    use crate::os::process::Stdio;
    let sm = sdk.tool("sdkmanager")?;
    sdk.need_java()?;
    progress(Progress { percent: None, text: "Waiting for other SDK jobs…".into() });
    let _g = loop {
        if let Some(g) = SDK_LOCK.try_lock_for(Duration::from_millis(200)) {
            break g;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
    };
    let _ = crate::os::fs::create_dir_all(&sdk.state_dir);
    let log_path = sdk.state_dir.join("sdkmanager.log");
    let mut log = crate::os::fs::OpenOptions::new().create(true).append(true).open(&log_path).ok();
    if let Some(l) = log.as_mut() {
        let _ = writeln!(l, "\n=== {} {what}{}", super::now_secs(), if yes { " (licences answered yes)" } else { "" });
    }
    progress(Progress { percent: Some(0), text: start.to_string() });
    let mut a = vec![format!("--sdk_root={}", sdk.root.display())];
    a.extend(args.iter().cloned());
    let mut c = super::command(sdk, sm, &a);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", sm.display()))?;
    let pid = child.id();
    // the licence questions ("Accept? (y/N):"): a "y" now and then until it ends
    let stdin = child.stdin.take();
    if let Some(mut w) = stdin.filter(|_| yes) {
        std::thread::spawn(move || {
            for _ in 0..600 {
                if w.write_all(b"y\n").and_then(|_| w.flush()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
    // stdout and stderr, cut at \r and \n, through one channel
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    for src in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || split_lines(src, |l| tx.send(l).is_ok()));
    }
    drop(tx);
    let mut tail: Vec<String> = Vec::new();
    let mut cancelled = false;
    let status = loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if let Some(p) = parse_progress(&line) {
                    progress(p);
                } else if !line.trim().is_empty() {
                    if let Some(l) = log.as_mut() {
                        let _ = writeln!(l, "{line}");
                    }
                    let t = line.trim();
                    if t.starts_with("License ") {
                        progress(Progress { percent: None, text: format!("Accepting the {}", t.trim_end_matches(':')) });
                    }
                    tail.push(t.to_string());
                    if tail.len() > 20 {
                        tail.remove(0);
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break child.wait().ok(),
        }
        if cancel.load(Ordering::Relaxed) && !cancelled {
            cancelled = true;
            super::kill_group(pid, libc::SIGTERM);
        }
        if let Ok(Some(s)) = child.try_wait() {
            // drain what is left for a moment, then stop waiting for pipes a grandchild may hold
            while let Ok(line) = rx.recv_timeout(Duration::from_millis(300)) {
                if let Some(p) = parse_progress(&line) {
                    progress(p);
                } else if !line.trim().is_empty() {
                    tail.push(line.trim().to_string());
                }
            }
            break Some(s);
        }
    };
    if cancelled {
        super::kill_group(pid, libc::SIGKILL);
        return Err("Cancelled.".into());
    }
    let ok = status.is_some_and(|s| s.success());
    // sdkmanager sometimes exits 0 after "Warning: … not found" / licence refusals
    let bad = tail.iter().find(|l| l.contains("Failed to find package") || l.contains("not accepted") || l.starts_with("Error:"));
    if !ok || bad.is_some() {
        let msg = bad.cloned().unwrap_or_else(|| tail.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" "));
        return Err(format!("{what} failed: {msg}"));
    }
    progress(Progress { percent: Some(100), text: "Done".into() });
    Ok(())
}

/// Reads a stream and hands out its lines, cut at `\n` and at `\r` (sdkmanager redraws its bar with `\r`).
pub(crate) fn split_lines(mut src: impl Read, mut f: impl FnMut(String) -> bool) {
    let mut buf = [0u8; 4096];
    let mut cur: Vec<u8> = Vec::new();
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if !cur.is_empty() && !f(String::from_utf8_lossy(&cur).into_owned()) {
                    return;
                }
                cur.clear();
            } else {
                cur.push(b);
            }
        }
    }
    if !cur.is_empty() {
        f(String::from_utf8_lossy(&cur).into_owned());
    }
}

/// A licence text from the package.xml files of installed packages (they carry it), e.g. "android-sdk-license",
/// for the UI to show before the user agrees. None when no installed package has it.
pub fn licence_text(sdk: &SdkInfo, id: &str) -> Option<String> {
    let mut cands = vec![sdk.root.join("cmdline-tools/latest/package.xml"), sdk.root.join("emulator/package.xml"), sdk.root.join("platform-tools/package.xml")];
    cands.extend(installed(sdk).into_iter().map(|i| Path::new(&i.path).join("package.xml")));
    let open = format!("<license id=\"{id}\"");
    for p in cands {
        let Ok(text) = crate::os::fs::read_to_string(&p) else { continue };
        if let Some(i) = text.find(&open) {
            let rest = &text[i..];
            let start = rest.find('>')? + 1;
            let end = rest.find("</license>")?;
            if start <= end {
                return Some(xml_unescape(rest[start..end].trim()));
            }
        }
    }
    None
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The licences already accepted in this SDK (files of <sdk>/licenses).
pub fn accepted_licences(sdk: &SdkInfo) -> Vec<String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(sdk.root.join("licenses")).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}
