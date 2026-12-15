//! The emulator: started detached (its own session, a log per AVD), the running emulators and devices adb sees with
//! their AVD and boot state, and a clean stop (`adb emu kill`, then the PID).
use crate::os::posix::libc;
use super::{args, check_name, check_serial, run, SdkInfo, R};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Emulator,
    Device,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Running {
    /// emulator-5554, R58M123ABC, 192.168.1.5:5555
    pub serial: String,
    /// the AVD of an emulator
    pub avd: Option<String>,
    pub kind: Kind,
    /// adb's state: device | offline | unauthorized | no permissions… ; "starting" = our emulator before adb sees it
    pub state: String,
    /// the model adb reports ("sdk gphone64 x86 64", "Pixel 7")
    pub model: String,
    /// sys.boot_completed = 1
    pub booted: bool,
    pub pid: Option<u32>,
    /// the console port of an emulator
    pub port: Option<u16>,
    /// started by Neximus without a window (None when not started by Neximus)
    pub headless: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StartOpts {
    /// cold boot: -no-snapshot-load
    pub cold: bool,
    /// -wipe-data
    pub wipe: bool,
    /// "" = the AVD's setting; auto | host | swiftshader_indirect | angle_indirect | guest | off
    pub gpu: String,
    /// -no-window -no-audio
    pub headless: bool,
    /// -no-boot-anim
    pub no_boot_anim: bool,
    /// an even console port 5554–5682; None = the first free one
    pub port: Option<u16>,
}

pub fn log_path(sdk: &SdkInfo, name: &str) -> PathBuf {
    sdk.state_dir.join(format!("{name}.log"))
}

fn pid_path(sdk: &SdkInfo, name: &str) -> PathBuf {
    sdk.state_dir.join(format!("{name}.pid"))
}

/// The last `n` lines of the emulator log of an AVD (its last start by Neximus).
pub fn log_tail(sdk: &SdkInfo, name: &str, n: usize) -> String {
    if !super::valid_avd_name(name) {
        return String::new();
    }
    super::tail_file(&log_path(sdk, name), n)
}

/// The AVD an emulator process runs, from its /proc cmdline (NUL-separated): `-avd NAME` or `@NAME`, for a program
/// named emulator* or qemu-system* (argv[0], or argv[1] after an interpreter).
pub fn avd_of_cmdline(raw: &[u8]) -> Option<String> {
    let argv: Vec<String> = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let prog_ok = argv.iter().take(2).any(|a| {
        let b = base(a);
        b.starts_with("emulator") || b.starts_with("qemu-system")
    });
    if !prog_ok {
        return None;
    }
    for (i, a) in argv.iter().enumerate().skip(1) {
        if a == "-avd" {
            return argv.get(i + 1).filter(|n| super::valid_avd_name(n)).cloned();
        }
        if let Some(n) = a.strip_prefix('@') {
            if super::valid_avd_name(n) {
                return Some(n.to_string());
            }
        }
    }
    None
}

/// Our user's emulator processes: AVD name → PID (the qemu process when the launcher waits for it).
pub fn emulator_pids() -> HashMap<String, u32> {
    let mut out: HashMap<String, (u32, bool)> = HashMap::new();
    for (pid, raw) in crate::os::own_processes() {
        let Some(name) = avd_of_cmdline(&raw) else { continue };
        let is_qemu = raw.split(|b| *b == 0).next().is_some_and(|a| String::from_utf8_lossy(a).contains("qemu"));
        match out.get(&name) {
            Some((_, true)) => {}
            Some((_, false)) if !is_qemu => {}
            _ => {
                out.insert(name, (pid, is_qemu));
            }
        }
    }
    out.into_iter().map(|(k, (p, _))| (k, p)).collect()
}

/// All our processes that run this AVD (launcher and qemu).
fn pids_of(name: &str) -> Vec<u32> {
    crate::os::own_processes()
        .into_iter()
        .filter_map(|(pid, raw)| {
            (avd_of_cmdline(&raw).as_deref() == Some(name) && super::pid_alive(pid)).then_some(pid)
        })
        .collect()
}

/// The PID of the emulator running an AVD, if any.
pub fn avd_pid(name: &str) -> Option<u32> {
    emulator_pids().get(name).copied().filter(|p| super::pid_alive(*p))
}

/// The emulator's command line (after the program).
pub fn start_args(sdk: &SdkInfo, name: &str, o: &StartOpts, port: u16) -> R<Vec<String>> {
    check_name(name)?;
    let mut a = args(&["-avd", name, "-port", &port.to_string()]);
    let mut gpu = o.gpu.trim().to_string();
    if !gpu.is_empty() && !super::avds::GPU_MODES.contains(&gpu.as_str()) {
        return Err(format!("GPU mode: one of {}.", super::avds::GPU_MODES.join(", ")));
    }
    // no display (a server): the host GPU has nothing to draw with
    if o.headless && !sdk.display && (gpu == "auto" || gpu == "host") {
        gpu = "swiftshader_indirect".into();
    }
    if !gpu.is_empty() {
        a.push("-gpu".into());
        a.push(gpu);
    }
    if o.cold {
        a.push("-no-snapshot-load".into());
    }
    if o.wipe {
        a.push("-wipe-data".into());
    }
    if o.headless {
        a.push("-no-window".into());
        a.push("-no-audio".into());
    }
    if o.no_boot_anim {
        a.push("-no-boot-anim".into());
    }
    Ok(a)
}

fn port_free(p: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() && std::net::TcpListener::bind(("127.0.0.1", p + 1)).is_ok()
}

/// The first even console port 5554–5682 whose port and port+1 are free and that no emulator adb knows uses.
pub fn free_port(taken: &[u16]) -> Option<u16> {
    (5554..=5682).step_by(2).find(|p| !taken.contains(p) && port_free(*p))
}

/// Starts the emulator of an AVD, detached from Neximus (own session; output to `<state_dir>/<name>.log`).
/// Returns when the process runs (it fails fast on a bad AVD); `running()` / `wait_boot` follow the boot.
pub fn start(sdk: &SdkInfo, name: &str, o: &StartOpts) -> R<Running> {
    use crate::os::process::CommandExt;
    use crate::os::process::{Command, Stdio};
    let avd = super::avds::get(sdk, name)?;
    if let Some(b) = &avd.broken {
        return Err(b.clone());
    }
    if let Some(pid) = avd_pid(name) {
        return Err(format!("{name} is already running (PID {pid})."));
    }
    let emu = sdk.tool("emulator")?;
    if !sdk.kvm.access {
        return Err(sdk.kvm.hint.clone());
    }
    if !o.headless && !sdk.display {
        return Err("There is no display here (no DISPLAY / WAYLAND_DISPLAY): start it headless.".into());
    }
    let port = match o.port {
        Some(p) => {
            if !(5554..=5682).contains(&p) || p % 2 != 0 {
                return Err("The console port is an even number from 5554 to 5682.".into());
            }
            if !port_free(p) {
                return Err(format!("Port {p} or {} is in use.", p + 1));
            }
            p
        }
        None => {
            let taken: Vec<u16> = adb_devices(sdk).iter().filter_map(|(s, _, _)| s.strip_prefix("emulator-").and_then(|p| p.parse().ok())).collect();
            free_port(&taken).ok_or("No free emulator port (5554–5682).")?
        }
    };
    let a = start_args(sdk, name, o, port)?;
    crate::os::fs::create_dir_all(&sdk.state_dir).map_err(|e| format!("{}: {e}", sdk.state_dir.display()))?;
    let log = log_path(sdk, name);
    let mut f = crate::os::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    {
        use std::io::Write;
        let _ = writeln!(f, "# {} {}", emu.display(), super::super::sh_join(&a));
    }
    let f2 = f.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(emu);
    cmd.args(&a).envs(super::sdk::tool_env(sdk)).stdin(Stdio::null()).stdout(f).stderr(f2);
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", emu.display()))?;
    let pid = child.id();
    let _ = crate::os::fs::write(pid_path(sdk, name), format!("{pid} {port} {}\n", o.headless as u8));
    // a bad AVD, a missing library…: the emulator ends at once
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        if let Ok(Some(st)) = child.try_wait() {
            let _ = crate::os::fs::remove_file(pid_path(sdk, name));
            return Err(format!("The emulator ended at once ({st}): {}", super::tail_file(&log, 6).replace('\n', " | ")));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // reaped in the background so it does not stay a zombie while Neximus runs
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Running {
        serial: format!("emulator-{port}"),
        avd: Some(name.to_string()),
        kind: Kind::Emulator,
        state: "starting".into(),
        model: String::new(),
        booted: false,
        pid: Some(pid),
        port: Some(port),
        headless: Some(o.headless),
    })
}

/// Parses `adb devices -l`: (serial, state, properties such as model/product/device/usb/transport_id).
pub fn parse_devices_l(text: &str) -> Vec<(String, String, HashMap<String, String>)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('*') || l.starts_with("List of devices") || l.starts_with("adb ") {
            continue;
        }
        let mut words = l.split_whitespace();
        let Some(serial) = words.next() else { continue };
        if !super::valid_serial(serial) {
            continue;
        }
        let rest: Vec<&str> = words.collect();
        // the state may be several words ("no permissions (…)"): everything before the first key:value
        let is_prop = |w: &str| w.split_once(':').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
        let split = rest.iter().position(|w| is_prop(w)).unwrap_or(rest.len());
        let state: Vec<&str> = rest[..split].to_vec();
        let props: HashMap<String, String> = rest[split..].iter().filter_map(|w| w.split_once(':')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        if state.is_empty() {
            continue;
        }
        out.push((serial.to_string(), state.join(" "), props));
    }
    out
}

fn adb_devices(sdk: &SdkInfo) -> Vec<(String, String, HashMap<String, String>)> {
    let Ok(adb) = sdk.tool("adb") else { return Vec::new() };
    match run(sdk, adb, &args(&["devices", "-l"]), None, Duration::from_secs(15)) {
        Ok(o) if o.ok() => parse_devices_l(&o.text()),
        _ => Vec::new(),
    }
}

/// The AVD name an emulator console reports (`adb -s X emu avd name`).
pub fn emu_avd_name(sdk: &SdkInfo, serial: &str) -> Option<String> {
    let adb = sdk.tool("adb").ok()?;
    let o = run(sdk, adb, &args(&["-s", serial, "emu", "avd", "name"]), None, Duration::from_secs(5)).ok()?;
    o.text().lines().map(str::trim).find(|l| !l.is_empty() && *l != "OK" && super::valid_avd_name(l)).map(str::to_string)
}

/// sys.boot_completed = 1.
pub fn is_booted(sdk: &SdkInfo, serial: &str) -> bool {
    let Ok(adb) = sdk.tool("adb") else { return false };
    run(sdk, adb, &args(&["-s", serial, "shell", "getprop", "sys.boot_completed"]), None, Duration::from_secs(5)).map(|o| o.text().trim() == "1").unwrap_or(false)
}

/// Our pidfiles: AVD name → (pid, port, headless).
fn pidfiles(sdk: &SdkInfo) -> HashMap<String, (u32, u16, bool)> {
    let mut m = HashMap::new();
    let Ok(rd) = crate::os::fs::read_dir(&sdk.state_dir) else { return m };
    for e in rd.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        let Some(name) = f.strip_suffix(".pid") else { continue };
        let text = crate::os::fs::read_to_string(e.path()).unwrap_or_default();
        let w: Vec<&str> = text.split_whitespace().collect();
        let (Some(pid), Some(port)) = (w.first().and_then(|s| s.parse().ok()), w.get(1).and_then(|s| s.parse().ok())) else { continue };
        if super::pid_alive(pid) {
            m.insert(name.to_string(), (pid, port, w.get(2) == Some(&"1")));
        } else {
            let _ = crate::os::fs::remove_file(e.path());
        }
    }
    m
}

/// The emulators and devices adb sees (with each emulator's AVD and boot state), and our emulators adb does not see
/// yet (state "starting").
pub fn running(sdk: &SdkInfo) -> Vec<Running> {
    let pids = emulator_pids();
    let ours = pidfiles(sdk);
    let mut out: Vec<Running> = Vec::new();
    for (serial, state, props) in adb_devices(sdk) {
        let model = props.get("model").map(|m| m.replace('_', " ")).unwrap_or_default();
        let port = serial.strip_prefix("emulator-").and_then(|p| p.parse::<u16>().ok());
        let kind = if port.is_some() { Kind::Emulator } else { Kind::Device };
        // the adb server keeps a stopped emulator as "offline" for a while: gone when its console port is closed
        if let (Some(p), true) = (port, state != "device") {
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], p));
            if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err() {
                continue;
            }
        }
        let mut avd = None;
        if kind == Kind::Emulator {
            avd = emu_avd_name(sdk, &serial).or_else(|| ours.iter().find(|(_, v)| Some(v.1) == port).map(|(k, _)| k.clone()));
        }
        let booted = state == "device" && is_booted(sdk, &serial);
        let pid = avd.as_ref().and_then(|a| pids.get(a).copied());
        let headless = avd.as_ref().and_then(|a| ours.get(a)).map(|v| v.2);
        out.push(Running { serial, avd, kind, state, model, booted, pid, port, headless });
    }
    for (name, (pid, port, headless)) in &ours {
        if !out.iter().any(|r| r.avd.as_deref() == Some(name) || r.port == Some(*port)) {
            out.push(Running {
                serial: format!("emulator-{port}"),
                avd: Some(name.clone()),
                kind: Kind::Emulator,
                state: "starting".into(),
                model: String::new(),
                booted: false,
                pid: pids.get(name).copied().or(Some(*pid)),
                port: Some(*port),
                headless: Some(*headless),
            });
        }
    }
    out.sort_by(|a, b| (a.kind == Kind::Device).cmp(&(b.kind == Kind::Device)).then_with(|| a.serial.cmp(&b.serial)));
    out
}

/// Waits until the device has booted (sys.boot_completed = 1), at most `timeout`; `cancel` stops waiting.
pub fn wait_boot(sdk: &SdkInfo, serial: &str, timeout: Duration, cancel: &AtomicBool) -> R<()> {
    check_serial(serial)?;
    let until = Instant::now() + timeout;
    loop {
        if is_booted(sdk, serial) {
            return Ok(());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        if Instant::now() > until {
            return Err(format!("{serial} did not finish booting in {} s.", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Stops an emulator: `adb -s X emu kill`, then after 30 s (it saves its quick-boot snapshot first) SIGTERM (and
/// SIGKILL 5 s later) to the processes that run its AVD. Physical devices are not stopped.
pub fn stop(sdk: &SdkInfo, serial: &str) -> R<()> {
    check_serial(serial)?;
    let Some(port) = serial.strip_prefix("emulator-").and_then(|p| p.parse::<u16>().ok()) else {
        return Err(format!("{serial} is not an emulator."));
    };
    let ours = pidfiles(sdk);
    let avd = emu_avd_name(sdk, serial).or_else(|| ours.iter().find(|(_, v)| v.1 == port).map(|(k, _)| k.clone()));
    let pids: Vec<u32> = match &avd {
        Some(a) => {
            let mut p = pids_of(a);
            if p.is_empty() {
                p.extend(ours.get(a).map(|v| v.0));
            }
            p
        }
        None => Vec::new(),
    };
    if let Ok(adb) = sdk.tool("adb") {
        let _ = run(sdk, adb, &args(&["-s", serial, "emu", "kill"]), None, Duration::from_secs(10));
    }
    let gone = |pids: &[u32]| {
        if pids.is_empty() {
            !adb_devices(sdk).iter().any(|(s, _, _)| s == serial)
        } else {
            pids.iter().all(|p| !super::pid_alive(*p))
        }
    };
    let wait = |secs: u64| {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            if gone(&pids) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        gone(&pids)
    };
    if !wait(30) {
        for p in &pids {
            unsafe { crate::os::kill(*p as i32, libc::SIGTERM) };
        }
        if !wait(5) {
            for p in &pids {
                unsafe { crate::os::kill(*p as i32, libc::SIGKILL) };
            }
            wait(3);
        }
    }
    if let Some(a) = &avd {
        let _ = crate::os::fs::remove_file(pid_path(sdk, a));
    }
    if !gone(&pids) {
        return Err(format!("{serial} did not stop."));
    }
    Ok(())
}
