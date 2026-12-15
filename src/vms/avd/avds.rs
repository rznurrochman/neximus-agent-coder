//! The AVDs: `<avd_home>/<name>.ini` + `<name>.avd/config.ini` read directly (fast, no Java), created with
//! avdmanager, and changed (hardware, rename, duplicate, delete, wipe) by editing those files, as avdmanager would.
//! Nothing here touches an AVD while its emulator runs.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::images::{android_name, pkg_from_sysdir, tag_label};
use super::{check_name, ini_get, parse_ini, parse_size_mb, set_ini_keys, write_atomic, SdkInfo, R};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Avd {
    pub name: String,
    pub display_name: String,
    /// the AVD folder (<name>.avd)
    pub path: String,
    /// "36", "36.1", "35-ext15", "CANARY"
    pub api: String,
    /// "Android 16"
    pub android_name: String,
    /// google_apis, google_apis_playstore, default…
    pub tag: String,
    pub tag_label: String,
    pub abi: String,
    /// system-images;android-36;google_apis;x86_64
    pub image_pkg: String,
    /// pixel_7
    pub device_id: String,
    /// Pixel 7
    pub device_name: String,
    pub ram_mb: u64,
    /// internal storage (disk.dataPartition.size)
    pub storage_mb: u64,
    /// 0 = no SD card
    pub sdcard_mb: u64,
    /// auto | host | swiftshader_indirect | guest | off
    pub gpu: String,
    pub keyboard: bool,
    pub frame: bool,
    pub size_on_disk_mb: u64,
    /// why it cannot start (folder or config.ini missing, system image not installed)
    pub broken: Option<String>,
    /// the adb serial of its running emulator (`attach_running`)
    pub running_serial: Option<String>,
    /// the PID of its running emulator (from /proc, also when adb does not see it yet)
    pub pid: Option<u32>,
    /// the snapshots saved in its folder (snapshots/<name>/)
    pub snapshots: Vec<String>,
}

/// The hardware settings the create and edit forms set.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AvdHw {
    pub ram_mb: u64,
    pub storage_mb: u64,
    /// 0 = none
    pub sdcard_mb: u64,
    /// auto | host | swiftshader_indirect | angle_indirect | guest | off
    pub gpu: String,
    pub keyboard: bool,
    pub frame: bool,
}

impl Default for AvdHw {
    fn default() -> Self {
        AvdHw { ram_mb: 2048, storage_mb: 6144, sdcard_mb: 512, gpu: "auto".into(), keyboard: true, frame: true }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AvdSpec {
    pub name: String,
    /// "" = the name with spaces for underscores
    pub display_name: String,
    /// a device profile id of `devices()` (pixel_7, "Nexus 10", …)
    pub device_id: String,
    /// an installed system image: system-images;android-36;google_apis;x86_64
    pub image_pkg: String,
    pub hw: AvdHw,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct DeviceProfile {
    pub id: String,
    pub name: String,
    pub oem: String,
    /// phone | tablet | foldable | tv | wear | automotive | desktop | xr
    pub category: String,
    /// the diagonal, e.g. "6.3\"" ("" when unknown)
    pub screen: String,
    /// avdmanager's tag (android-wear, android-tv…), "" for phones and tablets
    pub tag: String,
}

/// The device categories in the order the create form groups them, with their labels.
pub const CATEGORIES: [(&str, &str); 8] = [
    ("phone", "Phone"),
    ("tablet", "Tablet"),
    ("foldable", "Foldable"),
    ("tv", "TV"),
    ("wear", "Wear OS"),
    ("automotive", "Automotive"),
    ("desktop", "Desktop"),
    ("xr", "XR"),
];

pub const GPU_MODES: [&str; 6] = ["auto", "host", "swiftshader_indirect", "angle_indirect", "guest", "off"];

/// Files of an AVD folder that belong to one emulator run (or its user data), not to the AVD's definition: not
/// copied by `duplicate`.
const RUN_FILES: [&str; 8] = ["hardware-qemu.ini", "bootcompleted.ini", "tmpAdbCmds", "emu-launch-params.txt", "read-snapshot.txt", "quickbootChoice.ini", "snapshots", "multiinstance.lock"];

fn yes(v: Option<&str>, dflt: bool) -> bool {
    match v.map(|s| s.trim().to_ascii_lowercase()) {
        Some(s) if s == "yes" || s == "true" || s == "1" => true,
        Some(s) if s == "no" || s == "false" || s == "0" => false,
        _ => dflt,
    }
}

fn yn(b: bool) -> String {
    if b { "yes" } else { "no" }.into()
}

/// The folder `<avd_home>/<name>.ini` points to: `path=`, else `path.rel=` (relative to the Android user home, the
/// parent of avd_home), else `<avd_home>/<name>.avd` when it exists.
pub fn resolve_dir(sdk: &SdkInfo, name: &str) -> Option<PathBuf> {
    let kv = crate::os::fs::read_to_string(sdk.avd_home.join(format!("{name}.ini"))).map(|t| parse_ini(&t)).unwrap_or_default();
    let mut cands = Vec::new();
    if let Some(p) = ini_get(&kv, "path") {
        cands.push(PathBuf::from(p));
    }
    if let Some(r) = ini_get(&kv, "path.rel") {
        if let Some(parent) = sdk.avd_home.parent() {
            cands.push(parent.join(r));
        }
    }
    cands.push(sdk.avd_home.join(format!("{name}.avd")));
    cands.into_iter().find(|p| p.nx_is_dir())
}

/// The AVDs, sorted by name (broken ones included, with the reason). Fast: files only, plus one /proc scan.
pub fn list(sdk: &SdkInfo) -> Vec<Avd> {
    let Ok(rd) = crate::os::fs::read_dir(&sdk.avd_home) else { return Vec::new() };
    let pids = super::emu::emulator_pids();
    let mut out: Vec<Avd> = rd
        .flatten()
        .filter_map(|e| {
            let f = e.file_name().to_string_lossy().into_owned();
            let name = f.strip_suffix(".ini")?.to_string();
            e.path().nx_is_file().then_some(name)
        })
        .map(|name| {
            let mut a = read(sdk, &name);
            a.pid = pids.get(&name).copied();
            a
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// One AVD by name.
pub fn get(sdk: &SdkInfo, name: &str) -> R<Avd> {
    check_name(name)?;
    if !sdk.avd_home.join(format!("{name}.ini")).nx_is_file() {
        return Err(format!("There is no AVD named {name}."));
    }
    let mut a = read(sdk, name);
    a.pid = super::emu::avd_pid(name);
    Ok(a)
}

fn read(sdk: &SdkInfo, name: &str) -> Avd {
    let ini_text = crate::os::fs::read_to_string(sdk.avd_home.join(format!("{name}.ini"))).unwrap_or_default();
    let ini = parse_ini(&ini_text);
    let dir = resolve_dir(sdk, name);
    let cfg_text = dir.as_ref().and_then(|d| crate::os::fs::read_to_string(d.join("config.ini")).ok());
    let cfg = cfg_text.as_deref().map(parse_ini).unwrap_or_default();
    let mut a = from_config(name, &ini, &cfg, &sdk.root);
    match &dir {
        None => {
            a.path = ini_get(&ini, "path").unwrap_or_default().to_string();
            a.broken = Some(format!("The AVD folder is missing ({}).", if a.path.is_empty() { "no path in the .ini" } else { a.path.as_str() }));
        }
        Some(d) => {
            a.path = d.to_string_lossy().into_owned();
            if cfg_text.is_none() {
                a.broken = Some("config.ini is missing in the AVD folder.".into());
            }
            a.size_on_disk_mb = super::mb(super::disk_usage(d));
            a.snapshots = snapshot_dirs(d);
        }
    }
    a
}

/// The snapshots saved in an AVD folder.
pub fn snapshot_dirs(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(dir.join("snapshots"))
        .map(|rd| rd.flatten().filter(|e| e.path().nx_is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// An AVD from its .ini and config.ini (pure: the tests feed fixtures). `broken` says when the image is missing.
pub fn from_config(name: &str, ini: &[(String, String)], cfg: &[(String, String)], sdk_root: &Path) -> Avd {
    let get = |k: &str| ini_get(cfg, k);
    let sysdir = get("image.sysdir.1").unwrap_or_default().to_string();
    let image_pkg = pkg_from_sysdir(&sysdir).unwrap_or_default();
    // the API: from the image folder (android-36.1), else target= (android-36)
    let api = image_pkg
        .split(';')
        .nth(1)
        .map(str::to_string)
        .or_else(|| get("target").or(ini_get(ini, "target")).map(str::to_string))
        .map(|t| t.trim_start_matches("android-").to_string())
        .unwrap_or_default();
    let tag = get("tag.id").map(str::to_string).or_else(|| image_pkg.split(';').nth(2).map(str::to_string)).unwrap_or_default();
    let abi = get("abi.type").map(str::to_string).or_else(|| image_pkg.split(';').nth(3).map(str::to_string)).unwrap_or_default();
    let device_id = get("hw.device.name").unwrap_or_default().to_string();
    let gpu_on = yes(get("hw.gpu.enabled"), true);
    let gpu = if !gpu_on { "off".to_string() } else { get("hw.gpu.mode").unwrap_or("auto").to_string() };
    let sdcard_mb = if yes(get("hw.sdCard"), true) { get("sdcard.size").and_then(|v| parse_size_mb(v, b'M')).unwrap_or(0) } else { 0 };
    let broken = if sysdir.is_empty() {
        Some("No system image is set in config.ini (image.sysdir.1).".to_string())
    } else if !sdk_root.join(sysdir.trim_end_matches('/')).nx_is_dir() {
        Some(format!("System image not installed: {}", if image_pkg.is_empty() { sysdir.as_str() } else { image_pkg.as_str() }))
    } else {
        None
    };
    Avd {
        name: name.to_string(),
        display_name: get("avd.ini.displayname").filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| name.replace('_', " ")),
        path: String::new(),
        android_name: android_name(&api),
        api,
        tag_label: get("tag.display").filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| tag_label(&tag)),
        tag,
        abi,
        image_pkg,
        device_name: device_name(&device_id),
        device_id,
        ram_mb: get("hw.ramSize").and_then(|v| parse_size_mb(v, b'M')).unwrap_or(0),
        storage_mb: get("disk.dataPartition.size").and_then(|v| parse_size_mb(v, b'B')).unwrap_or(0),
        sdcard_mb,
        gpu,
        keyboard: yes(get("hw.keyboard"), false),
        frame: yes(get("showDeviceFrame"), true),
        size_on_disk_mb: 0,
        broken,
        running_serial: None,
        pid: None,
        snapshots: Vec::new(),
    }
}

/// Fills `running_serial` (and the PID) from `emu::running()`.
pub fn attach_running(avds: &mut [Avd], running: &[super::emu::Running]) {
    for a in avds.iter_mut() {
        if let Some(r) = running.iter().find(|r| r.avd.as_deref() == Some(a.name.as_str())) {
            a.running_serial = Some(r.serial.clone());
            if a.pid.is_none() {
                a.pid = r.pid;
            }
        }
    }
}

// ---------- device profiles ----------

static DEVICES: Mutex<Option<(PathBuf, Vec<DeviceProfile>)>> = Mutex::new(None);

/// The device profiles of `avdmanager list device`, kept in memory after the first call (Java takes seconds).
pub fn devices(sdk: &SdkInfo) -> R<Vec<DeviceProfile>> {
    let am = sdk.tool("avdmanager")?.to_path_buf();
    if let Some((p, v)) = DEVICES.lock().as_ref() {
        if *p == am {
            return Ok(v.clone());
        }
    }
    sdk.need_java()?;
    let o = super::run(sdk, &am, &super::args(&["list", "device"]), None, Duration::from_secs(90))?;
    if !o.ok() {
        return Err(o.error("avdmanager list device"));
    }
    let v = parse_devices(&o.text());
    if v.is_empty() {
        return Err("avdmanager listed no device profiles.".into());
    }
    *DEVICES.lock() = Some((am, v.clone()));
    Ok(v)
}

/// Forgets the cached device profiles.
pub fn devices_refresh() {
    *DEVICES.lock() = None;
}

/// Parses `avdmanager list device`: `id: 31 or "pixel_7"` blocks with `Name:`, `OEM :` and `Tag :` lines.
pub fn parse_devices(text: &str) -> Vec<DeviceProfile> {
    let mut out: Vec<DeviceProfile> = Vec::new();
    let mut cur: Option<DeviceProfile> = None;
    let finish = |d: Option<DeviceProfile>, out: &mut Vec<DeviceProfile>| {
        if let Some(mut d) = d {
            if d.name.is_empty() {
                d.name = d.id.clone();
            }
            d.category = category(&d.id, &d.name, &d.tag).into();
            d.screen = screen(&d.id, &d.name);
            out.push(d);
        }
    };
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("id:") {
            finish(cur.take(), &mut out);
            // `id: 31 or "pixel_7"`
            let id = rest.split_once('"').map(|(_, r)| r.trim_end_matches('"').to_string()).unwrap_or_else(|| rest.trim().to_string());
            cur = (!id.is_empty()).then(|| DeviceProfile { id, ..Default::default() });
        } else if let Some(d) = cur.as_mut() {
            if let Some((k, v)) = l.split_once(':') {
                match k.trim() {
                    "Name" => d.name = v.trim().to_string(),
                    "OEM" => d.oem = v.trim().to_string(),
                    "Tag" => d.tag = v.trim().to_string(),
                    _ => {}
                }
            } else if l.starts_with("---") {
                finish(cur.take(), &mut out);
            }
        }
    }
    finish(cur, &mut out);
    out
}

fn category(id: &str, name: &str, tag: &str) -> &'static str {
    let low = format!("{} {}", id.to_lowercase(), name.to_lowercase());
    if tag.contains("wear") {
        "wear"
    } else if tag.contains("-tv") || tag.ends_with("tv") {
        "tv"
    } else if tag.contains("automotive") {
        "automotive"
    } else if tag.contains("desktop") {
        "desktop"
    } else if tag.contains("xr") || tag.contains("glasses") {
        "xr"
    } else if low.contains("fold") || low.contains("rollable") {
        "foldable"
    } else if low.contains("tablet") || low.contains("freeform") || ["pixel_c", "nexus 7", "nexus 7 2013", "nexus 9", "nexus 10"].contains(&id.to_lowercase().as_str()) {
        "tablet"
    } else if screen_inches(id, name).is_some_and(|s| s >= 7.0) {
        "tablet"
    } else {
        "phone"
    }
}

/// Diagonals of common profiles (avdmanager does not print them); others from a name like "7.6in Foldable".
const SCREENS: [(&str, f32); 34] = [
    ("pixel", 5.0),
    ("pixel_xl", 5.5),
    ("pixel_2", 5.0),
    ("pixel_2_xl", 6.0),
    ("pixel_3", 5.46),
    ("pixel_3_xl", 6.3),
    ("pixel_3a", 5.6),
    ("pixel_3a_xl", 6.0),
    ("pixel_4", 5.7),
    ("pixel_4_xl", 6.3),
    ("pixel_4a", 5.8),
    ("pixel_5", 6.0),
    ("pixel_6", 6.4),
    ("pixel_6_pro", 6.7),
    ("pixel_6a", 6.1),
    ("pixel_7", 6.3),
    ("pixel_7_pro", 6.7),
    ("pixel_c", 10.2),
    ("pixel_tablet", 10.95),
    ("small_phone", 4.65),
    ("medium_phone", 6.4),
    ("medium_tablet", 10.05),
    ("Nexus 4", 4.7),
    ("Nexus 5", 4.95),
    ("Nexus 5X", 5.2),
    ("Nexus 6", 5.96),
    ("Nexus 6P", 5.7),
    ("Nexus 7", 7.0),
    ("Nexus 7 2013", 7.02),
    ("Nexus 9", 8.9),
    ("Nexus 10", 10.05),
    ("Nexus One", 3.7),
    ("Nexus S", 4.0),
    ("Galaxy Nexus", 4.65),
];

fn screen_inches(id: &str, name: &str) -> Option<f32> {
    if let Some((_, s)) = SCREENS.iter().find(|(i, _)| *i == id) {
        return Some(*s);
    }
    // "7.6in Foldable", "8\" Fold-out", "3.7 FWVGA slider": a leading number in the id or the name
    [id, name].iter().find_map(|s| {
        let first = s.split_whitespace().next()?;
        let num = first.trim_end_matches("in").trim_end_matches('"');
        num.parse::<f32>().ok().filter(|v| *v > 0.5 && *v < 100.0)
    })
}

fn screen(id: &str, name: &str) -> String {
    screen_inches(id, name).map(|s| format!("{s}\"")).unwrap_or_default()
}

/// "pixel_7_pro" → "Pixel 7 Pro" (the cached profile's name when known).
pub fn device_name(id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    if let Some((_, v)) = DEVICES.lock().as_ref() {
        if let Some(d) = v.iter().find(|d| d.id == id) {
            return d.name.clone();
        }
    }
    id.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------- changes ----------

fn check_hw(hw: &AvdHw) -> R<()> {
    if !(256..=65536).contains(&hw.ram_mb) {
        return Err("RAM: 256 MB to 64 GB.".into());
    }
    if !(512..=1024 * 1024).contains(&hw.storage_mb) {
        return Err("Internal storage: 512 MB to 1 TB.".into());
    }
    if hw.sdcard_mb != 0 && !(10..=1024 * 1024).contains(&hw.sdcard_mb) {
        return Err("SD card: none (0), or 10 MB to 1 TB.".into());
    }
    if !GPU_MODES.contains(&hw.gpu.as_str()) {
        return Err(format!("GPU mode: one of {}.", GPU_MODES.join(", ")));
    }
    Ok(())
}

fn check_device_id(id: &str) -> R<()> {
    if (1..=80).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || "._ ()-".contains(c)) {
        Ok(())
    } else {
        Err(format!("Not a valid device profile: \"{id}\"."))
    }
}

/// The config.ini keys of the hardware settings (the SD card size only where it is made).
fn hw_keys(hw: &AvdHw, with_sdcard: bool) -> Vec<(&'static str, String)> {
    let mut v = vec![
        ("hw.ramSize", format!("{}M", hw.ram_mb)),
        ("disk.dataPartition.size", format!("{}M", hw.storage_mb)),
        ("hw.keyboard", yn(hw.keyboard)),
        ("hw.gpu.enabled", yn(hw.gpu != "off")),
        ("hw.gpu.mode", hw.gpu.clone()),
        ("showDeviceFrame", yn(hw.frame)),
    ];
    if with_sdcard {
        v.push(("hw.sdCard", yn(hw.sdcard_mb > 0)));
        if hw.sdcard_mb > 0 {
            v.push(("sdcard.size", format!("{}M", hw.sdcard_mb)));
        }
    }
    v
}

fn refuse_running(name: &str, what: &str) -> R<()> {
    if let Some(pid) = super::emu::avd_pid(name) {
        return Err(format!("{name} is running (PID {pid}): stop it before you {what} it."));
    }
    Ok(())
}

fn exists(sdk: &SdkInfo, name: &str) -> bool {
    sdk.avd_home.join(format!("{name}.ini")).nx_exists() || sdk.avd_home.join(format!("{name}.avd")).nx_exists()
}

/// Creates an AVD with avdmanager (answering "no" to its custom hardware question), then writes the hardware keys.
pub fn create(sdk: &SdkInfo, spec: &AvdSpec) -> R<Avd> {
    check_name(&spec.name)?;
    check_device_id(&spec.device_id)?;
    if !super::valid_pkg(&spec.image_pkg) {
        return Err(format!("Not a valid system image package: \"{}\".", spec.image_pkg));
    }
    check_hw(&spec.hw)?;
    if exists(sdk, &spec.name) {
        return Err(format!("An AVD named {} already exists.", spec.name));
    }
    let am = sdk.tool("avdmanager")?;
    sdk.need_java()?;
    let img_dir = sdk.root.join(spec.image_pkg.replace(';', "/"));
    if !img_dir.nx_is_dir() {
        return Err(format!("The system image {} is not installed: download it first.", spec.image_pkg));
    }
    crate::os::fs::create_dir_all(&sdk.avd_home).map_err(|e| format!("{}: {e}", sdk.avd_home.display()))?;
    let mut a = super::args(&["create", "avd", "-n", &spec.name, "-k", &spec.image_pkg, "-d", &spec.device_id]);
    if spec.hw.sdcard_mb > 0 {
        a.push("-c".into());
        a.push(format!("{}M", spec.hw.sdcard_mb));
    }
    let o = super::run(sdk, am, &a, Some(b"no\n".to_vec()), Duration::from_secs(180))?;
    let dir = resolve_dir(sdk, &spec.name);
    if !o.ok() || dir.is_none() {
        let mut e = o.error("avdmanager create avd");
        if e.contains("\"emulator\" package must be installed") {
            e = format!("avdmanager does not see the emulator as installed (no {}): install it with sdkmanager, e.g. Dependencies › Android emulator.", sdk.root.join("emulator/package.xml").display());
        }
        return Err(e);
    }
    let cfg_path = dir.unwrap().join("config.ini");
    let text = crate::os::fs::read_to_string(&cfg_path).unwrap_or_default();
    let display = if spec.display_name.trim().is_empty() { spec.name.replace('_', " ") } else { spec.display_name.trim().to_string() };
    let mut keys = hw_keys(&spec.hw, true);
    keys.push(("avd.ini.displayname", display));
    keys.push(("AvdId", spec.name.clone()));
    write_atomic(&cfg_path, set_ini_keys(&text, &keys).as_bytes())?;
    get(sdk, &spec.name)
}

/// Changes the hardware settings. A new SD card size makes a new, empty SD card image (mksdcard).
pub fn edit(sdk: &SdkInfo, name: &str, hw: &AvdHw) -> R<Avd> {
    check_name(name)?;
    check_hw(hw)?;
    refuse_running(name, "edit")?;
    let dir = resolve_dir(sdk, name).ok_or_else(|| format!("The folder of {name} is missing."))?;
    let cfg_path = dir.join("config.ini");
    let text = crate::os::fs::read_to_string(&cfg_path).map_err(|e| format!("{}: {e}", cfg_path.display()))?;
    let old = from_config(name, &[], &parse_ini(&text), &sdk.root);
    let sd_changed = old.sdcard_mb != hw.sdcard_mb;
    let keys = hw_keys(hw, sd_changed);
    if sd_changed {
        let img = dir.join("sdcard.img");
        if hw.sdcard_mb > 0 {
            let mk = sdk.tool("mksdcard")?;
            let tmp = dir.join("sdcard.img.nx-new");
            let _ = crate::os::fs::remove_file(&tmp);
            let o = super::run(sdk, mk, &[format!("{}M", hw.sdcard_mb), tmp.to_string_lossy().into_owned()], None, Duration::from_secs(120))?;
            if !o.ok() || !tmp.nx_is_file() {
                let _ = crate::os::fs::remove_file(&tmp);
                return Err(o.error("mksdcard"));
            }
            crate::os::fs::rename(&tmp, &img).map_err(|e| e.to_string())?;
        } else {
            let _ = crate::os::fs::remove_file(&img);
        }
        let _ = crate::os::fs::remove_file(dir.join("sdcard.img.qcow2"));
    }
    write_atomic(&cfg_path, set_ini_keys(&text, &keys).as_bytes())?;
    get(sdk, name)
}

/// Rewrites `<name>.ini` for a folder: path=, and path.rel= when the folder is in the Android user home.
fn ini_for(sdk: &SdkInfo, old_ini: &str, new_dir: &Path, target: &str) -> String {
    let mut keys: Vec<(&str, String)> = vec![("path", new_dir.to_string_lossy().into_owned())];
    if let Some(rel) = sdk.avd_home.parent().and_then(|p| new_dir.strip_prefix(p).ok()) {
        keys.push(("path.rel", rel.to_string_lossy().into_owned()));
    }
    let mut text = old_ini.to_string();
    if text.trim().is_empty() {
        text = format!("avd.ini.encoding=UTF-8\ntarget={target}\n");
    }
    set_ini_keys(&text, &keys)
}

/// The config.ini of a copied or renamed AVD: its id, display name, and no run state.
fn rename_config(dir: &Path, old: &str, new: &str) -> R<()> {
    let cfg_path = dir.join("config.ini");
    let Ok(text) = crate::os::fs::read_to_string(&cfg_path) else { return Ok(()) };
    let kv = parse_ini(&text);
    let mut keys = vec![("AvdId", new.to_string())];
    let disp = ini_get(&kv, "avd.ini.displayname").unwrap_or_default();
    if disp.is_empty() || disp == old || disp == old.replace('_', " ") {
        keys.push(("avd.ini.displayname", new.replace('_', " ")));
    }
    write_atomic(&cfg_path, set_ini_keys(&text, &keys).as_bytes())?;
    // absolute paths of the old name: written again by the emulator at the next start
    let _ = crate::os::fs::remove_file(dir.join("hardware-qemu.ini"));
    Ok(())
}

/// Renames an AVD (as `avdmanager move avd -r`: the folder, the .ini, AvdId and the display name).
pub fn rename(sdk: &SdkInfo, old: &str, new: &str) -> R<Avd> {
    check_name(old)?;
    check_name(new)?;
    if old == new {
        return get(sdk, old);
    }
    refuse_running(old, "rename")?;
    if exists(sdk, new) {
        return Err(format!("An AVD named {new} already exists."));
    }
    let dir = resolve_dir(sdk, old).ok_or_else(|| format!("The folder of {old} is missing."))?;
    let new_dir = dir.parent().unwrap_or(&sdk.avd_home).join(format!("{new}.avd"));
    if new_dir.nx_exists() {
        return Err(format!("{} already exists.", new_dir.display()));
    }
    let old_ini_path = sdk.avd_home.join(format!("{old}.ini"));
    let old_ini = crate::os::fs::read_to_string(&old_ini_path).unwrap_or_default();
    let target = ini_get(&parse_ini(&old_ini), "target").unwrap_or_default().to_string();
    let new_ini_path = sdk.avd_home.join(format!("{new}.ini"));
    write_atomic(&new_ini_path, ini_for(sdk, &old_ini, &new_dir, &target).as_bytes())?;
    if let Err(e) = crate::os::fs::rename(&dir, &new_dir) {
        let _ = crate::os::fs::remove_file(&new_ini_path);
        return Err(format!("{}: {e}", dir.display()));
    }
    let _ = crate::os::fs::remove_file(&old_ini_path);
    rename_config(&new_dir, old, new)?;
    get(sdk, new)
}

/// Copies an AVD under a new name: its definition and user data (sparse), without snapshots and run files.
pub fn duplicate(sdk: &SdkInfo, name: &str, new: &str) -> R<Avd> {
    check_name(name)?;
    check_name(new)?;
    refuse_running(name, "duplicate")?;
    if exists(sdk, new) {
        return Err(format!("An AVD named {new} already exists."));
    }
    let dir = resolve_dir(sdk, name).ok_or_else(|| format!("The folder of {name} is missing."))?;
    let new_dir = sdk.avd_home.join(format!("{new}.avd"));
    if let Err(e) = copy_tree(&dir, &new_dir, true) {
        let _ = crate::os::fs::remove_dir_all(&new_dir);
        return Err(e);
    }
    let old_ini = crate::os::fs::read_to_string(sdk.avd_home.join(format!("{name}.ini"))).unwrap_or_default();
    let target = ini_get(&parse_ini(&old_ini), "target").unwrap_or_default().to_string();
    write_atomic(&sdk.avd_home.join(format!("{new}.ini")), ini_for(sdk, &old_ini, &new_dir, &target).as_bytes())?;
    rename_config(&new_dir, name, new)?;
    get(sdk, new)
}

/// Copies a folder; files sparse (runs of zeros stay holes), symlinks as symlinks. `skip_run` leaves out RUN_FILES
/// and lock files at the top.
fn copy_tree(src: &Path, dst: &Path, skip_run: bool) -> R<()> {
    crate::os::fs::create_dir(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    for e in crate::os::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))?.flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        if skip_run && (RUN_FILES.contains(&fname.as_str()) || fname.ends_with(".lock") || fname.contains(".nx-tmp-")) {
            continue;
        }
        let from = e.path();
        let to = dst.join(&fname);
        let ft = e.file_type().map_err(|e| e.to_string())?;
        if ft.is_symlink() {
            let target = crate::os::fs::read_link(&from).map_err(|e| e.to_string())?;
            crate::os::posix::fs::symlink(target, &to).map_err(|e| e.to_string())?;
        } else if ft.nx_is_dir() {
            copy_tree(&from, &to, false)?;
        } else if ft.nx_is_file() {
            copy_sparse(&from, &to)?;
        }
    }
    Ok(())
}

pub(crate) fn copy_sparse(from: &Path, to: &Path) -> R<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let mut r = crate::os::fs::File::open(from).map_err(|e| err(from, e))?;
    let mut w = crate::os::fs::File::create(to).map_err(|e| err(to, e))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut len = 0u64;
    loop {
        let n = r.read(&mut buf).map_err(|e| err(from, e))?;
        if n == 0 {
            break;
        }
        if buf[..n].iter().all(|b| *b == 0) {
            w.seek(SeekFrom::Current(n as i64)).map_err(|e| err(to, e))?;
        } else {
            w.write_all(&buf[..n]).map_err(|e| err(to, e))?;
        }
        len += n as u64;
    }
    w.set_len(len).map_err(|e| err(to, e))?;
    if let Ok(m) = crate::os::fs::metadata(from) {
        let _ = crate::os::fs::set_permissions(to, m.permissions());
    }
    Ok(())
}

/// Deletes an AVD: its folder (only a folder named *.avd) and its .ini.
pub fn delete(sdk: &SdkInfo, name: &str) -> R<()> {
    check_name(name)?;
    refuse_running(name, "delete")?;
    let ini = sdk.avd_home.join(format!("{name}.ini"));
    let dir = resolve_dir(sdk, name);
    if !ini.nx_exists() && dir.is_none() {
        return Err(format!("There is no AVD named {name}."));
    }
    if let Some(d) = dir {
        if !d.file_name().is_some_and(|f| f.to_string_lossy().ends_with(".avd")) {
            return Err(format!("{} is not an AVD folder (*.avd): not deleted.", d.display()));
        }
        crate::os::fs::remove_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    if ini.nx_exists() {
        crate::os::fs::remove_file(&ini).map_err(|e| format!("{}: {e}", ini.display()))?;
    }
    Ok(())
}

/// Wipes the user data (as the emulator's -wipe-data): userdata, cache, the encryption key and the snapshots.
pub fn wipe(sdk: &SdkInfo, name: &str) -> R<()> {
    check_name(name)?;
    refuse_running(name, "wipe")?;
    let dir = resolve_dir(sdk, name).ok_or_else(|| format!("The folder of {name} is missing."))?;
    for e in crate::os::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        let user = ["userdata-qemu.img", "cache.img", "encryptionkey.img"].iter().any(|p| f == *p || f.starts_with(&format!("{p}.")));
        if user {
            crate::os::fs::remove_file(e.path()).map_err(|er| format!("{f}: {er}"))?;
        } else if f == "snapshots" && e.path().nx_is_dir() {
            crate::os::fs::remove_dir_all(e.path()).map_err(|er| format!("{f}: {er}"))?;
        }
    }
    Ok(())
}

/// The AVDs that use a system image (to warn before it is removed).
pub fn using_image(sdk: &SdkInfo, pkg: &str) -> Vec<String> {
    list(sdk).into_iter().filter(|a| a.image_pkg == pkg).map(|a| a.name).collect()
}
