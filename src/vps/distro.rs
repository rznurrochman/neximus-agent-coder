//! Which Linux a server runs: /etc/os-release (ID, ID_LIKE, VERSION_ID) and the family whose commands apply.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Debian,
    Rhel,
    Arch,
}

pub const FAMILIES: [Family; 3] = [Family::Debian, Family::Rhel, Family::Arch];

impl Family {
    pub fn key(self) -> &'static str {
        match self {
            Family::Debian => "debian",
            Family::Rhel => "rhel",
            Family::Arch => "arch",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Family::Debian => "Debian / Ubuntu (apt, ufw)",
            Family::Rhel => "AlmaLinux / Rocky / RHEL (dnf, firewalld, SELinux)",
            Family::Arch => "Arch / CachyOS (pacman)",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Family::Debian => "Debian/Ubuntu",
            Family::Rhel => "RHEL family",
            Family::Arch => "Arch",
        }
    }
    pub fn from_key(k: &str) -> Option<Family> {
        FAMILIES.into_iter().find(|f| f.key() == k)
    }
    /// Ansible's ansible_os_family for it.
    pub fn ansible(self) -> &'static str {
        match self {
            Family::Debian => "Debian",
            Family::Rhel => "RedHat",
            Family::Arch => "Archlinux",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OsRelease {
    pub id: String,
    pub id_like: Vec<String>,
    pub version_id: String,
    pub pretty_name: String,
    pub codename: String,
}

impl OsRelease {
    pub fn label(&self) -> String {
        if !self.pretty_name.is_empty() {
            self.pretty_name.clone()
        } else {
            format!("{} {}", self.id, self.version_id).trim().to_string()
        }
    }
    fn major(&self) -> u32 {
        self.version_id.split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0)
    }
}

/// The value of an os-release line: quotes removed, backslash escapes resolved.
fn unquote(v: &str) -> String {
    let v = v.trim();
    let (body, quoted) = if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) { (&v[1..v.len() - 1], v.starts_with('"')) } else { (v, false) };
    if !quoted && !v.starts_with('\'') {
        return body.to_string();
    }
    let mut out = String::new();
    let mut it = body.chars();
    while let Some(c) = it.next() {
        if c == '\\' && quoted {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses /etc/os-release (or /usr/lib/os-release).
pub fn parse_os_release(text: &str) -> OsRelease {
    let mut r = OsRelease::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = unquote(v);
        match k.trim() {
            "ID" => r.id = v.to_lowercase(),
            "ID_LIKE" => r.id_like = v.split_whitespace().map(|s| s.to_lowercase()).collect(),
            "VERSION_ID" => r.version_id = v,
            "PRETTY_NAME" => r.pretty_name = v,
            "VERSION_CODENAME" if r.codename.is_empty() => r.codename = v,
            "UBUNTU_CODENAME" => r.codename = v,
            _ => {}
        }
    }
    r
}

/// The family of a distro, or why it is not supported.
pub fn family_of(os: &OsRelease) -> Result<Family, String> {
    let ids: Vec<&str> = std::iter::once(os.id.as_str()).chain(os.id_like.iter().map(String::as_str)).collect();
    let is = |names: &[&str]| ids.iter().any(|i| names.contains(i));
    let name = if os.id.is_empty() { "This system".to_string() } else { os.label() };
    if is(&["debian", "ubuntu"]) {
        let major = os.major();
        if os.id == "ubuntu" && major > 0 && major < 20 {
            return Err(format!("{name} is too old: Ubuntu 20.04 or newer is needed."));
        }
        if os.id == "debian" && major > 0 && major < 11 {
            return Err(format!("{name} is too old: Debian 11 or newer is needed."));
        }
        return Ok(Family::Debian);
    }
    if is(&["rhel", "centos", "almalinux", "rocky", "ol"]) && os.id != "fedora" {
        let major = os.major();
        if major > 0 && major < 8 {
            return Err(format!("{name} is too old: version 8 or newer (dnf) is needed."));
        }
        return Ok(Family::Rhel);
    }
    if is(&["arch", "cachyos", "endeavouros", "manjaro", "garuda"]) {
        return Ok(Family::Arch);
    }
    if os.id == "fedora" {
        return Err(format!("{name} is not supported: the templates cover Debian/Ubuntu, AlmaLinux/Rocky/RHEL 8+ and Arch/CachyOS (Fedora has no EPEL and other package names)."));
    }
    Err(format!("{name} is not supported: the templates cover Debian/Ubuntu, AlmaLinux/Rocky/RHEL 8+ and Arch/CachyOS."))
}

/// The bash function of the exported script that finds the family the same way.
pub const BASH_DETECT: &str = r#"nx_family() {
  local ids
  [ -r /etc/os-release ] || { echo unknown; return; }
  ids=" $(. /etc/os-release; echo "${ID:-} ${ID_LIKE:-}" | tr 'A-Z' 'a-z') "
  case "$ids" in
    *" debian "*|*" ubuntu "*) echo debian ;;
    *" fedora "*) case "$ids" in *" rhel "*|*" centos "*) echo rhel ;; *) echo unknown ;; esac ;;
    *" rhel "*|*" centos "*|*" almalinux "*|*" rocky "*|*" ol "*) echo rhel ;;
    *" arch "*|*" cachyos "*|*" endeavouros "*|*" manjaro "*|*" garuda "*) echo arch ;;
    *) echo unknown ;;
  esac
}"#;
