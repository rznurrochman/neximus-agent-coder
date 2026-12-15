//! Where the Android SDK and its tools are, Java, KVM and the display: what the AVD tab can do on this machine.
//! The places follow the Dependencies menu (src/help/deps/scripts.rs): SDK `$ANDROID_HOME` / `$ANDROID_SDK_ROOT` /
//! ~/Android/Sdk, JDK `$JAVA_HOME` / ~/.local/share/java/current / `java` on PATH.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The environment detection reads: the process's by default, fake folders in tests.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub vars: HashMap<String, String>,
    /// the KVM device (/dev/kvm)
    pub kvm_dev: PathBuf,
    /// the host CPU (std::env::consts::ARCH)
    pub arch: String,
}

impl Env {
    /// The process's environment, with the SDK location chosen in the SDK Manager's settings (pkgs.rs) over
    /// $ANDROID_HOME / $ANDROID_SDK_ROOT.
    pub fn process() -> Env {
        let mut vars: HashMap<String, String> = std::env::vars().collect();
        let chosen = super::pkgs::settings().sdk_path;
        if !chosen.trim().is_empty() {
            vars.insert("ANDROID_HOME".into(), chosen.trim().to_string());
            vars.remove("ANDROID_SDK_ROOT");
        }
        Env { vars, kvm_dev: PathBuf::from("/dev/kvm"), arch: std::env::consts::ARCH.to_string() }
    }

    /// A made-up environment (tests): only these variables.
    pub fn fake(pairs: &[(&str, &str)]) -> Env {
        Env {
            vars: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            kvm_dev: PathBuf::from("/nonexistent/kvm"),
            arch: "x86_64".into(),
        }
    }

    /// A variable when it is set and not empty.
    pub fn var(&self, k: &str) -> Option<String> {
        self.vars.get(k).filter(|v| !v.trim().is_empty()).cloned()
    }

    pub fn home(&self) -> PathBuf {
        self.var("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
    }

    /// A program on PATH.
    pub fn which(&self, prog: &str) -> Option<PathBuf> {
        self.var("PATH")?.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join(prog)).find(|p| is_exec(p))
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Kvm {
    pub present: bool,
    /// read and write for us
    pub access: bool,
    /// what to do when it is not usable ("" when it is)
    pub hint: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct OkFor {
    /// listing AVDs (reads the files: always works)
    pub list: bool,
    /// create/rename/duplicate…: avdmanager and Java
    pub create: bool,
    /// start an emulator: emulator, adb and KVM
    pub run: bool,
    /// list/install/remove system images: sdkmanager and Java
    pub images: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SdkInfo {
    /// the SDK folder chosen (it may not exist: then "sdk" is in `missing`)
    pub root: PathBuf,
    pub root_exists: bool,
    pub sdkmanager: Option<PathBuf>,
    pub avdmanager: Option<PathBuf>,
    pub emulator: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    /// emulator/mksdcard (makes SD card images when an edit changes their size)
    pub mksdcard: Option<PathBuf>,
    pub java_home: Option<PathBuf>,
    pub java: Option<PathBuf>,
    pub kvm: Kvm,
    /// DISPLAY or WAYLAND_DISPLAY is set: an emulator window can open
    pub display: bool,
    /// the system image ABI that runs fast here: x86_64 or arm64-v8a
    pub host_abi: String,
    /// what is missing, in this order: sdk, cmdline-tools, emulator, platform-tools, java, kvm
    pub missing: Vec<&'static str>,
    pub ok_for: OkFor,
    /// one sentence per missing item, for the UI
    pub hints: Vec<String>,
    /// where the AVDs are: $ANDROID_AVD_HOME, else $ANDROID_USER_HOME/avd, else ~/.android/avd
    pub avd_home: PathBuf,
    /// $ANDROID_USER_HOME / $ANDROID_EMULATOR_HOME when set (passed on to the tools)
    pub user_home: Option<PathBuf>,
    pub emulator_home: Option<PathBuf>,
    /// $HOME
    pub home: PathBuf,
    /// $ANDROID_ADB_SERVER_PORT when set (the tests use their own adb server)
    pub adb_port: Option<String>,
    /// $XDG_CACHE_HOME/neximus/avd: the cached `sdkmanager --list`
    pub cache_dir: PathBuf,
    /// $XDG_STATE_HOME/neximus/avd: emulator logs (<name>.log), pidfiles (<name>.pid), sdkmanager.log
    pub state_dir: PathBuf,
}

pub fn is_exec(p: &Path) -> bool {
    use crate::os::posix::fs::PermissionsExt;
    crate::os::fs::metadata(p).map(|m| m.nx_is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// Detects the SDK of this process's environment.
pub fn detect() -> SdkInfo {
    detect_with(&Env::process())
}

/// `cmdline-tools/latest/bin/<tool>`, else the newest `cmdline-tools/<version>/bin/<tool>`, else `tools/bin/<tool>`.
fn cmdline_tool(root: &Path, tool: &str) -> Option<PathBuf> {
    let latest = root.join("cmdline-tools/latest/bin").join(tool);
    if is_exec(&latest) {
        return Some(latest);
    }
    let mut versions: Vec<(Vec<u64>, PathBuf)> = crate::os::fs::read_dir(root.join("cmdline-tools"))
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path().join("bin").join(tool);
                    is_exec(&p).then(|| (version_key(&e.file_name().to_string_lossy()), p))
                })
                .collect()
        })
        .unwrap_or_default();
    versions.sort();
    if let Some((_, p)) = versions.pop() {
        return Some(p);
    }
    let legacy = root.join("tools/bin").join(tool);
    is_exec(&legacy).then_some(legacy)
}

/// "11.0" → [11, 0], "latest-2" → [2] (numbers only: for sorting folders by version).
fn version_key(s: &str) -> Vec<u64> {
    s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect()
}

fn host_abi(arch: &str) -> String {
    match arch {
        "x86_64" => "x86_64",
        "aarch64" => "arm64-v8a",
        "x86" => "x86",
        "arm" => "armeabi-v7a",
        a => a,
    }
    .to_string()
}

fn kvm(dev: &Path) -> Kvm {
    let present = dev.nx_exists();
    let access = present && {
        let c = std::ffi::CString::new(dev.as_os_str().as_encoded_bytes()).unwrap_or_default();
        unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
    };
    let hint = if !present {
        "KVM is not available: turn on virtualization (Intel VT-x / AMD-V) in the BIOS/UEFI and load the kvm module."
    } else if !access {
        "No access to /dev/kvm: join the kvm group (sudo usermod -aG kvm $USER), then log out and in."
    } else {
        ""
    };
    Kvm { present, access, hint: hint.into() }
}

/// Detects the SDK, Java, KVM and the display from `env`.
pub fn detect_with(env: &Env) -> SdkInfo {
    let home = env.home();
    let root = env.var("ANDROID_HOME").or_else(|| env.var("ANDROID_SDK_ROOT")).map(PathBuf::from).unwrap_or_else(|| home.join("Android/Sdk"));
    let root_exists = root.nx_is_dir();
    let exec = |p: PathBuf| is_exec(&p).then_some(p);
    let sdkmanager = cmdline_tool(&root, "sdkmanager");
    let avdmanager = cmdline_tool(&root, "avdmanager");
    let emulator = exec(root.join("emulator/emulator"));
    let mksdcard = exec(root.join("emulator/mksdcard"));
    // adb of the SDK, else a system one (android-tools)
    let adb = exec(root.join("platform-tools/adb")).or_else(|| env.which("adb"));
    let java_of = |h: &Path| exec(h.join("bin/java"));
    let (java_home, java) = if let Some((h, j)) = env.var("JAVA_HOME").map(PathBuf::from).and_then(|h| java_of(&h).map(|j| (h, j))) {
        (Some(h), Some(j))
    } else if let Some(j) = java_of(&home.join(".local/share/java/current")) {
        (Some(home.join(".local/share/java/current")), Some(j))
    } else if let Some(j) = env.which("java") {
        // /usr/bin/java → /usr/lib/jvm/<jdk>/bin/java: its JDK folder
        let real = crate::os::fs::canonicalize(&j).unwrap_or_else(|_| j.clone());
        let h = real.parent().and_then(|b| b.parent()).map(Path::to_path_buf).filter(|h| java_of(h).is_some());
        (h, Some(j))
    } else {
        (None, None)
    };
    let kvm = kvm(&env.kvm_dev);
    let display = env.var("DISPLAY").is_some() || env.var("WAYLAND_DISPLAY").is_some();
    let user_home = env.var("ANDROID_USER_HOME").map(PathBuf::from);
    let avd_home = env
        .var("ANDROID_AVD_HOME")
        .map(PathBuf::from)
        .or_else(|| user_home.as_ref().map(|u| u.join("avd")))
        .or_else(|| env.var("ANDROID_SDK_HOME").map(|s| PathBuf::from(s).join(".android/avd")))
        .unwrap_or_else(|| home.join(".android/avd"));
    let xdg = |var: &str, dflt: &str| env.var(var).map(PathBuf::from).unwrap_or_else(|| home.join(dflt)).join("neximus/avd");

    let mut missing = Vec::new();
    let mut hints = Vec::new();
    if !root_exists {
        missing.push("sdk");
        hints.push(format!("The Android SDK was not found in {} (set ANDROID_HOME, or install it from Dependencies).", root.display()));
    }
    if sdkmanager.is_none() || avdmanager.is_none() {
        missing.push("cmdline-tools");
        hints.push("The Android command-line tools (sdkmanager, avdmanager) are missing.".into());
    }
    if emulator.is_none() {
        missing.push("emulator");
        hints.push("The Android emulator is not installed.".into());
    }
    if adb.is_none() {
        missing.push("platform-tools");
        hints.push("adb (platform-tools) is not installed.".into());
    }
    if java.is_none() {
        missing.push("java");
        hints.push("Java was not found (JAVA_HOME, ~/.local/share/java/current or java on PATH): sdkmanager and avdmanager need it.".into());
    }
    if !kvm.access {
        missing.push("kvm");
        hints.push(kvm.hint.clone());
    }
    let ok_for = OkFor {
        list: true,
        create: avdmanager.is_some() && java.is_some(),
        run: emulator.is_some() && adb.is_some() && kvm.access,
        images: sdkmanager.is_some() && java.is_some(),
    };
    SdkInfo {
        root,
        root_exists,
        sdkmanager,
        avdmanager,
        emulator,
        adb,
        mksdcard,
        java_home,
        java,
        kvm,
        display,
        host_abi: host_abi(&env.arch),
        missing,
        ok_for,
        hints,
        avd_home,
        user_home,
        emulator_home: env.var("ANDROID_EMULATOR_HOME").map(PathBuf::from),
        adb_port: env.var("ANDROID_ADB_SERVER_PORT"),
        cache_dir: xdg("XDG_CACHE_HOME", ".cache"),
        state_dir: xdg("XDG_STATE_HOME", ".local/state"),
        home,
    }
}

/// The environment every SDK tool gets: Java, the SDK, the AVD folder we list (so avdmanager and the emulator use
/// exactly that one), the Android user/emulator homes and the adb server port when they are set.
pub fn tool_env(sdk: &SdkInfo) -> Vec<(String, String)> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut v = vec![
        ("HOME".to_string(), s(&sdk.home)),
        ("ANDROID_HOME".to_string(), s(&sdk.root)),
        ("ANDROID_SDK_ROOT".to_string(), s(&sdk.root)),
        ("ANDROID_AVD_HOME".to_string(), s(&sdk.avd_home)),
    ];
    if let Some(j) = &sdk.java_home {
        v.push(("JAVA_HOME".into(), s(j)));
    }
    if let Some(u) = &sdk.user_home {
        v.push(("ANDROID_USER_HOME".into(), s(u)));
    }
    if let Some(e) = &sdk.emulator_home {
        v.push(("ANDROID_EMULATOR_HOME".into(), s(e)));
    }
    if let Some(p) = &sdk.adb_port {
        v.push(("ANDROID_ADB_SERVER_PORT".into(), p.clone()));
    }
    v
}

impl SdkInfo {
    pub(crate) fn tool(&self, which: &str) -> super::R<&Path> {
        let (p, what) = match which {
            "sdkmanager" => (&self.sdkmanager, "sdkmanager (Android command-line tools)"),
            "avdmanager" => (&self.avdmanager, "avdmanager (Android command-line tools)"),
            "emulator" => (&self.emulator, "The Android emulator"),
            "adb" => (&self.adb, "adb (platform-tools)"),
            "mksdcard" => (&self.mksdcard, "mksdcard (Android emulator)"),
            _ => (&None, "tool"),
        };
        p.as_deref().ok_or_else(|| format!("{what} is not installed."))
    }

    pub(crate) fn need_java(&self) -> super::R<()> {
        if self.java.is_some() {
            Ok(())
        } else {
            Err("Java was not found: install a JDK (Dependencies › Java) first.".into())
        }
    }

    /// The AVD folder for a name: from `<avd_home>/<name>.ini` when it says where, else `<avd_home>/<name>.avd`.
    pub fn avd_dir(&self, name: &str) -> PathBuf {
        super::avds::resolve_dir(self, name).unwrap_or_else(|| self.avd_home.join(format!("{name}.avd")))
    }
}
