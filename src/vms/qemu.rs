//! VMs run by Neximus: QEMU started as a daemon with a pidfile, a QMP socket, a VNC socket and a serial socket in a
//! private run folder ($XDG_RUNTIME_DIR/neximus-vms/<id>/, /tmp/neximus-vms-<uid>/<id>/ on a server), its disks,
//! UEFI variables, TPM state and logs in the VM folder (<data>/vms/<id>/). A restarted Neximus finds a running VM
//! again from its pidfile (the process must still hold the run folder in its command line) and its QMP socket.
use crate::os::posix::libc;
use super::def::VmDef;
use super::host::{Caps, Host};
use super::qmp::Qmp;
use super::{sh_join, sh_quote};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub struct Paths {
    pub dir: String,
    pub run: String,
}

impl Paths {
    pub fn of(host: &Host, id: &str) -> Paths {
        Paths { dir: host.vm_dir(id), run: host.run_dir(id) }
    }
    pub fn qmp(&self) -> String {
        format!("{}/qmp.sock", self.run)
    }
    pub fn vnc(&self) -> String {
        format!("{}/vnc.sock", self.run)
    }
    pub fn serial(&self) -> String {
        format!("{}/serial.sock", self.run)
    }
    pub fn pid(&self) -> String {
        format!("{}/qemu.pid", self.run)
    }
    pub fn swtpm(&self) -> String {
        format!("{}/swtpm.sock", self.run)
    }
    pub fn vfs(&self, i: usize) -> String {
        format!("{}/vfs{i}.sock", self.run)
    }
    pub fn log(&self) -> String {
        format!("{}/qemu.log", self.dir)
    }
    pub fn serial_log(&self) -> String {
        format!("{}/serial.log", self.dir)
    }
    /// The UEFI variables of the VM: a qcow2 copy of the firmware's template, so that snapshots with the RAM work
    /// (QEMU refuses them with a writable raw flash drive).
    pub fn vars(&self) -> String {
        format!("{}/OVMF_VARS.qcow2", self.dir)
    }
    /// The raw variables of a VM whose qcow2 copy could not be made.
    pub fn vars_raw(&self) -> String {
        format!("{}/OVMF_VARS.fd", self.dir)
    }
    pub fn tpm_state(&self) -> String {
        format!("{}/tpm", self.dir)
    }
    pub fn disk(&self, n: usize, format: &str) -> String {
        format!("{}/disk{}.{}", self.dir, if n == 0 { String::new() } else { n.to_string() }, if format == "raw" { "img" } else { "qcow2" })
    }
    pub fn seed(&self) -> String {
        format!("{}/seed.iso", self.dir)
    }
}

/// The programs to start for a VM: helpers first (swtpm, virtiofsd), then QEMU.
#[derive(Debug, Default)]
pub struct Plan {
    pub helpers: Vec<(String, Vec<String>)>,
    pub qemu: Vec<String>,
    /// notes for the user (a shared folder over 9p because virtiofsd is missing...)
    pub notes: Vec<String>,
}

/// How a shared folder reaches the guest on this host.
pub fn share_kind(caps: &Caps) -> &'static str {
    if caps.has("virtiofsd") && caps.device("vhost-user-fs-pci") {
        "virtiofs"
    } else {
        "9p"
    }
}

fn drive_opt(path: &str) -> String {
    // commas in a -drive value are doubled
    path.replace(',', ",,")
}

/// The command lines that start `def` (pure: no file is touched).
pub fn plan(def: &VmDef, p: &Paths, caps: &Caps) -> Result<Plan, String> {
    def.validate()?;
    let arch = if def.arch.is_empty() { "x86_64" } else { def.arch.as_str() };
    let program = caps.bin(&format!("qemu-system-{arch}")).map(String::from).ok_or_else(|| format!("qemu-system-{arch} is not installed on this host (sudo pacman -S qemu-desktop, or qemu-full)."))?;
    let mut plan = Plan::default();
    let mut a: Vec<String> = vec![program];
    let push = |a: &mut Vec<String>, k: &str, v: String| {
        a.push(k.to_string());
        a.push(v);
    };
    let name: String = def.name.chars().map(|c| if c == ',' { '_' } else { c }).collect();
    push(&mut a, "-name", format!("guest={name},process=nx-vm,debug-threads=on"));
    let kvm = caps.kvm && arch == caps.arch.as_str();
    let machine = if def.machine.is_empty() { "q35" } else { def.machine.as_str() };
    let mut m = format!("{machine},accel={}", if kvm { "kvm" } else { "tcg" });
    if def.firmware == "uefi" && def.secure_boot {
        m.push_str(",smm=on");
    }
    push(&mut a, "-machine", m);
    push(&mut a, "-cpu", if kvm { "host".into() } else { "max".into() });
    push(&mut a, "-smp", def.cpus.to_string());
    push(&mut a, "-m", format!("{}M", def.memory));
    a.extend(["-nodefaults".into(), "-no-user-config".into(), "-daemonize".into()]);
    push(&mut a, "-pidfile", p.pid());
    push(&mut a, "-qmp", format!("unix:{},server=on,wait=off", p.qmp()));
    if def.display != "none" {
        push(&mut a, "-vnc", format!("unix:{}", p.vnc()));
    } else {
        push(&mut a, "-display", "none".into());
    }
    push(&mut a, "-chardev", format!("socket,id=ser0,path={},server=on,wait=off,logfile={},logappend=on", p.serial(), drive_opt(&p.serial_log())));
    push(&mut a, "-serial", "chardev:ser0".into());
    push(&mut a, "-D", p.log());
    if def.os == "windows" {
        push(&mut a, "-rtc", "base=localtime".into());
    }
    match def.display.as_str() {
        "none" => {}
        "virtio" if caps.device("virtio-vga") => push(&mut a, "-device", "virtio-vga".into()),
        "qxl" if caps.device("qxl-vga") => push(&mut a, "-device", "qxl-vga".into()),
        _ => push(&mut a, "-vga", "std".into()),
    }
    push(&mut a, "-device", "qemu-xhci,id=xhci".into());
    push(&mut a, "-device", "usb-tablet,bus=xhci.0".into());
    push(&mut a, "-device", "virtio-balloon-pci,id=balloon0".into());
    push(&mut a, "-object", "rng-random,id=rng0,filename=/dev/urandom".into());
    push(&mut a, "-device", "virtio-rng-pci,rng=rng0".into());
    // the clipboard of the VNC client (needs spice-vdagent in the guest)
    if caps.vdagent && def.display != "none" {
        push(&mut a, "-device", "virtio-serial-pci,id=vser0".into());
        push(&mut a, "-chardev", "qemu-vdagent,id=vdagent0,name=vdagent,clipboard=on".into());
        push(&mut a, "-device", "virtserialport,bus=vser0.0,chardev=vdagent0,name=com.redhat.spice.0".into());
    }
    // firmware
    if def.firmware == "uefi" {
        let (code, _vars) = caps.firmware(def.secure_boot).ok_or("No UEFI firmware on this host: sudo pacman -S edk2-ovmf")?;
        if def.secure_boot {
            push(&mut a, "-global", "driver=cfi.pflash01,property=secure,value=on".into());
        }
        push(&mut a, "-drive", format!("if=pflash,format=raw,unit=0,readonly=on,file={}", drive_opt(&code)));
        push(&mut a, "-drive", format!("if=pflash,format=qcow2,unit=1,file={}", drive_opt(&p.vars())));
    }
    if def.tpm {
        let swtpm = caps.bin("swtpm").ok_or("TPM needs swtpm on this host: sudo pacman -S swtpm")?.to_string();
        plan.helpers.push((
            "swtpm".into(),
            vec![
                swtpm,
                "socket".into(),
                "--tpm2".into(),
                "--tpmstate".into(),
                format!("dir={}", p.tpm_state()),
                "--ctrl".into(),
                format!("type=unixio,path={}", p.swtpm()),
                "--log".into(),
                format!("file={}/swtpm.log", p.dir),
                "--terminate".into(),
                "--daemon".into(),
            ],
        ));
        push(&mut a, "-chardev", format!("socket,id=chrtpm,path={}", p.swtpm()));
        push(&mut a, "-tpmdev", "emulator,id=tpm0,chardev=chrtpm".into());
        push(&mut a, "-device", if arch == "aarch64" { "tpm-tis-device,tpmdev=tpm0".into() } else { "tpm-tis,tpmdev=tpm0".into() });
    }
    // disks: SATA ports 0-1 for SATA disks, 2 for the CD drive, 3 for the cloud-init seed
    let mut sata = 0;
    for (i, d) in def.disks.iter().enumerate() {
        let fmt = if d.format == "raw" { "raw" } else { "qcow2" };
        push(&mut a, "-drive", format!("file={},if=none,id=disk{i},format={fmt},discard=unmap,detect-zeroes=unmap", drive_opt(&d.path)));
        let boot = i + 1;
        match d.bus.as_str() {
            "sata" if sata < 2 => {
                push(&mut a, "-device", format!("ide-hd,drive=disk{i},bus=ide.{sata},id=disk{i}dev,bootindex={boot}"));
                sata += 1;
            }
            "nvme" => push(&mut a, "-device", format!("nvme,drive=disk{i},serial=nx{i}{},id=disk{i}dev,bootindex={boot}", &def.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>())),
            _ => push(&mut a, "-device", format!("virtio-blk-pci,drive=disk{i},id=disk{i}dev,bootindex={boot}")),
        }
    }
    if def.cdrom.is_empty() {
        push(&mut a, "-drive", "if=none,id=cd0,media=cdrom,readonly=on".into());
    } else {
        push(&mut a, "-drive", format!("if=none,id=cd0,media=cdrom,readonly=on,format=raw,file={}", drive_opt(&def.cdrom)));
    }
    // after the disks: an empty disk falls through to the installer
    push(&mut a, "-device", format!("ide-cd,drive=cd0,bus=ide.2,id=cdrom0,bootindex={}", def.disks.len() + 1));
    if !def.seed.is_empty() {
        if def.seed.ends_with(".iso") {
            push(&mut a, "-drive", format!("if=none,id=seed0,media=cdrom,readonly=on,format=raw,file={}", drive_opt(&def.seed)));
            push(&mut a, "-device", "ide-cd,drive=seed0,bus=ide.3,id=seed0dev".into());
        } else {
            // no ISO tool on the host: the seed folder as a FAT disk labelled "cidata" (QEMU's vvfat)
            push(&mut a, "-drive", seed_vvfat(&def.seed));
            push(&mut a, "-device", "virtio-blk-pci,drive=seed0,id=seed0dev".into());
        }
    }
    // network
    let nic = if def.nic == "e1000e" || (def.nic.is_empty() && def.os == "windows") { "e1000e" } else { "virtio-net-pci" };
    let mac = if def.mac.is_empty() { super::def::mac_for(&def.id) } else { def.mac.clone() };
    match def.network.as_str() {
        "none" => push(&mut a, "-nic", "none".into()),
        "bridge" => {
            let br = if def.bridge.is_empty() { "br0" } else { def.bridge.as_str() };
            push(&mut a, "-netdev", format!("bridge,id=net0,br={br}"));
            push(&mut a, "-device", format!("{nic},netdev=net0,mac={mac}"));
        }
        _ => {
            let mut n = "user,id=net0".to_string();
            for f in &def.port_forwards {
                let proto = if f.proto == "udp" { "udp" } else { "tcp" };
                let addr = if f.host_addr.is_empty() { "127.0.0.1" } else { f.host_addr.as_str() };
                n.push_str(&format!(",hostfwd={proto}:{addr}:{}-:{}", f.host_port, f.guest_port));
            }
            push(&mut a, "-netdev", n);
            push(&mut a, "-device", format!("{nic},netdev=net0,mac={mac}"));
        }
    }
    // shared folders
    if !def.shared_folders.is_empty() {
        if share_kind(caps) == "virtiofs" {
            let vfsd = caps.bin("virtiofsd").unwrap_or("virtiofsd").to_string();
            push(&mut a, "-object", format!("memory-backend-memfd,id=mem,size={}M,share=on", def.memory));
            push(&mut a, "-numa", "node,memdev=mem".into());
            for (i, s) in def.shared_folders.iter().enumerate() {
                let mut args = vec![vfsd.clone(), format!("--socket-path={}", p.vfs(i)), format!("--shared-dir={}", s.path), "--cache=auto".into(), "--sandbox=none".into()];
                if s.readonly {
                    args.push("--readonly".into());
                }
                plan.helpers.push((format!("virtiofsd{i}"), args));
                push(&mut a, "-chardev", format!("socket,id=vfs{i},path={}", p.vfs(i)));
                push(&mut a, "-device", format!("vhost-user-fs-pci,chardev=vfs{i},tag={}", s.tag));
            }
        } else {
            if !caps.device("virtio-9p-pci") {
                return Err("Shared folders need virtiofsd or a QEMU built with 9p (virtio-9p-pci).".into());
            }
            plan.notes.push("virtiofsd is not installed: shared folders use 9p (sudo pacman -S virtiofsd for virtiofs).".into());
            for (i, s) in def.shared_folders.iter().enumerate() {
                let mut v = format!("local,path={},mount_tag={},security_model=none,id=fs{i}", drive_opt(&s.path), s.tag);
                if s.readonly {
                    v.push_str(",readonly=on");
                }
                push(&mut a, "-virtfs", v);
            }
        }
    }
    a.extend(super::sh_split(&def.extra_args));
    plan.qemu = a;
    Ok(plan)
}

/// The -drive value of a cloud-init seed folder given to the guest as a read-only FAT disk labelled "cidata".
pub fn seed_vvfat(dir: &str) -> String {
    format!("if=none,id=seed0,format=vvfat,file=fat:{},label=cidata,readonly=on", drive_opt(dir))
}

/// How the guest mounts a shared folder (shown to the user, written in cloud-init).
pub fn mount_command(kind: &str, tag: &str, mount: &str) -> String {
    if kind == "virtiofs" {
        format!("sudo mkdir -p {m} && sudo mount -t virtiofs {t} {m}", t = sh_quote(tag), m = sh_quote(mount))
    } else {
        format!("sudo mkdir -p {m} && sudo mount -t 9p -o trans=virtio,version=9p2000.L,msize=262144 {t} {m}", t = sh_quote(tag), m = sh_quote(mount))
    }
}

pub fn fstab_line(kind: &str, tag: &str, mount: &str) -> String {
    if kind == "virtiofs" {
        format!("{tag} {mount} virtiofs defaults,nofail 0 0")
    } else {
        format!("{tag} {mount} 9p trans=virtio,version=9p2000.L,msize=262144,nofail 0 0")
    }
}

// ---------- running ----------

/// The pid of the VM's QEMU when it runs (its pidfile, and a process that still names the run folder).
pub fn probe(host: &Host, id: &str) -> Option<u32> {
    let p = Paths::of(host, id);
    match host {
        Host::Local => {
            let pid: u32 = crate::os::fs::read_to_string(p.pid()).ok()?.trim().parse().ok()?;
            let cmd = crate::os::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            String::from_utf8_lossy(&cmd).contains(&p.run).then_some(pid)
        }
        Host::Remote(_) => {
            let script = format!("p=$(cat {f} 2>/dev/null) && tr '\\0' ' ' < /proc/$p/cmdline 2>/dev/null | grep -qF {r} && echo $p", f = sh_quote(&p.pid()), r = sh_quote(&p.run));
            host.sh(&script).ok()?.stdout.trim().parse().ok()
        }
    }
}

/// The pids of the VMs that run on a host, for many VMs in one go (one command on a server).
pub fn probe_all(host: &Host, ids: &[String]) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    match host {
        Host::Local => {
            for id in ids {
                if let Some(pid) = probe(host, id) {
                    out.insert(id.clone(), pid);
                }
            }
        }
        Host::Remote(_) => {
            if ids.is_empty() {
                return out;
            }
            let mut script = String::new();
            for id in ids {
                let p = Paths::of(host, id);
                script.push_str(&format!(
                    "p=$(cat {f} 2>/dev/null) && tr '\\0' ' ' < /proc/$p/cmdline 2>/dev/null | grep -qF {r} && echo {id} $p\n",
                    f = sh_quote(&p.pid()),
                    r = sh_quote(&p.run),
                    id = sh_quote(id)
                ));
            }
            if let Ok(o) = host.sh(&script) {
                for line in o.stdout.lines() {
                    if let Some((id, pid)) = line.split_once(' ') {
                        if let Ok(pid) = pid.trim().parse() {
                            out.insert(id.to_string(), pid);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Starts a VM (blocking). Returns notes for the user.
pub fn start(host: &Host, def: &VmDef, caps: &Caps) -> Result<Vec<String>, String> {
    start_opts(host, def, caps, None, false)
}

/// Starts a VM, from an internal snapshot (`loadvm`: QEMU's -loadvm) and/or paused (-S).
pub fn start_opts(host: &Host, def: &VmDef, caps: &Caps, loadvm: Option<&str>, paused: bool) -> Result<Vec<String>, String> {
    if probe(host, &def.id).is_some() {
        return Err(format!("{} is already running.", def.name));
    }
    let p = Paths::of(host, &def.id);
    let mut plan = plan(def, &p, caps)?;
    if let Some(tag) = loadvm {
        plan.qemu.push("-loadvm".into());
        plan.qemu.push(tag.to_string());
    }
    if paused {
        plan.qemu.push("-S".into());
    }
    host.mkdir(&p.dir)?;
    host.mkdir_private(&p.run)?;
    for s in ["qmp.sock", "vnc.sock", "serial.sock", "swtpm.sock", "qemu.pid"] {
        host.remove(&format!("{}/{s}", p.run));
    }
    for (i, _) in def.shared_folders.iter().enumerate() {
        host.remove(&p.vfs(i));
    }
    for d in &def.disks {
        if !host.exists(&d.path) {
            return Err(format!("The disk {} is missing.", d.path));
        }
    }
    if !def.cdrom.is_empty() && !host.exists(&def.cdrom) {
        return Err(format!("The ISO {} is missing (eject it in Storage, or choose another).", def.cdrom));
    }
    if def.firmware == "uefi" && !host.exists(&p.vars()) {
        let (_, template) = caps.firmware(def.secure_boot).ok_or("No UEFI firmware on this host: sudo pacman -S edk2-ovmf")?;
        // the variables of an older VM, else the firmware's empty template
        let src = if host.exists(&p.vars_raw()) { p.vars_raw() } else { template };
        if let Err(e) = super::img::convert(host, caps, &src, &p.vars(), "qcow2") {
            // a raw copy still boots; snapshots with the RAM are not possible then
            host.remove(&p.vars());
            if !host.exists(&p.vars_raw()) {
                let o = host.run(&["cp".into(), src, p.vars_raw()])?;
                if !o.ok() {
                    return Err(format!("Could not copy the UEFI variables: {}", o.error()));
                }
            }
            let raw = format!("if=pflash,format=raw,unit=1,file={}", drive_opt(&p.vars_raw()));
            for arg in plan.qemu.iter_mut().filter(|a| a.contains("unit=1,file=") && a.starts_with("if=pflash")) {
                *arg = raw.clone();
            }
            plan.notes.push(format!("UEFI variables kept raw ({e}): snapshots with the RAM are not possible for this VM."));
        }
    }
    if def.tpm {
        host.mkdir(&p.tpm_state())?;
    }
    for (name, argv) in &plan.helpers {
        if name == "swtpm" {
            let o = host.run(argv)?;
            if !o.ok() {
                return Err(format!("swtpm did not start: {}", o.error()));
            }
        } else {
            spawn_detached(host, argv, &format!("{}/{name}.log", p.dir))?;
        }
    }
    // the helpers' sockets must exist before QEMU connects to them
    if plan.helpers.iter().any(|h| h.0.starts_with("virtiofsd")) {
        for i in 0..def.shared_folders.len() {
            wait_for(host, &p.vfs(i), Duration::from_secs(5));
        }
    }
    if def.tpm {
        wait_for(host, &p.swtpm(), Duration::from_secs(5));
    }
    let o = host.run_input(&plan.qemu, None, Duration::from_secs(90))?;
    if !o.ok() {
        return Err(o.error());
    }
    let mut notes = plan.notes;
    let warn = o.stderr.trim();
    if !warn.is_empty() {
        notes.push(warn.lines().take(3).collect::<Vec<_>>().join(" "));
    }
    Ok(notes)
}

fn wait_for(host: &Host, path: &str, max: Duration) {
    let until = std::time::Instant::now() + max;
    while std::time::Instant::now() < until {
        if host.exists(path) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Starts a program that outlives Neximus (its own session, output to a log).
fn spawn_detached(host: &Host, argv: &[String], log: &str) -> Result<(), String> {
    match host {
        Host::Local => {
            use crate::os::process::CommandExt;
            use crate::os::process::{Command, Stdio};
            let f = crate::os::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("{log}: {e}"))?;
            let f2 = f.try_clone().map_err(|e| e.to_string())?;
            let mut cmd = Command::new(&argv[0]);
            cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(f).stderr(f2);
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", argv[0]))?;
            // reaped in the background so it does not stay a zombie while Neximus runs
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Host::Remote(_) => {
            let o = host.sh(&format!("nohup setsid {} >> {} 2>&1 < /dev/null &", sh_join(argv), sh_quote(log)))?;
            if o.ok() {
                Ok(())
            } else {
                Err(o.error())
            }
        }
    }
}

/// Kills the VM's process (after QMP quit did not end it).
pub fn kill(host: &Host, id: &str) -> Result<(), String> {
    let Some(pid) = probe(host, id) else { return Ok(()) };
    match host {
        Host::Local => {
            unsafe { crate::os::kill(pid as i32, libc::SIGTERM) };
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(100));
                if probe(host, id).is_none() {
                    return Ok(());
                }
            }
            unsafe { crate::os::kill(pid as i32, libc::SIGKILL) };
            Ok(())
        }
        Host::Remote(_) => {
            let o = host.sh(&format!("kill {pid}; sleep 2; kill -0 {pid} 2>/dev/null && kill -9 {pid}; true"))?;
            if o.ok() {
                Ok(())
            } else {
                Err(o.error())
            }
        }
    }
}

// ---------- the QMP connections, one per running VM ----------

type QmpSlot = Arc<Mutex<Option<Qmp>>>;

fn slots() -> &'static Mutex<HashMap<String, QmpSlot>> {
    static S: OnceLock<Mutex<HashMap<String, QmpSlot>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Runs `f` on the VM's QMP connection (opened when needed, opened again once when it broke). Blocking.
pub fn qmp<T>(host: &Host, id: &str, f: impl Fn(&mut Qmp) -> Result<T, String>) -> Result<T, String> {
    let key = format!("{}/{id}", host.id());
    let slot = slots().lock().entry(key).or_default().clone();
    let mut guard = slot.lock();
    for attempt in 0..2 {
        if guard.is_none() {
            let s = host.connect_unix(&Paths::of(host, id).qmp()).map_err(|e| format!("The VM's monitor is not reachable ({e}). Is it running?"))?;
            *guard = Some(Qmp::open(s)?);
        }
        match f(guard.as_mut().unwrap()) {
            Ok(v) => return Ok(v),
            Err(e) if e.starts_with("QMP:") && attempt == 0 => *guard = None,
            Err(e) => return Err(e),
        }
    }
    Err("QMP: no connection".into())
}

/// Forgets the QMP connection of a VM (it stopped).
pub fn drop_qmp(host: &Host, id: &str) {
    slots().lock().remove(&format!("{}/{id}", host.id()));
}

pub fn powerdown(host: &Host, id: &str) -> Result<(), String> {
    qmp(host, id, |q| q.execute("system_powerdown", None)).map(|_| ())
}

/// Ends QEMU at once (the guest is not told), then kills it if it stays.
pub fn force_stop(host: &Host, id: &str) -> Result<(), String> {
    let _ = qmp(host, id, |q| q.execute("quit", None));
    drop_qmp(host, id);
    for _ in 0..20 {
        if probe(host, id).is_none() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    kill(host, id)
}

pub fn simple(host: &Host, id: &str, command: &str) -> Result<(), String> {
    qmp(host, id, |q| q.execute(command, None)).map(|_| ())
}

pub fn status(host: &Host, id: &str) -> Result<String, String> {
    qmp(host, id, |q| q.status())
}

pub fn change_cdrom(host: &Host, id: &str, iso: &str) -> Result<(), String> {
    qmp(host, id, |q| {
        if iso.is_empty() {
            q.execute("eject", Some(json!({"id": "cdrom0", "force": true})))
        } else {
            q.execute("blockdev-change-medium", Some(json!({"id": "cdrom0", "filename": iso, "format": "raw", "read-only-mode": "read-only"})))
        }
    })
    .map(|_| ())
}

pub fn usb_attach(host: &Host, id: &str, vendor: u16, product: u16) -> Result<(), String> {
    qmp(host, id, |q| q.execute("device_add", Some(json!({"driver": "usb-host", "bus": "xhci.0", "vendorid": vendor, "productid": product, "id": usb_dev_id(vendor, product)})))).map(|_| ())
}

pub fn usb_detach(host: &Host, id: &str, vendor: u16, product: u16) -> Result<(), String> {
    qmp(host, id, |q| q.execute("device_del", Some(json!({"id": usb_dev_id(vendor, product)})))).map(|_| ())
}

pub fn usb_dev_id(vendor: u16, product: u16) -> String {
    format!("usb-{vendor:04x}-{product:04x}")
}

/// The USB devices passed to the VM (their qdev ids).
pub fn usb_attached(host: &Host, id: &str) -> Vec<String> {
    qmp(host, id, |q| q.execute("qom-list", Some(json!({"path": "/machine/peripheral"}))))
        .map(|r| r.as_array().into_iter().flatten().filter_map(|c| c["name"].as_str()).filter(|n| n.starts_with("usb-")).map(String::from).collect())
        .unwrap_or_default()
}

/// The internal snapshots of a running VM.
pub fn snapshots_live(host: &Host, id: &str) -> Result<Vec<(String, String, String, String)>, String> {
    qmp(host, id, |q| q.hmp("info snapshots")).map(|t| super::qmp::parse_snapshots(&t))
}

pub fn snapshot_live(host: &Host, id: &str, op: &str, tag: &str) -> Result<(), String> {
    if tag.is_empty() || tag.contains(char::is_whitespace) {
        return Err("A snapshot name has no spaces.".into());
    }
    let cmd = format!("{op} {tag}");
    // savevm writes the RAM: it can take a while
    qmp(host, id, |q| q.hmp(&cmd)).map(|_| ())
}

/// The value of hostfwd_add / hostfwd_remove for a forward ("tcp:127.0.0.1:2222-:22").
pub fn hostfwd_rule(f: &super::def::Forward, with_guest: bool) -> String {
    let proto = if f.proto == "udp" { "udp" } else { "tcp" };
    let addr = if f.host_addr.is_empty() { "127.0.0.1" } else { f.host_addr.as_str() };
    if with_guest {
        format!("{proto}:{addr}:{}-:{}", f.host_port, f.guest_port)
    } else {
        format!("{proto}:{addr}:{}", f.host_port)
    }
}

/// Adds a port forward to a running NAT VM.
pub fn hostfwd_add(host: &Host, id: &str, f: &super::def::Forward) -> Result<(), String> {
    let line = format!("hostfwd_add net0 {}", hostfwd_rule(f, true));
    qmp(host, id, |q| q.hmp(&line)).and_then(|t| if t.to_lowercase().contains("could not") { Err(t.trim().to_string()) } else { Ok(()) })
}

pub fn hostfwd_remove(host: &Host, id: &str, f: &super::def::Forward) -> Result<(), String> {
    let line = format!("hostfwd_remove net0 {}", hostfwd_rule(f, false));
    qmp(host, id, |q| q.hmp(&line)).map(|_| ())
}

/// Grows disk `index` of a running VM (the guest sees the new size; its partitions are its business).
pub fn block_resize(host: &Host, id: &str, index: usize, size: u64) -> Result<(), String> {
    qmp(host, id, |q| q.execute("block_resize", Some(json!({"device": format!("disk{index}"), "size": size})))).map(|_| ())
}

/// Disk counters of a running VM: (bytes read, bytes written), every drive summed.
pub fn blockstats(host: &Host, id: &str) -> Option<(u64, u64)> {
    qmp(host, id, |q| q.execute("query-blockstats", None)).ok().map(|r| super::qmp::block_totals(&r))
}

/// A new name for a copy: "web" → "web (copy)", "web (copy 2)"...
pub fn copy_name(name: &str, taken: &[String]) -> String {
    let base = format!("{name} (copy)");
    if !taken.contains(&base) {
        return base;
    }
    (2..).map(|n| format!("{name} (copy {n})")).find(|n| !taken.contains(n)).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::vms::vmcore::def::{Disk, Forward, Share};

    fn caps() -> Caps {
        Caps::parse("bin qemu-system-x86_64 /usr/bin/qemu-system-x86_64\nkvm yes\narch x86_64\nvdagent yes\ndev virtio-9p-pci\novmf /fw/OVMF_CODE.4m.fd\novmf /fw/OVMF_VARS.4m.fd\n")
    }

    fn joined(v: &[String]) -> String {
        v.join(" ")
    }

    #[test]
    fn command_line() {
        let def = VmDef {
            id: "abcd-1234".into(),
            name: "web, prod".into(),
            cpus: 4,
            memory: 4096,
            disks: vec![Disk { path: "/vms/a/disk.qcow2".into(), format: "qcow2".into(), bus: "virtio".into() }],
            cdrom: "/iso/ubuntu,24.iso".into(),
            port_forwards: vec![Forward { proto: "tcp".into(), host_port: 2222, guest_port: 22, host_addr: String::new() }],
            shared_folders: vec![Share { path: "/home/u/p".into(), tag: "p".into(), mount: "/mnt/p".into(), readonly: false }],
            firmware: "uefi".into(),
            ..Default::default()
        };
        let p = Paths { dir: "/d/a".into(), run: "/r/a".into() };
        let plan = plan(&def, &p, &caps()).unwrap();
        let s = joined(&plan.qemu);
        assert_eq!(plan.qemu[0], "/usr/bin/qemu-system-x86_64");
        assert!(s.contains("-name guest=web_ prod,process=nx-vm"));
        assert!(s.contains("-machine q35,accel=kvm -cpu host -smp 4 -m 4096M"));
        assert!(s.contains("-daemonize -pidfile /r/a/qemu.pid -qmp unix:/r/a/qmp.sock,server=on,wait=off -vnc unix:/r/a/vnc.sock"));
        assert!(s.contains("-chardev socket,id=ser0,path=/r/a/serial.sock,server=on,wait=off,logfile=/d/a/serial.log,logappend=on -serial chardev:ser0"));
        assert!(s.contains("-drive if=pflash,format=raw,unit=0,readonly=on,file=/fw/OVMF_CODE.4m.fd -drive if=pflash,format=qcow2,unit=1,file=/d/a/OVMF_VARS.qcow2"));
        assert!(s.contains("file=/vms/a/disk.qcow2,if=none,id=disk0,format=qcow2"));
        assert!(s.contains("virtio-blk-pci,drive=disk0,id=disk0dev,bootindex=1"));
        assert!(s.contains("file=/iso/ubuntu,,24.iso"));
        assert!(s.contains("ide-cd,drive=cd0,bus=ide.2,id=cdrom0,bootindex=2"));
        assert!(s.contains("-netdev user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22"));
        assert!(s.contains(&format!("virtio-net-pci,netdev=net0,mac={}", crate::views::vms::vmcore::def::mac_for("abcd-1234"))));
        assert!(s.contains("-virtfs local,path=/home/u/p,mount_tag=p,security_model=none,id=fs0"));
        assert!(s.contains("qemu-vdagent"));
        assert!(plan.helpers.is_empty());
        assert_eq!(plan.notes.len(), 1);
    }

    #[test]
    fn windows_tpm_and_errors() {
        let mut def = VmDef { id: "w".into(), name: "win".into(), os: "windows".into(), tpm: true, firmware: "uefi".into(), secure_boot: true, ..Default::default() };
        def.disks.push(Disk { path: "/d/w.qcow2".into(), format: "qcow2".into(), bus: "sata".into() });
        let p = Paths { dir: "/d".into(), run: "/r".into() };
        // no swtpm, no secure boot firmware
        assert!(plan(&def, &p, &caps()).unwrap_err().contains("UEFI"));
        let c = Caps::parse("bin qemu-system-x86_64 /q\nbin swtpm /usr/bin/swtpm\novmf /fw/OVMF_CODE.secboot.4m.fd\novmf /fw/OVMF_VARS.4m.fd\narch x86_64\n");
        let plan = plan(&def, &p, &c).unwrap();
        let s = joined(&plan.qemu);
        assert!(s.contains("accel=tcg,smm=on")); // no kvm in these caps
        assert!(s.contains("-rtc base=localtime"));
        assert!(s.contains("ide-hd,drive=disk0,bus=ide.0"));
        assert!(s.contains("e1000e,netdev=net0"));
        assert!(s.contains("-tpmdev emulator,id=tpm0,chardev=chrtpm -device tpm-tis,tpmdev=tpm0"));
        assert_eq!(plan.helpers[0].0, "swtpm");
        assert!(joined(&plan.helpers[0].1).contains("--ctrl type=unixio,path=/r/swtpm.sock"));
        let none = Caps::parse("arch x86_64\n");
        assert!(super::plan(&def, &p, &none).unwrap_err().contains("not installed"));
    }

    #[test]
    fn virtiofs_and_names() {
        let def = VmDef { id: "v".into(), name: "v".into(), shared_folders: vec![Share { path: "/p".into(), tag: "t".into(), mount: "/mnt/t".into(), readonly: true }], extra_args: "-device 'foo,bar=1'".into(), ..Default::default() };
        let c = Caps::parse("bin qemu-system-x86_64 /q\nbin virtiofsd /usr/lib/virtiofsd\ndev vhost-user-fs-pci\narch x86_64\nkvm yes\n");
        let p = Paths { dir: "/d".into(), run: "/r".into() };
        let plan = plan(&def, &p, &c).unwrap();
        let s = joined(&plan.qemu);
        assert!(s.contains("memory-backend-memfd,id=mem,size=2048M,share=on -numa node,memdev=mem"));
        assert!(s.contains("vhost-user-fs-pci,chardev=vfs0,tag=t"));
        assert!(s.ends_with("-device foo,bar=1"));
        assert_eq!(joined(&plan.helpers[0].1), "/usr/lib/virtiofsd --socket-path=/r/vfs0.sock --shared-dir=/p --cache=auto --sandbox=none --readonly");
        assert_eq!(copy_name("a", &["a (copy)".into()]), "a (copy 2)");
        assert_eq!(fstab_line("9p", "t", "/mnt/t"), "t /mnt/t 9p trans=virtio,version=9p2000.L,msize=262144,nofail 0 0");
        let f = Forward { proto: "tcp".into(), host_port: 8080, guest_port: 80, host_addr: String::new() };
        assert_eq!(hostfwd_rule(&f, true), "tcp:127.0.0.1:8080-:80");
        assert_eq!(hostfwd_rule(&f, false), "tcp:127.0.0.1:8080");
        let seeded = VmDef { id: "s".into(), name: "s".into(), seed: "/d/s/seed".into(), ..Default::default() };
        let s = joined(&super::plan(&seeded, &p, &c).unwrap().qemu);
        assert!(s.contains("-drive if=none,id=seed0,format=vvfat,file=fat:/d/s/seed,label=cidata,readonly=on -device virtio-blk-pci,drive=seed0"));
    }

    /// A real VM run the way the menu runs it (files under NEXIMUS_DATA, which must be in /tmp):
    /// NEXIMUS_DATA=/tmp/nx-it/state.json cargo test --bin neximus live_vm -- --ignored
    #[test]
    #[ignore]
    fn live_vm() {
        let data = std::env::var("NEXIMUS_DATA").expect("NEXIMUS_DATA");
        assert!(data.starts_with("/tmp/"));
        let h = Host::Local;
        let caps = crate::views::vms::vmcore::host::detect(&h);
        let id = "it-live-vm";
        let p = Paths::of(&h, id);
        h.mkdir(&p.dir).unwrap();
        let disk = format!("{}/disk.qcow2", p.dir);
        crate::views::vms::vmcore::img::create(&h, &caps, &disk, "qcow2", 1 << 30).unwrap();
        let mut def = VmDef { id: id.into(), name: "it".into(), memory: 256, cpus: 1, disks: vec![Disk { path: disk, format: "qcow2".into(), bus: "virtio".into() }], ..Default::default() };
        if std::env::var_os("NX_IT_UEFI").is_some() {
            def.firmware = "uefi".into();
        }
        let notes = start(&h, &def, &caps).unwrap();
        eprintln!("notes {notes:?}");
        let pid = probe(&h, id).expect("running");
        assert!(probe_all(&h, &[id.to_string(), "nope".into()]).get(id) == Some(&pid));
        assert_eq!(status(&h, id).unwrap(), "running");
        simple(&h, id, "stop").unwrap();
        assert_eq!(status(&h, id).unwrap(), "paused");
        simple(&h, id, "cont").unwrap();
        let f = super::super::def::Forward { proto: "tcp".into(), host_port: 47222, guest_port: 22, host_addr: String::new() };
        hostfwd_add(&h, id, &f).unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", 47222)).is_ok());
        hostfwd_remove(&h, id, &f).unwrap();
        snapshot_live(&h, id, "savevm", "s1").unwrap();
        let snaps = snapshots_live(&h, id).unwrap();
        eprintln!("snapshots {snaps:?}");
        assert_eq!(snaps[0].0, "s1");
        snapshot_live(&h, id, "loadvm", "s1").unwrap();
        snapshot_live(&h, id, "delvm", "s1").unwrap();
        assert!(snapshots_live(&h, id).unwrap().is_empty());
        block_resize(&h, id, 0, 2 << 30).unwrap();
        assert!(blockstats(&h, id).is_some());
        change_cdrom(&h, id, "").unwrap();
        eprintln!("usb {:?}", usb_attached(&h, id));
        // the serial console socket answers
        assert!(crate::os::posix::net::UnixStream::connect(p.serial()).is_ok());
        // a monitor connection that broke is opened again
        drop_qmp(&h, id);
        assert_eq!(status(&h, id).unwrap(), "running");
        force_stop(&h, id).unwrap();
        assert!(probe(&h, id).is_none());
        let _ = h.remove_all(&p.dir);
        let _ = h.remove_all(&p.run);
    }
}
