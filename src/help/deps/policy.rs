//! Whether a found version meets the policy (the LTS when there is one, otherwise a supported release), without the
//! network: the release calendars are regular, so today's LTS is estimated from the date. Estimates lean low (a
//! release counts from the month after its usual date) so that a current install is never called old.
//! Also the checks of their own: the Android SDK, the emulator, Flutter and .NET.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{ok, run, version_line, State, Status};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A found version that is older than the policy: `code` is "older-lts", "unsupported", "eol" or "sts-missing";
/// `want` the version the policy asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub code: &'static str,
    pub want: String,
}

impl Policy {
    /// The note for the UI: English, Indonesian.
    pub fn text(&self) -> [String; 2] {
        let w = &self.want;
        match self.code {
            "older-lts" => [format!("older than the LTS ({w})"), format!("lebih lama dari LTS ({w})")],
            "unsupported" => [format!("older than the supported releases ({w} or newer)"), format!("lebih lama dari rilis yang masih didukung ({w} ke atas)")],
            "eol" => [format!("past its end of life (use {w} or newer)"), format!("sudah melewati akhir masa dukungan (pakai {w} atau lebih baru)")],
            "sts-missing" => [format!("the latest STS ({w}) is not installed"), format!("STS terbaru ({w}) belum terpasang")],
            _ => [w.clone(), w.clone()],
        }
    }
}

/// (year, month) of today, UTC.
pub fn today() -> (i64, i64) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (y, m, _) = civil(secs.div_euclid(86_400));
    (y, m)
}

/// Days since 1970-01-01 → (year, month, day) (Howard Hinnant's algorithm).
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The year whose release has happened by (y, m), for a release in month `month` (counted from the month after).
fn by(y: i64, m: i64, month: i64) -> i64 {
    if m > month {
        y
    } else {
        y - 1
    }
}

/// Node.js: even majors became LTS each October (22 in 2024, 26 in 2026); from 2027 one major a year turns LTS in
/// October (27 in 2027), the lower of the two schedules.
pub fn node_lts(y: i64, m: i64) -> i64 {
    let e = by(y, m, 10);
    if e <= 2026 {
        (e - 2013) * 2
    } else {
        e - 2000
    }
}

/// Java: an LTS every two years in September (21 in 2023, 25 in 2025).
pub fn java_lts(y: i64, m: i64) -> i64 {
    let e = by(y, m, 9).max(2023);
    21 + 4 * ((e - 2023) / 2)
}

/// .NET: a major each November, the even ones LTS (10 in 2025); returns (LTS, newest).
pub fn dotnet_majors(y: i64, m: i64) -> (i64, i64) {
    let e = by(y, m, 11).max(2023);
    (8 + 2 * ((e - 2023) / 2), e - 2015)
}

/// Go: a minor each February and August (1.26 in February 2026); the two newest are supported.
pub fn go_latest(y: i64, m: i64) -> i64 {
    22 + 2 * (y - 2024) + i64::from(m > 2) + i64::from(m > 8) - 1
}

/// Python: each 3.x reaches its end of life in October five years on (3.10 in 2026): the oldest supported minor.
pub fn python_floor(y: i64, m: i64) -> i64 {
    by(y, m, 10) - 2015
}

/// PHP 8: each minor's security support ends on 31 December, four years after its release (8.1 at the end of
/// 2025): the oldest supported minor.
pub fn php_floor(y: i64) -> i64 {
    y - 2024
}

/// The numbers of a version text ("v22.11.0" → [22, 11, 0]), from the first digit on.
pub fn numbers(s: &str) -> Vec<i64> {
    let start = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
    s[start..].split(|c: char| !c.is_ascii_digit()).take_while(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect()
}

/// The policy note of an item's version output, at (y, m); None when it meets the policy or is not known.
pub fn policy_at(key: &str, version: &str, y: i64, m: i64) -> Option<Policy> {
    let p = |code: &'static str, want: String| Some(Policy { code, want });
    match key {
        "node" => {
            let major = *numbers(version).first()?;
            let lts = node_lts(y, m);
            (major < lts).then_some(())?;
            p("older-lts", format!("v{lts}"))
        }
        "java" => {
            let n = numbers(version);
            let major = if n.first() == Some(&1) { *n.get(1)? } else { *n.first()? };
            let lts = java_lts(y, m);
            (major < lts).then_some(())?;
            p("older-lts", lts.to_string())
        }
        "go" => {
            let i = version.find("go1.")?;
            let minor = *numbers(&version[i + 4..]).first()?;
            let want = go_latest(y, m) - 1;
            (minor < want).then_some(())?;
            p("unsupported", format!("1.{want}"))
        }
        "python" => {
            let n = numbers(version);
            let (major, minor) = (*n.first()?, *n.get(1)?);
            let floor = python_floor(y, m);
            (major == 3 && minor < floor).then_some(())?;
            p("eol", format!("3.{floor}"))
        }
        "php" => {
            let n = numbers(version);
            let (major, minor) = (*n.first()?, *n.get(1)?);
            let floor = php_floor(y);
            (major < 8 || (major == 8 && minor < floor)).then_some(())?;
            p("eol", format!("8.{floor}"))
        }
        _ => None,
    }
}

/// The policy note of an item's version output, today.
pub fn policy(key: &str, version: &str) -> Option<Policy> {
    let (y, m) = today();
    policy_at(key, version, y, m)
}

// ---------- checks of their own ----------

fn home() -> PathBuf {
    crate::store::home()
}

/// $ANDROID_HOME, $ANDROID_SDK_ROOT or ~/Android/Sdk.
pub fn android_home() -> PathBuf {
    // the location chosen in the Android SDK Manager first
    let chosen = crate::views::vms::vmcore::avd::pkgs::settings().sdk_path;
    if !chosen.trim().is_empty() {
        return PathBuf::from(chosen.trim());
    }
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).map(PathBuf::from).unwrap_or_else(|| home().join("Android/Sdk"))
}

/// The newest name of a folder's entries that start with `prefix` (natural order of the numbers).
fn newest(dir: &Path, prefix: &str) -> Option<String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(dir).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(prefix)).collect();
    v.sort_by_key(|n| numbers(n));
    v.pop()
}

fn missing_note(note: &str) -> Status {
    Status { state: State::Missing, version: String::new(), note: note.to_string(), policy: None }
}

pub fn check_android_sdk(_: &HashMap<String, String>) -> Status {
    let sdk = android_home();
    // (sdkmanager, or the Android CLI that replaces it in later command-line tools)
    let bin = sdk.join("cmdline-tools/latest/bin");
    if !bin.join("sdkmanager").nx_is_file() && !bin.join("android").nx_is_file() {
        return missing_note("");
    }
    if !sdk.join("platform-tools/adb").nx_is_file() {
        return missing_note("incomplete");
    }
    let mut parts = Vec::new();
    if let Some(p) = newest(&sdk.join("platforms"), "android-") {
        parts.push(p);
    }
    if let Some(b) = newest(&sdk.join("build-tools"), "") {
        parts.push(format!("build-tools {b}"));
    }
    if let Some(n) = newest(&sdk.join("ndk"), "") {
        parts.push(format!("NDK {n}"));
    }
    ok(parts.join(" · "), sdk.to_string_lossy().into_owned())
}

/// The AVDs of ~/.android/avd (or $ANDROID_AVD_HOME).
fn avds() -> Vec<String> {
    let dir = std::env::var("ANDROID_AVD_HOME").ok().filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".android/avd"));
    let mut v: Vec<String> = crate::os::fs::read_dir(dir).map(|rd| rd.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".ini").map(String::from)).collect()).unwrap_or_default();
    v.sort();
    v
}

pub fn check_android_emulator(_: &HashMap<String, String>) -> Status {
    let emu = android_home().join("emulator/emulator");
    if !emu.nx_is_file() {
        return missing_note("");
    }
    let a = avds();
    if a.is_empty() {
        return missing_note("noavd");
    }
    ok(a.join(", "), emu.to_string_lossy().into_owned())
}

pub fn check_flutter(paths: &HashMap<String, String>) -> Status {
    let bin = paths.get("flutter").cloned().or_else(|| crate::agents::which("flutter")).or_else(|| {
        let f = home().join(".local/share/flutter/bin/flutter");
        f.nx_is_file().then(|| f.to_string_lossy().into_owned())
    });
    let Some(bin) = bin else { return missing_note("") };
    // the version without running flutter (its first run downloads the Dart SDK)
    let root = Path::new(&bin).parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let json = crate::os::fs::read_to_string(root.join("bin/cache/flutter.version.json")).unwrap_or_default();
    let re = regex::Regex::new(r#""(?:flutterVersion|frameworkVersion)"\s*:\s*"([^"]+)""#).unwrap();
    let version = re.captures(&json).map(|c| c[1].to_string()).or_else(|| crate::os::fs::read_to_string(root.join("version")).ok().map(|s| s.trim().to_string())).unwrap_or_default();
    ok(if version.is_empty() { String::new() } else { format!("Flutter {version}") }, bin)
}

pub fn check_dotnet(paths: &HashMap<String, String>) -> Status {
    let bin = paths.get("dotnet").cloned().or_else(|| crate::agents::which("dotnet")).or_else(|| {
        let f = home().join(".dotnet/dotnet");
        f.nx_is_file().then(|| f.to_string_lossy().into_owned())
    });
    let Some(bin) = bin else { return missing_note("") };
    let out = run(&bin, &["--list-sdks"], 8).unwrap_or_default();
    let sdks: Vec<String> = out.lines().filter_map(|l| l.split_whitespace().next()).filter(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit())).map(String::from).collect();
    if sdks.is_empty() {
        let mut s = missing_note("nosdk");
        s.version = version_line(&out);
        return s;
    }
    let majors: Vec<i64> = sdks.iter().filter_map(|v| numbers(v).first().copied()).collect();
    let mut s = ok(sdks.join(", "), bin);
    s.policy = dotnet_policy(&majors, today());
    s
}

/// The .NET note: no SDK of the LTS (or newer), or the newest release is an STS that is missing.
pub fn dotnet_policy(majors: &[i64], (y, m): (i64, i64)) -> Option<Policy> {
    let (lts, newest) = dotnet_majors(y, m);
    let top = majors.iter().copied().max()?;
    if top < lts {
        return Some(Policy { code: "older-lts", want: format!(".NET {lts}") });
    }
    if newest > lts && !majors.contains(&newest) {
        return Some(Policy { code: "sts-missing", want: format!(".NET {newest}") });
    }
    None
}

/// The Windows .exe builds (scripts::wine_pyinstaller): Python for Windows and PyInstaller in the build prefix
/// ($BUILD_PREFIX or ~/.wine-build), and the build-exe command. Read from the files: starting Wine takes seconds.
pub fn check_wine_build(paths: &HashMap<String, String>) -> Status {
    let prefix = std::env::var("BUILD_PREFIX").ok().filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".wine-build"));
    let py = std::env::var("PY_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| super::scripts::WINE_PYTHON.to_string());
    let short: String = py.split('.').take(2).collect();
    let user = std::env::var("USER").ok().filter(|v| !v.is_empty()).or_else(|| home().file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    let dir = prefix.join(format!("drive_c/users/{user}/AppData/Local/Programs/Python/Python{short}"));
    if !dir.join("python.exe").nx_is_file() {
        return missing_note("");
    }
    let pyinstaller = crate::os::fs::read_dir(dir.join("Lib/site-packages")).ok().and_then(|rd| {
        rd.flatten().find_map(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.strip_prefix("pyinstaller-").and_then(|v| v.strip_suffix(".dist-info")).map(String::from)
        })
    });
    let exe = paths.get("build-exe").cloned().or_else(|| crate::agents::which("build-exe")).or_else(|| {
        let f = home().join(".local/bin/build-exe");
        f.nx_is_file().then(|| f.to_string_lossy().into_owned())
    });
    match (pyinstaller, exe) {
        (Some(v), Some(exe)) => ok(format!("PyInstaller {v} · Python {py} (Windows)"), exe),
        _ => missing_note("incomplete-wine"),
    }
}
