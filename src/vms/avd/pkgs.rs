//! The Android SDK Manager of Help › Dependencies (desktop src/views/help_sdk.rs, the server's /api/deps/android*,
//! the phone's Dependencies tab): every SDK package (platforms, sources, system images, build-tools, NDK, CMake,
//! platform-tools, the emulator, the command-line tools, extras), installed or offered, with its updates, download
//! size and licence, and ONE Apply that installs and removes a ticked set in one sdkmanager job. Its settings (the
//! SDK location, the channel, a proxy) are a file of their own.
//!
//! Where the facts come from:
//!   installed  the package.xml of every installed package in the SDK (read directly: no Java needed)
//!   offered    `sdkmanager --list --include_obsolete` (kept a day, like the system images' list)
//!   details    the repository XML files sdkmanager keeps in <android user home>/cache: display name, download size
//!              (the Linux archive), licence id and text, dependencies, channel
#[allow(unused_imports)]
use crate::os::NxPath;
use super::images::{self, Progress};
use super::{jobs, SdkInfo, R};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------- settings ----------

pub const CHANNELS: [&str; 4] = ["Stable", "Beta", "Dev", "Canary"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// the SDK folder; "" = $ANDROID_HOME, $ANDROID_SDK_ROOT or ~/Android/Sdk
    pub sdk_path: String,
    /// 0 Stable, 1 Beta, 2 Dev, 3 Canary
    pub channel: u8,
    /// "none" | "http" | "socks"
    pub proxy: String,
    pub proxy_host: String,
    pub proxy_port: u16,
    /// plain HTTP for the downloads (some proxies need it)
    pub no_https: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { sdk_path: String::new(), channel: 0, proxy: "none".into(), proxy_host: String::new(), proxy_port: 0, no_https: false }
    }
}

fn settings_file() -> PathBuf {
    crate::store::data_dir().join("android-sdk.json")
}

pub fn settings() -> Settings {
    crate::os::fs::read(settings_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Checks and saves the settings (the SDK location applies to the next `sdk::detect`).
pub fn save_settings(s: &Settings) -> R<()> {
    check_settings(s)?;
    let f = settings_file();
    if let Some(d) = f.parent() {
        crate::os::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    super::write_atomic(&f, &serde_json::to_vec_pretty(s).unwrap_or_default())
}

pub fn check_settings(s: &Settings) -> R<()> {
    let p = s.sdk_path.trim();
    if !p.is_empty() && !Path::new(p).is_absolute() {
        return Err("The SDK location must be a full path (starting with /).".into());
    }
    if p.contains('\n') {
        return Err("Not a valid SDK location.".into());
    }
    if s.channel > 3 {
        return Err("Unknown channel.".into());
    }
    match s.proxy.as_str() {
        "none" | "" => {}
        "http" | "socks" => {
            let h = s.proxy_host.trim();
            if h.is_empty() || h.len() > 253 || !h.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c)) {
                return Err("Not a valid proxy host.".into());
            }
            if s.proxy_port == 0 {
                return Err("Give the proxy's port.".into());
            }
        }
        _ => return Err("The proxy is none, http or socks.".into()),
    }
    Ok(())
}

/// sdkmanager's options for the settings: channel, proxy, plain HTTP.
pub fn flags(s: &Settings) -> Vec<String> {
    let mut v = vec![format!("--channel={}", s.channel.min(3))];
    if matches!(s.proxy.as_str(), "http" | "socks") && !s.proxy_host.trim().is_empty() && s.proxy_port > 0 {
        v.push(format!("--proxy={}", s.proxy));
        v.push(format!("--proxy_host={}", s.proxy_host.trim()));
        v.push(format!("--proxy_port={}", s.proxy_port));
    }
    if s.no_https {
        v.push("--no_https".into());
    }
    v
}

// ---------- packages ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Package {
    /// sdkmanager's path: "platforms;android-36", "build-tools;36.0.0", "ndk;28.2.13676358", "platform-tools"
    pub path: String,
    /// "Android SDK Build-Tools 36"
    pub name: String,
    /// platform | sources | system-image | add-on | build-tools | ndk | cmake | platform-tools | cmdline-tools |
    /// emulator | extra | other
    pub kind: String,
    /// the tab: "platforms" (by Android version) or "tools"
    pub tab: String,
    /// platforms, sources, system images: "36", "37.2", "Canary"
    pub api: String,
    pub api_level: u32,
    /// "Android 16"
    pub android_name: String,
    /// the installed revision ("" = not installed)
    pub installed: String,
    /// the newest revision offered ("" = not offered)
    pub available: String,
    /// installed and a newer revision is offered
    pub update: bool,
    /// the installed folder, relative to the SDK
    pub location: String,
    /// bytes on disk (installed)
    pub disk: Option<u64>,
    /// bytes to download (from the repository files; None = unknown)
    pub download: Option<u64>,
    pub licence: String,
    /// packages it needs
    pub deps: Vec<String>,
    pub obsolete: bool,
    /// 0 Stable … 3 Canary
    pub channel: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Licence {
    pub id: String,
    pub text: String,
    /// <sdk>/licenses/<id> exists
    pub accepted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Listing {
    pub packages: Vec<Package>,
    pub licences: Vec<Licence>,
    /// when sdkmanager's list was made (unix seconds; 0 = no list, installed packages only)
    pub listed_at: u64,
    /// why only part is shown ("" = everything)
    pub note: String,
    pub settings: Settings,
    pub sdk_root: String,
    pub sdk_exists: bool,
    /// sdkmanager and Java are there: the list can be asked for and Apply works
    pub can_manage: bool,
}

/// What a package path is: (kind, tab, api).
pub fn classify(path: &str) -> (&'static str, &'static str, String) {
    let parts: Vec<&str> = path.split(';').collect();
    let api_of = |s: &str| s.strip_prefix("android-").unwrap_or(s).to_string();
    match parts[0] {
        "platforms" => ("platform", "platforms", parts.get(1).map(|a| api_of(a)).unwrap_or_default()),
        "sources" => ("sources", "platforms", parts.get(1).map(|a| api_of(a)).unwrap_or_default()),
        "system-images" => ("system-image", "platforms", parts.get(1).map(|a| api_of(a)).unwrap_or_default()),
        "add-ons" => ("add-on", "platforms", parts.get(1).and_then(|a| a.rsplit('-').next()).unwrap_or_default().to_string()),
        "build-tools" => ("build-tools", "tools", String::new()),
        "ndk" | "ndk-bundle" => ("ndk", "tools", String::new()),
        "cmake" => ("cmake", "tools", String::new()),
        "platform-tools" => ("platform-tools", "tools", String::new()),
        "cmdline-tools" | "tools" => ("cmdline-tools", "tools", String::new()),
        "emulator" => ("emulator", "tools", String::new()),
        "extras" => ("extra", "tools", String::new()),
        _ => ("other", "tools", String::new()),
    }
}

/// A sortable form of a revision: "36.1.0" > "36.1.0 rc1" > "36.0.0"; "36.0.0-rc5" reads like "36.0.0 rc5".
pub fn rev_key(r: &str) -> (Vec<u64>, u8, Vec<u64>) {
    let r = r.trim();
    let split = r.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(r.len());
    let nums = |s: &str| s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect::<Vec<u64>>();
    let mut main = nums(&r[..split]);
    while main.len() > 1 && main.last() == Some(&0) {
        main.pop();
    }
    let rest = &r[split..];
    if rest.trim().is_empty() {
        (main, 1, Vec::new())
    } else {
        (main, 0, nums(rest))
    }
}

/// `a` is a newer revision than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    !a.is_empty() && rev_key(a) > rev_key(b)
}

/// A package path sdkmanager may get on its command line: letters, digits and `._;-`, not starting with `-`.
pub fn valid_path(p: &str) -> bool {
    (1..=200).contains(&p.len()) && !p.starts_with('-') && !p.contains("..") && p.chars().all(|c| c.is_ascii_alphanumeric() || "._;-".contains(c))
}

// ---------- the XML of packages (package.xml, the repository files) ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub path: String,
    pub name: String,
    pub revision: String,
    pub size: Option<u64>,
    pub licence: String,
    pub deps: Vec<String>,
    pub obsolete: bool,
    pub channel: u8,
}

#[derive(Default)]
struct Archive {
    size: Option<u64>,
    os: String,
    arch: String,
}

/// The packages (remotePackage / localPackage) of an SDK XML file and the licence texts it carries.
pub fn parse_packages(xml: &str) -> (Vec<Meta>, HashMap<String, String>) {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out = Vec::new();
    let mut licences = HashMap::new();
    let mut channels: HashMap<String, u8> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut cur: Option<Meta> = None;
    let mut channel_ref = String::new();
    let mut rev = [String::new(), String::new(), String::new(), String::new()];
    let mut archive: Option<Archive> = None;
    let mut archives: Vec<Archive> = Vec::new();
    let mut licence_id: Option<String> = None;
    let mut channel_id: Option<String> = None;
    let attr = |e: &quick_xml::events::BytesStart, k: &str| -> Option<String> {
        e.attributes().flatten().find(|a| a.key.local_name().as_ref() == k).and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
    };
    loop {
        let ev = match reader.read_event() {
            Ok(e) => e,
            Err(_) => break,
        };
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(ev, Event::Empty(_));
                let name = e.local_name().as_ref().to_string();
                match name.as_str() {
                    "remotePackage" | "localPackage" => {
                        cur = Some(Meta { path: attr(e, "path").unwrap_or_default(), obsolete: attr(e, "obsolete").as_deref() == Some("true"), ..Default::default() });
                        rev = Default::default();
                        archives.clear();
                        channel_ref.clear();
                    }
                    "license" if cur.is_none() => licence_id = attr(e, "id"),
                    "channel" if cur.is_none() => channel_id = attr(e, "id"),
                    "uses-license" => {
                        if let Some(c) = cur.as_mut() {
                            c.licence = attr(e, "ref").unwrap_or_default();
                        }
                    }
                    "dependency" => {
                        if let (Some(c), Some(p)) = (cur.as_mut(), attr(e, "path")) {
                            c.deps.push(p);
                        }
                    }
                    "channelRef" => channel_ref = attr(e, "ref").unwrap_or_default(),
                    "archive" => archive = Some(Archive::default()),
                    _ => {}
                }
                if !empty {
                    stack.push(name);
                    text.clear();
                }
            }
            Event::Text(t) => text.push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0)),
            Event::GeneralRef(r) => {
                let n = r.into_inner().to_string();
                text.push_str(&quick_xml::escape::unescape(&format!("&{n};")).map(|c| c.into_owned()).unwrap_or_default());
            }
            Event::CData(t) => text.push_str(&t.into_inner()),
            Event::End(_) => {
                let Some(name) = stack.pop() else { continue };
                let parent = stack.last().map(String::as_str).unwrap_or("");
                let value = std::mem::take(&mut text).trim().to_string();
                match (name.as_str(), parent) {
                    ("license", _) if cur.is_none() => {
                        if let Some(id) = licence_id.take() {
                            licences.insert(id, value);
                        }
                    }
                    ("channel", _) if cur.is_none() => {
                        if let Some(id) = channel_id.take() {
                            let n = match value.to_lowercase().as_str() {
                                "stable" => 0,
                                "beta" => 1,
                                "dev" => 2,
                                "canary" => 3,
                                _ => id.rsplit('-').next().and_then(|x| x.parse().ok()).unwrap_or(0),
                            };
                            channels.insert(id, n);
                        }
                    }
                    ("major", "revision") => rev[0] = value,
                    ("minor", "revision") => rev[1] = value,
                    ("micro", "revision") => rev[2] = value,
                    ("preview", "revision") => rev[3] = value,
                    ("display-name", _) => {
                        if let Some(c) = cur.as_mut() {
                            c.name = value;
                        }
                    }
                    ("size", "complete") => {
                        if let Some(a) = archive.as_mut() {
                            a.size = value.parse().ok();
                        }
                    }
                    ("host-os", "archive") => {
                        if let Some(a) = archive.as_mut() {
                            a.os = value;
                        }
                    }
                    ("host-arch", "archive") => {
                        if let Some(a) = archive.as_mut() {
                            a.arch = value;
                        }
                    }
                    ("archive", _) => {
                        if let Some(a) = archive.take() {
                            archives.push(a);
                        }
                    }
                    ("remotePackage" | "localPackage", _) => {
                        if let Some(mut c) = cur.take() {
                            let mut r = rev[0].clone();
                            for part in [&rev[1], &rev[2]] {
                                if !part.is_empty() {
                                    r = format!("{r}.{part}");
                                }
                            }
                            if !rev[3].is_empty() {
                                r = format!("{r} rc{}", rev[3]);
                            }
                            c.revision = r;
                            c.channel = channels.get(&channel_ref).copied().unwrap_or(if channel_ref.is_empty() { 0 } else { channel_ref.rsplit('-').next().and_then(|x| x.parse().ok()).unwrap_or(0) });
                            let host_arch = if std::env::consts::ARCH == "aarch64" { "aarch64" } else { "x64" };
                            c.size = archives
                                .iter()
                                .filter(|a| a.os.is_empty() || a.os == "linux")
                                .filter(|a| a.arch.is_empty() || a.arch == host_arch)
                                .find_map(|a| a.size);
                            if !c.path.is_empty() {
                                out.push(c);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    (out, licences)
}

/// The repository files sdkmanager keeps (`sdkbin-1_*` in <android user home>/cache): every package they describe
/// (the newest revision of each) and the licence texts.
pub fn repository(sdk: &SdkInfo) -> (HashMap<String, Meta>, HashMap<String, String>) {
    let dir = sdk.user_home.clone().unwrap_or_else(|| sdk.home.join(".android")).join("cache");
    let mut metas: HashMap<String, Meta> = HashMap::new();
    let mut licences = HashMap::new();
    let Ok(rd) = crate::os::fs::read_dir(&dir) else { return (metas, licences) };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("sdkbin-"))).collect();
    files.sort();
    for f in files {
        let Ok(text) = crate::os::fs::read_to_string(&f) else { continue };
        if !text.contains("remotePackage") {
            continue;
        }
        let (pkgs, lic) = parse_packages(&text);
        licences.extend(lic);
        for m in pkgs {
            match metas.get(&m.path) {
                Some(old) if !newer(&m.revision, &old.revision) => {}
                _ => {
                    metas.insert(m.path.clone(), m);
                }
            }
        }
    }
    (metas, licences)
}

/// The installed packages: the package.xml under the SDK (a folder with one is a package: not looked into further),
/// with their folder and size on disk.
pub fn installed(root: &Path) -> Vec<(Meta, String, u64)> {
    fn walk(dir: &Path, root: &Path, depth: usize, out: &mut Vec<(Meta, String, u64)>) {
        let px = dir.join("package.xml");
        if px.nx_is_file() {
            if let Ok(text) = crate::os::fs::read_to_string(&px) {
                if let Some(m) = parse_packages(&text).0.into_iter().next() {
                    let rel = dir.strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    out.push((m, rel, dir_size(dir)));
                    return;
                }
            }
        }
        if depth == 0 {
            return;
        }
        let Ok(rd) = crate::os::fs::read_dir(dir) else { return };
        let mut subs: Vec<PathBuf> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
        subs.sort();
        for s in subs {
            let n = s.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if n.starts_with('.') || n == "licenses" || n == "temp" {
                continue;
            }
            walk(&s, root, depth - 1, out);
        }
    }
    let mut out = Vec::new();
    walk(root, root, 4, &mut out);
    out
}

/// The bytes of the files under a folder (links not followed).
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(rd) = crate::os::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                todo.push(e.path());
            } else {
                total += md.len();
            }
        }
    }
    total
}

/// One row of `sdkmanager --list`: section ("installed" | "available" | "updates"), obsolete, columns.
pub fn parse_list(text: &str) -> Vec<(String, bool, Vec<String>)> {
    let mut out = Vec::new();
    let mut section = String::new();
    for line in text.split(['\n', '\r']) {
        let t = line.trim();
        if t.is_empty() || t.starts_with('[') {
            continue;
        }
        if !line.starts_with(' ') && t.ends_with(':') && !t.contains('|') {
            section = t.to_lowercase();
            continue;
        }
        let cols: Vec<String> = t.split('|').map(|c| c.trim().to_string()).collect();
        if cols.len() < 3 || cols[0] == "Path" || cols[0] == "ID" || cols[0].starts_with("---") || !valid_path(&cols[0]) {
            continue;
        }
        let which = if section.contains("update") {
            "updates"
        } else if section.starts_with("installed") {
            "installed"
        } else if section.starts_with("available") {
            "available"
        } else {
            continue;
        };
        out.push((which.to_string(), section.contains("obsolete"), cols));
    }
    out
}

#[derive(Serialize, Deserialize, Default)]
struct ListCache {
    time: u64,
    key: String,
    text: String,
}

const LIST_SECS: u64 = 24 * 3600;

/// sdkmanager's list for the settings, from a cache of a day unless `refresh`: (text, when).
fn sdk_list(sdk: &SdkInfo, s: &Settings, refresh: bool) -> R<(String, u64)> {
    let sm = sdk.tool("sdkmanager")?;
    let mut args = vec![format!("--sdk_root={}", sdk.root.display()), "--list".to_string(), "--include_obsolete".to_string()];
    args.extend(flags(s));
    let key = format!("{}|{}", sm.display(), args.join(" "));
    let path = sdk.cache_dir.join("sdk-packages.json");
    if !refresh {
        if let Some(c) = crate::os::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<ListCache>(&b).ok()) {
            if c.key == key && super::now_secs().saturating_sub(c.time) < LIST_SECS {
                return Ok((c.text, c.time));
            }
        }
    }
    sdk.need_java()?;
    let o = {
        let _g = images::SDK_LOCK.lock();
        super::run(sdk, sm, &args, None, Duration::from_secs(300))?
    };
    if !o.ok() {
        return Err(o.error("sdkmanager --list"));
    }
    let text = o.text();
    let now = super::now_secs();
    let _ = crate::os::fs::create_dir_all(&sdk.cache_dir);
    let _ = super::write_atomic(&path, &serde_json::to_vec(&ListCache { time: now, key, text: text.clone() }).unwrap_or_default());
    Ok((text, now))
}

/// Every package, installed or offered, with what is known of it. `refresh` asks sdkmanager again.
pub fn list(sdk: &SdkInfo, refresh: bool) -> Listing {
    let s = settings();
    let mut l = Listing { settings: s.clone(), sdk_root: sdk.root.to_string_lossy().into_owned(), sdk_exists: sdk.root_exists, can_manage: sdk.sdkmanager.is_some() && sdk.java.is_some(), ..Default::default() };
    let (repo, texts) = repository(sdk);
    let mut by: HashMap<String, Package> = HashMap::new();
    let new_pkg = |path: &str| {
        let (kind, tab, api) = classify(path);
        let api_level = images::api_level(&api);
        let android_name = if api.is_empty() { String::new() } else { images::android_name(&api) };
        Package { path: path.to_string(), kind: kind.into(), tab: tab.into(), api, api_level, android_name, ..Default::default() }
    };
    // what is offered: sdkmanager's list, else the repository files of the channel
    let listed = if l.can_manage {
        match sdk_list(sdk, &s, refresh) {
            Ok((text, time)) => {
                l.listed_at = time;
                Some(parse_list(&text))
            }
            Err(e) => {
                l.note = format!("{e} Showing what is known without it.");
                None
            }
        }
    } else {
        l.note = if !sdk.root_exists {
            format!("No Android SDK in {}: install it with the Android SDK item of Dependencies, or choose its location in Settings.", sdk.root.display())
        } else if sdk.sdkmanager.is_none() {
            "sdkmanager (Android command-line tools) is missing: only the installed packages are shown.".into()
        } else {
            "Java was not found: sdkmanager needs it. Only the installed packages are shown.".into()
        };
        None
    };
    match &listed {
        Some(rows) => {
            for (section, obsolete, cols) in rows {
                if section == "updates" {
                    // ID | Installed | Available
                    let p = by.entry(cols[0].clone()).or_insert_with(|| new_pkg(&cols[0]));
                    if newer(&cols[2], &p.available) {
                        p.available = cols[2].clone();
                    }
                    continue;
                }
                if section != "available" {
                    continue;
                }
                let p = by.entry(cols[0].clone()).or_insert_with(|| new_pkg(&cols[0]));
                if newer(&cols[1], &p.available) {
                    p.available = cols[1].clone();
                }
                if p.name.is_empty() {
                    p.name = cols[2].clone();
                }
                p.obsolete |= *obsolete;
            }
        }
        None if l.can_manage || sdk.root_exists => {
            for m in repo.values().filter(|m| m.channel <= s.channel && !m.obsolete) {
                let p = by.entry(m.path.clone()).or_insert_with(|| new_pkg(&m.path));
                p.available = m.revision.clone();
            }
        }
        None => {}
    }
    for (m, rel, size) in installed(&sdk.root) {
        let p = by.entry(m.path.clone()).or_insert_with(|| new_pkg(&m.path));
        p.installed = m.revision.clone();
        p.location = rel;
        p.disk = Some(size);
        p.obsolete |= m.obsolete;
        if p.name.is_empty() {
            p.name = m.name.clone();
        }
        if p.licence.is_empty() {
            p.licence = m.licence.clone();
        }
    }
    for p in by.values_mut() {
        if let Some(m) = repo.get(&p.path) {
            // an installed package sdkmanager's list did not offer again: the repository's revision of the channel
            if !p.installed.is_empty() && m.channel <= s.channel && newer(&m.revision, &p.available) {
                p.available = m.revision.clone();
            }
            if !m.name.is_empty() {
                p.name = m.name.clone();
            }
            if p.available.is_empty() || p.available == m.revision {
                p.download = m.size;
            }
            if !m.licence.is_empty() {
                p.licence = m.licence.clone();
            }
            p.deps = m.deps.clone();
            p.channel = m.channel;
        }
        if p.name.is_empty() {
            p.name = p.path.clone();
        }
        p.update = !p.installed.is_empty() && newer(&p.available, &p.installed);
    }
    let mut pkgs: Vec<Package> = by.into_values().collect();
    pkgs.sort_by(|a, b| {
        a.tab.cmp(&b.tab).then(b.api_level.cmp(&a.api_level)).then(kind_order(&a.kind).cmp(&kind_order(&b.kind))).then(rev_key(&b.path.replace(';', " ")).cmp(&rev_key(&a.path.replace(';', " ")))).then(a.path.cmp(&b.path))
    });
    let used: HashSet<&str> = pkgs.iter().map(|p| p.licence.as_str()).filter(|x| !x.is_empty()).collect();
    let mut ids: Vec<&str> = used.into_iter().collect();
    ids.sort();
    l.licences = ids
        .into_iter()
        .map(|id| Licence { id: id.into(), text: texts.get(id).cloned().or_else(|| images::licence_text(sdk, id)).unwrap_or_default(), accepted: sdk.root.join("licenses").join(id).nx_is_file() })
        .collect();
    l.packages = pkgs;
    l
}

fn kind_order(k: &str) -> u8 {
    match k {
        "platform" => 0,
        "sources" => 1,
        "system-image" => 2,
        "add-on" => 3,
        "build-tools" => 4,
        "platform-tools" => 5,
        "cmdline-tools" => 6,
        "emulator" => 7,
        "ndk" => 8,
        "cmake" => 9,
        "extra" => 10,
        _ => 11,
    }
}

// ---------- apply ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Plan {
    pub install: Vec<String>,
    pub remove: Vec<String>,
    /// packages the installs need that are not installed nor ticked (sdkmanager adds them)
    pub also: Vec<String>,
    /// bytes to download (the known sizes)
    pub download: u64,
    /// packages whose size is unknown
    pub unknown_sizes: usize,
    /// bytes freed by the removals
    pub frees: u64,
    /// licences to accept first (not accepted yet)
    pub licences: Vec<Licence>,
    pub warnings: Vec<String>,
}

/// What an Apply would do: checks the paths, adds the dependencies, sums the sizes, lists the licences to accept and
/// what a removal breaks. `avds_using(pkg)` gives the AVDs a system image runs.
pub fn plan(l: &Listing, install: &[String], remove: &[String], avds_using: &dyn Fn(&str) -> Vec<String>) -> R<Plan> {
    let find = |p: &str| l.packages.iter().find(|x| x.path == p);
    let mut plan = Plan::default();
    for p in install.iter().chain(remove) {
        if !valid_path(p) {
            return Err(format!("Not a valid SDK package: \"{p}\"."));
        }
    }
    if install.is_empty() && remove.is_empty() {
        return Err("Nothing is ticked.".into());
    }
    if let Some(p) = install.iter().find(|p| remove.contains(p)) {
        return Err(format!("{p} is both installed and removed."));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut todo: Vec<String> = install.to_vec();
    while let Some(p) = todo.pop() {
        if !seen.insert(p.clone()) {
            continue;
        }
        let pkg = find(&p);
        match pkg {
            Some(x) if x.available.is_empty() && x.installed.is_empty() => return Err(format!("{p} is not offered.")),
            None => return Err(format!("{p} is not offered on this channel.")),
            _ => {}
        }
        let pkg = pkg.unwrap();
        match pkg.download {
            Some(b) => plan.download += b,
            None => plan.unknown_sizes += 1,
        }
        if !install.contains(&p) {
            plan.also.push(p.clone());
        }
        for d in &pkg.deps {
            let installed = find(d).is_some_and(|x| !x.installed.is_empty() && !x.update);
            if !installed && !seen.contains(d) {
                todo.push(d.clone());
            }
        }
        if !pkg.licence.is_empty() && !plan.licences.iter().any(|x| x.id == pkg.licence) {
            if let Some(lic) = l.licences.iter().find(|x| x.id == pkg.licence && !x.accepted) {
                plan.licences.push(lic.clone());
            }
        }
    }
    for p in remove {
        let Some(pkg) = find(p) else { return Err(format!("{p} is not installed.")) };
        if pkg.installed.is_empty() {
            return Err(format!("{p} is not installed."));
        }
        plan.frees += pkg.disk.unwrap_or(0);
        match pkg.kind.as_str() {
            "system-image" => {
                let avds = avds_using(p);
                if !avds.is_empty() {
                    plan.warnings.push(format!("{} AVD(s) use {p} and will not start: {}.", avds.len(), avds.join(", ")));
                }
            }
            "cmdline-tools" => {
                if l.packages.iter().filter(|x| x.kind == "cmdline-tools" && !x.installed.is_empty() && !remove.contains(&x.path)).count() == 0 {
                    plan.warnings.push("This removes sdkmanager itself: the SDK Manager cannot install anything afterwards (Dependencies › Android SDK installs it again).".into());
                }
            }
            "platform-tools" => plan.warnings.push("adb goes with platform-tools: the AVD Manager cannot reach devices without it.".into()),
            "emulator" => plan.warnings.push("Without the emulator, AVDs cannot be started.".into()),
            _ => {}
        }
        // an installed package that needs it
        let needs: Vec<&str> = l.packages.iter().filter(|x| !x.installed.is_empty() && !remove.contains(&x.path) && x.deps.iter().any(|d| d == p)).map(|x| x.path.as_str()).collect();
        if !needs.is_empty() {
            plan.warnings.push(format!("{p} is needed by {}.", needs.join(", ")));
        }
    }
    plan.also.sort();
    plan.install = install.to_vec();
    plan.remove = remove.to_vec();
    Ok(plan)
}

/// Runs a plan as one job: the installs in one `sdkmanager --install`, then the removals in one `--uninstall`.
/// `accept`: the user agreed to the plan's licences (sdkmanager's questions are answered yes). Returns the job id.
pub fn apply(sdk: &SdkInfo, install: Vec<String>, remove: Vec<String>, accept: bool) -> R<String> {
    if install.iter().chain(&remove).any(|p| !valid_path(p)) {
        return Err("Not a valid SDK package.".into());
    }
    if install.is_empty() && remove.is_empty() {
        return Err("Nothing is ticked.".into());
    }
    sdk.tool("sdkmanager")?;
    sdk.need_java()?;
    let n = install.len() + remove.len();
    let title = match (install.len(), remove.len()) {
        (i, 0) => format!("Installing {i} SDK package(s)"),
        (0, r) => format!("Removing {r} SDK package(s)"),
        (i, r) => format!("Installing {i} and removing {r} SDK package(s)"),
    };
    let target = install.iter().chain(&remove).cloned().collect::<Vec<_>>().join(" ");
    let sdk = sdk.clone();
    let fl = flags(&settings());
    Ok(jobs::spawn("sdk-apply", &title, &target, move |ctx| {
        if !install.is_empty() {
            let mut a = vec!["--install".to_string()];
            a.extend(install.iter().cloned());
            a.extend(fl.iter().cloned());
            let what = format!("sdkmanager --install {}", install.join(" "));
            images::sdkmanager_run(&sdk, &a, &what, &format!("Installing {}…", short_list(&install)), accept, &|p| ctx.progress(p), ctx.cancel_flag())?;
            let missing: Vec<&String> = install.iter().filter(|p| !sdk.root.join(p.replace(';', "/")).nx_is_dir()).collect();
            if !missing.is_empty() {
                return Err(format!("sdkmanager finished, but these are not installed: {} (see {}).", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "), sdk.state_dir.join("sdkmanager.log").display()));
            }
        }
        if !remove.is_empty() {
            let mut a = vec!["--uninstall".to_string()];
            a.extend(remove.iter().cloned());
            let what = format!("sdkmanager --uninstall {}", remove.join(" "));
            images::sdkmanager_run(&sdk, &a, &what, &format!("Removing {}…", short_list(&remove)), false, &|p| ctx.progress(p), ctx.cancel_flag())?;
        }
        ctx.progress(Progress { percent: Some(100), text: format!("Done: {n} package(s)") });
        Ok(())
    }))
}

/// Updates every installed package that has a newer revision (`sdkmanager --update`). Returns the job id.
pub fn update_all(sdk: &SdkInfo, accept: bool) -> R<String> {
    sdk.tool("sdkmanager")?;
    sdk.need_java()?;
    let sdk = sdk.clone();
    let mut a = vec!["--update".to_string()];
    a.extend(flags(&settings()));
    Ok(jobs::spawn("sdk-update", "Updating the Android SDK", "all", move |ctx| {
        images::sdkmanager_run(&sdk, &a, "sdkmanager --update", "Updating the installed packages…", accept, &|p| ctx.progress(p), ctx.cancel_flag())
    }))
}

/// Accepts every SDK licence not accepted yet (`sdkmanager --licenses`, answered yes: the UI showed them). Job id.
pub fn accept_licences(sdk: &SdkInfo) -> R<String> {
    sdk.tool("sdkmanager")?;
    sdk.need_java()?;
    let sdk = sdk.clone();
    let mut a = vec!["--licenses".to_string()];
    a.extend(flags(&settings()));
    Ok(jobs::spawn("sdk-licences", "Accepting the Android SDK licences", "licences", move |ctx| {
        images::sdkmanager_run(&sdk, &a, "sdkmanager --licenses", "Accepting the licences…", true, &|p| ctx.progress(p), ctx.cancel_flag())
    }))
}

fn short_list(v: &[String]) -> String {
    if v.len() <= 2 {
        v.join(", ")
    } else {
        format!("{}, {} and {} more", v[0], v[1], v.len() - 2)
    }
}

/// The SDK Manager's jobs (apply, update, licences), oldest first.
pub fn jobs() -> Vec<jobs::JobInfo> {
    jobs::list().into_iter().filter(|j| j.kind.starts_with("sdk-")).collect()
}

/// "1.2 GB", "340 MB", "12 KB".
pub fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}
