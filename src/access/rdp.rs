//! RDP through FreeRDP, in its own window: which client is installed, its arguments (the password goes on stdin
//! with /from-stdin, never on the command line), and how to install it.
use std::io::Write;
use crate::os::process::{Child, Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct FreeRdp {
    /// the program: xfreerdp3, sdl-freerdp3, wlfreerdp, xfreerdp
    pub program: String,
    pub path: String,
    /// 2 or 3
    pub major: u32,
}

pub const PROGRAMS: &[&str] = &["xfreerdp3", "sdl-freerdp3", "sdl-freerdp", "wlfreerdp3", "wlfreerdp", "xfreerdp"];

pub fn detect() -> Option<FreeRdp> {
    for p in PROGRAMS {
        if let Some(path) = super::which(p) {
            let major = if p.ends_with('3') {
                3
            } else {
                let v = super::version_of(p, &["/version"]).unwrap_or_default();
                // "This is FreeRDP version 3.5.1 (...)" / "2.11.7"
                let digits: String = v.split("version").nth(1).unwrap_or("").trim().chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse().unwrap_or(2)
            };
            return Some(FreeRdp { program: p.to_string(), path, major });
        }
    }
    None
}

/// (distro family, command)
pub const INSTALL: &[(&str, &str)] = &[
    ("Arch / Manjaro / CachyOS", "sudo pacman -S freerdp"),
    ("Debian 13 / Ubuntu 24.04+", "sudo apt install freerdp3-x11"),
    ("Older Debian / Ubuntu", "sudo apt install freerdp2-x11"),
    ("Fedora", "sudo dnf install freerdp"),
    ("openSUSE", "sudo zypper install freerdp"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub domain: String,
    pub dynamic_resolution: bool,
    pub clipboard: bool,
    /// a local folder shared as a drive ("" = none)
    pub drive: String,
    /// "auto", "avc444", "rfx", "off"
    pub gfx: String,
    pub fullscreen: bool,
    pub title: String,
}

/// The arguments (no password: it is written on stdin).
pub fn args(f: &FreeRdp, o: &Options, with_password: bool) -> Vec<String> {
    let mut a = Vec::new();
    let target = if o.port == 0 || o.port == 3389 { o.host.clone() } else { format!("{}:{}", o.host, o.port) };
    a.push(format!("/v:{target}"));
    if !o.user.is_empty() {
        a.push(format!("/u:{}", o.user));
    }
    if !o.domain.is_empty() {
        a.push(format!("/d:{}", o.domain));
    }
    if with_password {
        a.push("/from-stdin:force".into());
    }
    if o.dynamic_resolution {
        a.push("/dynamic-resolution".into());
    }
    if o.clipboard {
        a.push(if f.major >= 3 { "/clipboard".into() } else { "+clipboard".into() });
    }
    if !o.drive.is_empty() {
        a.push(format!("/drive:share,{}", o.drive));
    }
    match o.gfx.as_str() {
        "avc444" => a.push(if f.major >= 3 { "/gfx:AVC444".into() } else { "/gfx:AVC444".into() }),
        "rfx" => a.push(if f.major >= 3 { "/gfx:RFX".into() } else { "/gfx:rfx".into() }),
        "off" => a.push("-gfx".into()),
        _ => a.push("/gfx".into()),
    }
    if o.fullscreen {
        a.push("/f".into());
    }
    // the first connection trusts the certificate and remembers it (no question on a terminal nobody sees)
    a.push(if f.major >= 3 { "/cert:tofu".into() } else { "/cert-tofu".into() });
    if !o.title.is_empty() {
        a.push(format!("/t:{}", o.title));
    }
    a
}

/// Starts FreeRDP; the password (if any) is written on its stdin.
pub fn launch(f: &FreeRdp, o: &Options, password: Option<&str>) -> Result<Child, String> {
    let with_pw = password.is_some_and(|p| !p.is_empty());
    let mut child = Command::new(&f.path)
        .args(args(f, o, with_pw))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", f.program))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Some(p) = password.filter(|p| !p.is_empty()) {
            let _ = writeln!(stdin, "{p}");
        }
        // closed: FreeRDP asks nothing else
    }
    Ok(child)
}
