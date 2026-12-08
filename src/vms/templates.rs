//! Quick templates: official cloud images (Ubuntu, Debian, Arch, Fedora) downloaded into the images folder of the
//! VM's host with curl (or wget) running there in the background (resumable: the .part file is kept when
//! cancelled), followed by polling the size of the file; a VM made from one boots with a cloud-init seed.
#![allow(dead_code)]
#[allow(unused_imports)]
use crate::os::NxPath;
use super::def::{Disk, Forward, VmDef};
use super::host::{Caps, Host};
use super::sh_quote;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Template {
    pub key: &'static str,
    pub name: &'static str,
    /// the image (Fedora: the latest release is looked up when it is downloaded, this is the fallback)
    pub url: &'static str,
    pub file: &'static str,
    /// the default user of the image
    pub user: &'static str,
    pub os_label: &'static str,
    pub min_disk_gib: u32,
    pub note: &'static str,
}

pub const FEDORA_RELEASES: &str = "https://dl.fedoraproject.org/pub/fedora/linux/releases/";
const FEDORA_DOWNLOAD: &str = "https://download.fedoraproject.org/pub/fedora/linux/releases/";

pub fn all() -> Vec<Template> {
    vec![
        Template {
            key: "ubuntu",
            name: "Ubuntu 24.04 LTS",
            url: "https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img",
            file: "noble-server-cloudimg-amd64.img",
            user: "ubuntu",
            os_label: "Ubuntu Server 24.04 (Noble), cloud image",
            min_disk_gib: 4,
            note: "about 600 MB",
        },
        Template {
            key: "debian",
            name: "Debian 13",
            url: "https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2",
            file: "debian-13-genericcloud-amd64.qcow2",
            user: "debian",
            os_label: "Debian 13 (Trixie), generic cloud image",
            min_disk_gib: 3,
            note: "about 330 MB",
        },
        Template {
            key: "debian12",
            name: "Debian 12",
            url: "https://cloud.debian.org/images/cloud/bookworm/latest/debian-12-genericcloud-amd64.qcow2",
            file: "debian-12-genericcloud-amd64.qcow2",
            user: "debian",
            os_label: "Debian 12 (Bookworm), generic cloud image",
            min_disk_gib: 3,
            note: "about 340 MB",
        },
        Template {
            key: "arch",
            name: "Arch Linux",
            url: "https://geo.mirror.pkgbuild.com/images/latest/Arch-Linux-x86_64-cloudimg.qcow2",
            file: "Arch-Linux-x86_64-cloudimg.qcow2",
            user: "arch",
            os_label: "Arch Linux, cloud image (rolling)",
            min_disk_gib: 3,
            note: "about 550 MB",
        },
        Template {
            key: "fedora",
            name: "Fedora Cloud",
            url: "https://download.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2",
            file: "Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2",
            user: "fedora",
            os_label: "Fedora Cloud Base (latest release)",
            min_disk_gib: 5,
            note: "about 500 MB, the latest release",
        },
    ]
}

pub fn find(key: &str) -> Option<Template> {
    all().into_iter().find(|t| t.key == key)
}

/// The release numbers of a directory listing ("44/", "45/"...), highest first.
pub fn parse_releases(html: &str) -> Vec<u32> {
    let mut v: Vec<u32> = html
        .split("href=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .filter_map(|h| h.trim_end_matches('/').parse().ok())
        .collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.dedup();
    v
}

/// The Cloud Base Generic qcow2 of a Fedora images listing.
pub fn parse_fedora_image(html: &str) -> Option<String> {
    let re = regex::Regex::new(r"Fedora-Cloud-Base-Generic[A-Za-z0-9._-]*x86_64[A-Za-z0-9._-]*\.qcow2").ok()?;
    let mut names: Vec<String> = re.find_iter(html).map(|m| m.as_str().to_string()).collect();
    names.sort();
    names.dedup();
    names.pop()
}

fn fetch_text(host: &Host, caps: &Caps, url: &str) -> Result<String, String> {
    let argv: Vec<String> = if caps.has("curl") || !caps.has("wget") {
        vec!["curl".into(), "-fsSL".into(), "--max-time".into(), "40".into(), url.into()]
    } else {
        vec!["wget".into(), "-q".into(), "-T".into(), "40".into(), "-O".into(), "-".into(), url.into()]
    };
    let o = host.run_input(&argv, None, Duration::from_secs(60))?;
    if !o.ok() {
        return Err(format!("{url}: {}", o.error()));
    }
    Ok(o.stdout)
}

/// The image URL of a template (Fedora: of its latest release).
pub fn resolve_url(host: &Host, caps: &Caps, t: &Template) -> Result<String, String> {
    if t.key != "fedora" {
        return Ok(t.url.to_string());
    }
    let releases = match fetch_text(host, caps, FEDORA_RELEASES) {
        Ok(html) => parse_releases(&html),
        Err(_) => return Ok(t.url.to_string()),
    };
    for n in releases.into_iter().filter(|n| *n >= 40).take(3) {
        let dir = format!("{n}/Cloud/x86_64/images/");
        if let Ok(html) = fetch_text(host, caps, &format!("{FEDORA_RELEASES}{dir}")) {
            if let Some(file) = parse_fedora_image(&html) {
                return Ok(format!("{FEDORA_DOWNLOAD}{dir}{file}"));
            }
        }
    }
    Ok(t.url.to_string())
}

/// The size announced by the last response of a HEAD request (redirects followed).
pub fn parse_content_length(headers: &str) -> Option<u64> {
    headers.lines().filter_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
    }).last()
}

#[derive(Clone, Debug, Default)]
pub struct DlState {
    pub url: String,
    /// where the finished image goes
    pub dest: String,
    pub done: u64,
    pub total: u64,
    pub finished: bool,
    pub error: Option<String>,
    pub cancelled: bool,
    /// bytes per second (recent)
    pub bps: f64,
}

pub struct Download {
    pub key: String,
    pub name: String,
    pub state: Mutex<DlState>,
    host: Host,
    pid: Mutex<Option<u32>>,
    cancel: AtomicBool,
}

impl Download {
    /// Stops it (the .part stays: the next download of the same image resumes it).
    pub fn cancel(self: &Arc<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let pid = *self.pid.lock();
        if let Some(pid) = pid {
            let host = self.host.clone();
            std::thread::spawn(move || {
                let _ = host.sh(&format!("kill -TERM -- -{pid} 2>/dev/null || kill -TERM {pid} 2>/dev/null; true"));
            });
        }
    }

    pub fn snapshot(&self) -> DlState {
        self.state.lock().clone()
    }

    /// Done, failed or cancelled.
    pub fn over(&self) -> bool {
        let s = self.state.lock();
        s.finished || s.error.is_some() || s.cancelled
    }
}

pub fn dest_of(host: &Host, file: &str) -> String {
    format!("{}/{file}", host.images_dir().trim_end_matches('/'))
}

/// The image of a template when it was downloaded already (Fedora: any release).
pub fn cached(host: &Host, t: &Template) -> Option<String> {
    if t.key == "fedora" {
        let dir = host.images_dir();
        let o = host.sh(&format!("ls -1 {} 2>/dev/null", sh_quote(&dir))).ok()?;
        let mut names: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("Fedora-Cloud-Base-Generic") && l.ends_with(".qcow2")).collect();
        names.sort();
        return names.last().map(|n| format!("{}/{n}", dir.trim_end_matches('/')));
    }
    let d = dest_of(host, t.file);
    host.exists(&d).then_some(d)
}

/// Every download of this run with when it started (ms): Background tasks lists them (src/tasks/sources/jobs.rs).
static DOWNLOADS: Mutex<Vec<(i64, Arc<Download>)>> = Mutex::new(Vec::new());

pub fn downloads() -> Vec<(i64, Arc<Download>)> {
    DOWNLOADS.lock().clone()
}

impl Download {
    /// The id of its host ("" = this machine).
    pub fn host_id(&self) -> String {
        self.host.id()
    }
}

/// Downloads a template's image in a thread. `on_change` runs (on that thread) at each progress step.
pub fn start(host: Host, caps: Caps, t: &Template, on_change: impl Fn() + Send + Sync + 'static) -> Arc<Download> {
    let d = Arc::new(Download {
        key: t.key.to_string(),
        name: t.name.to_string(),
        state: Mutex::new(DlState { url: t.url.to_string(), dest: dest_of(&host, t.file), ..Default::default() }),
        host: host.clone(),
        pid: Mutex::new(None),
        cancel: AtomicBool::new(false),
    });
    {
        let mut all = DOWNLOADS.lock();
        all.push((std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_millis() as i64).unwrap_or(0), d.clone()));
        // the 20 latest finished ones are kept
        while all.iter().filter(|(_, x)| x.over()).count() > 20 {
            let Some(i) = all.iter().position(|(_, x)| x.over()) else { break };
            all.remove(i);
        }
    }
    let me = d.clone();
    let t = t.clone();
    std::thread::Builder::new()
        .name("vm-download".into())
        .spawn(move || {
            let r = run(&me, &host, &caps, &t, &on_change);
            {
                let mut s = me.state.lock();
                match r {
                    Ok(()) => s.finished = true,
                    Err(_) if me.cancel.load(Ordering::Relaxed) => s.cancelled = true,
                    Err(e) => s.error = Some(e),
                }
            }
            on_change();
        })
        .ok();
    d
}

fn run(d: &Download, host: &Host, caps: &Caps, t: &Template, on_change: &(dyn Fn() + Send + Sync)) -> Result<(), String> {
    let curl = caps.has("curl") || !caps.has("wget");
    if !caps.has("curl") && !caps.has("wget") && caps.detected && !caps.bins.is_empty() {
        return Err("Neither curl nor wget is installed on this host (sudo pacman -S curl).".into());
    }
    let url = resolve_url(host, caps, t)?;
    let file = url.rsplit('/').next().filter(|f| !f.is_empty()).unwrap_or(t.file).to_string();
    let dest = dest_of(host, &file);
    {
        let mut s = d.state.lock();
        s.url = url.clone();
        s.dest = dest.clone();
    }
    on_change();
    host.mkdir(&host.images_dir())?;
    if host.exists(&dest) {
        let size = host.file_size(&dest).unwrap_or(0);
        let mut s = d.state.lock();
        s.done = size;
        s.total = size;
        return Ok(());
    }
    // the size, from a HEAD request
    let head: Vec<String> = if curl { vec!["curl".into(), "-sIL".into(), "--max-time".into(), "30".into(), url.clone()] } else { vec!["wget".into(), "--spider".into(), "-S".into(), "-T".into(), "30".into(), url.clone()] };
    if let Ok(o) = host.run_input(&head, None, Duration::from_secs(45)) {
        let text = format!("{}\n{}", o.stdout, o.stderr);
        d.state.lock().total = parse_content_length(&text).unwrap_or(0);
    }
    let part = format!("{dest}.part");
    let log = format!("{dest}.log");
    let total = d.state.lock().total;
    let have = host.file_size(&part).unwrap_or(0);
    if total == 0 || have != total {
        let get = if curl { format!("curl -fsSL -C - --retry 3 -o {} {}", sh_quote(&part), sh_quote(&url)) } else { format!("wget -q -c -O {} {}", sh_quote(&part), sh_quote(&url)) };
        // its own process group (setsid), so cancelling ends curl and the shell; the exit code goes to the log
        let script = format!("setsid sh -c {} > {} 2>&1 < /dev/null & echo $!", sh_quote(&format!("{get}; echo \"nx-exit $?\"")), sh_quote(&log));
        let o = host.sh(&script)?;
        let pid: u32 = o.stdout.trim().parse().map_err(|_| format!("The download did not start: {}", o.error()))?;
        *d.pid.lock() = Some(pid);
        let mut last = (Instant::now(), have);
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let size = host.file_size(&part).unwrap_or(0);
            let alive = host.sh(&format!("kill -0 {pid} 2>/dev/null")).map(|o| o.ok()).unwrap_or(false);
            {
                let mut s = d.state.lock();
                s.done = size;
                let dt = last.0.elapsed().as_secs_f64();
                if dt >= 1.0 {
                    let rate = size.saturating_sub(last.1) as f64 / dt;
                    s.bps = if s.bps == 0.0 { rate } else { s.bps * 0.6 + rate * 0.4 };
                    last = (Instant::now(), size);
                }
            }
            on_change();
            if d.cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            if !alive {
                break;
            }
        }
        *d.pid.lock() = None;
        let out = host.read_file(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let code = out.lines().rev().find_map(|l| l.strip_prefix("nx-exit ")).and_then(|c| c.trim().parse::<i32>().ok());
        if code != Some(0) {
            let why: Vec<&str> = out.lines().filter(|l| !l.starts_with("nx-exit")).collect();
            let why = why.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" ");
            return Err(format!("The download of {} failed{}", t.name, if why.is_empty() { format!(" (exit code {})", code.unwrap_or(-1)) } else { format!(": {why}") }));
        }
    }
    let size = host.file_size(&part).unwrap_or(0);
    if total > 0 && size != total {
        return Err(format!("The download of {} is incomplete ({size} of {total} bytes): try again to resume it.", t.name));
    }
    let o = host.run(&["mv".into(), "-f".into(), part, dest.clone()])?;
    if !o.ok() {
        return Err(o.error());
    }
    host.remove(&log);
    let mut s = d.state.lock();
    s.done = size;
    s.total = size;
    Ok(())
}

/// A VM made from a template (the caller adds the disk path, the seed and the shares): SSH reaches it on the host's
/// `ssh_port`.
pub fn new_vm(t: &Template, name: &str, id: &str, ssh_port: u16) -> VmDef {
    VmDef {
        id: id.to_string(),
        name: name.to_string(),
        cpus: 2,
        memory: 2048,
        disks: vec![Disk { path: String::new(), format: "qcow2".into(), bus: "virtio".into() }],
        firmware: "bios".into(),
        network: "nat".into(),
        nic: "virtio".into(),
        port_forwards: vec![Forward { proto: "tcp".into(), host_port: ssh_port, guest_port: 22, host_addr: "127.0.0.1".into() }],
        display: "std".into(),
        os: "linux".into(),
        ssh_user: t.user.to_string(),
        template: t.key.to_string(),
        notes: t.os_label.to_string(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings() {
        let html = r#"<a href="../">..</a><a href="10/">10/</a> <a href="44/">44/</a><a href="45/">45/</a><a href="7/">7/</a><a href="/assets/x.css">"#;
        assert_eq!(parse_releases(html), vec![45, 44, 10, 7]);
        let img = r#"<a href="Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2">Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2</a> <a href="Fedora-Cloud-Base-Generic-45-1.4.x86_64.raw.xz">x</a> Fedora-Cloud-Base-UEFI-UKI-45-1.4.x86_64.qcow2"#;
        assert_eq!(parse_fedora_image(img).as_deref(), Some("Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2"));
        assert_eq!(parse_fedora_image("nothing here"), None);
        let h = "HTTP/1.1 302 Found\r\nContent-Length: 0\r\nLocation: x\r\n\r\nHTTP/2 200\r\ncontent-length: 621284352\r\n";
        assert_eq!(parse_content_length(h), Some(621284352));
        assert_eq!(parse_content_length("HTTP/2 200\r\n"), None);
    }

    #[test]
    fn templates_and_vm() {
        let all = all();
        assert!(all.iter().any(|t| t.key == "ubuntu"));
        for t in &all {
            assert!(t.url.ends_with(t.file), "{}", t.key);
        }
        let t = find("arch").unwrap();
        let v = new_vm(&t, "arch-1", "id1", 2223);
        assert_eq!(v.ssh_port(), Some(2223));
        assert_eq!(v.ssh_user, "arch");
        assert_eq!(v.template, "arch");
        assert!(v.validate().is_ok());
        assert_eq!(dest_of(&Host::Local, "a.qcow2"), format!("{}/a.qcow2", Host::Local.images_dir()));
    }

    /// A small real download and a cancelled one: `NEXIMUS_DATA=/tmp/nxb-dl/state.json cargo test -- --ignored
    /// live_download` (the images folder is next to NEXIMUS_DATA).
    #[test]
    #[ignore]
    fn live_download() {
        assert!(std::env::var("NEXIMUS_DATA").map(|d| d.starts_with("/tmp/nxb-")).unwrap_or(false));
        let host = Host::Local;
        let caps = super::super::host::detect(&host);
        let small = Template { key: "t", name: "sums", url: "https://cloud-images.ubuntu.com/noble/current/SHA256SUMS", file: "SHA256SUMS", user: "u", os_label: "", min_disk_gib: 1, note: "" };
        let d = start(host.clone(), caps.clone(), &small, || {});
        let until = Instant::now() + Duration::from_secs(60);
        while !d.over() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        let s = d.snapshot();
        assert!(s.finished, "{s:?}");
        assert!(s.total > 0 && s.done == s.total);
        assert!(crate::os::fs::read_to_string(&s.dest).unwrap().contains("noble-server-cloudimg-amd64.img"));
        assert_eq!(cached(&host, &small).as_deref(), Some(s.dest.as_str()));
        // a big one, cancelled at once: the .part stays for a resume
        let big = find("ubuntu").unwrap();
        let d = start(host.clone(), caps.clone(), &big, || {});
        while d.pid.lock().is_none() && !d.over() {
            std::thread::sleep(Duration::from_millis(20));
        }
        d.cancel();
        while !d.over() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let s = d.snapshot();
        assert!(s.cancelled, "{s:?}");
        assert!(s.total > 500_000_000);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!std::path::Path::new(&s.dest).nx_exists());
        let _ = crate::os::fs::remove_dir_all(host.images_dir());
    }

    /// Looks up the latest Fedora image on the network: `cargo test -- --ignored fedora_latest`.
    #[test]
    #[ignore]
    fn fedora_latest() {
        let caps = super::super::host::detect(&Host::Local);
        let url = resolve_url(&Host::Local, &caps, &find("fedora").unwrap()).unwrap();
        assert!(url.starts_with(FEDORA_DOWNLOAD) && url.ends_with(".qcow2"), "{url}");
        eprintln!("{url}");
    }
}
