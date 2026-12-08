//! Which Linux this is (from /etc/os-release), its package manager, the AUR helper on Arch, and the GPU vendors (for
//! the Vulkan driver to install).
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// Arch, CachyOS, Manjaro, EndeavourOS...: pacman (+ yay / paru for the AUR)
    Arch,
    /// Debian, Ubuntu, Mint, Pop!_OS...: apt
    Debian,
    /// Fedora, RHEL, CentOS Stream, Rocky, Alma: dnf
    Fedora,
    /// openSUSE, SLES: zypper
    Suse,
    Unknown,
}

impl Family {
    pub fn manager(self) -> &'static str {
        match self {
            Family::Arch => "pacman",
            Family::Debian => "apt",
            Family::Fedora => "dnf",
            Family::Suse => "zypper",
            Family::Unknown => "",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Family::Arch => "Arch",
            Family::Debian => "Debian / Ubuntu",
            Family::Fedora => "Fedora / RHEL",
            Family::Suse => "openSUSE",
            Family::Unknown => "?",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gpu {
    Amd,
    Intel,
    Nvidia,
}

#[derive(Clone, Debug)]
pub struct Distro {
    pub pretty: String,
    pub family: Family,
    /// yay or paru, when installed (Arch family only)
    pub aur_helper: Option<String>,
    pub gpus: Vec<Gpu>,
    /// XDG_CURRENT_DESKTOP, lower case
    pub desktop: String,
}

impl Distro {
    /// A distro of a family, for tests and the install previews per family.
    pub fn of(family: Family) -> Distro {
        Distro { pretty: String::new(), family, aur_helper: None, gpus: vec![], desktop: String::new() }
    }
}

/// The value of KEY=VALUE lines of an os-release file, quotes removed.
fn value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.trim().split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').trim_matches('\'').to_string())
    })
}

pub fn family_of(id: &str, like: &[String]) -> Family {
    let pick = |s: &str| -> Option<Family> {
        let s = s.to_lowercase();
        Some(match s.as_str() {
            "arch" | "archarm" | "cachyos" | "manjaro" | "manjaro-arm" | "endeavouros" | "garuda" | "artix" | "arcolinux" | "rebornos" | "steamos" => Family::Arch,
            "debian" | "ubuntu" | "linuxmint" | "mint" | "pop" | "elementary" | "zorin" | "kali" | "raspbian" | "neon" | "deepin" | "mx" | "tuxedo" => Family::Debian,
            "fedora" | "rhel" | "centos" | "rocky" | "almalinux" | "nobara" | "ultramarine" | "ol" => Family::Fedora,
            "suse" | "sles" | "sled" | "opensuse" | "opensuse-tumbleweed" | "opensuse-leap" | "opensuse-slowroll" | "opensuse-microos" => Family::Suse,
            _ if s.starts_with("opensuse") => Family::Suse,
            _ => return None,
        })
    };
    pick(id).or_else(|| like.iter().find_map(|l| pick(l))).unwrap_or(Family::Unknown)
}

/// Reads the text of an os-release file.
pub fn parse(text: &str) -> Distro {
    let id = value(text, "ID").unwrap_or_default();
    let like: Vec<String> = value(text, "ID_LIKE").unwrap_or_default().split_whitespace().map(String::from).collect();
    let pretty = value(text, "PRETTY_NAME").or_else(|| value(text, "NAME")).unwrap_or_else(|| if id.is_empty() { "Linux".into() } else { id.clone() });
    let family = family_of(&id, &like);
    Distro { pretty, family, aur_helper: None, gpus: vec![], desktop: String::new() }
}

/// The GPU vendors of /sys/class/drm/card*/device/vendor.
fn gpus() -> Vec<Gpu> {
    let mut out = Vec::new();
    let Ok(rd) = crate::os::fs::read_dir("/sys/class/drm") else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let v = crate::os::fs::read_to_string(e.path().join("device/vendor")).unwrap_or_default();
        let g = match v.trim() {
            "0x1002" => Gpu::Amd,
            "0x8086" => Gpu::Intel,
            "0x10de" => Gpu::Nvidia,
            _ => continue,
        };
        if !out.contains(&g) {
            out.push(g);
        }
    }
    out
}

/// This machine.
pub fn detect() -> Distro {
    let text = ["/etc/os-release", "/usr/lib/os-release"].iter().find_map(|p| crate::os::fs::read_to_string(Path::new(p)).ok()).unwrap_or_default();
    let mut d = parse(&text);
    if d.family == Family::Arch {
        d.aur_helper = ["paru", "yay"].iter().find(|h| crate::agents::which(h).is_some()).map(|h| h.to_string());
    }
    d.gpus = gpus();
    d.desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families() {
        let cachy = parse("NAME=\"CachyOS Linux\"\nPRETTY_NAME=\"CachyOS\"\nID=cachyos\nID_LIKE=arch\n");
        assert_eq!(cachy.family, Family::Arch);
        assert_eq!(cachy.pretty, "CachyOS");
        assert_eq!(parse("ID=manjaro\nID_LIKE=arch\n").family, Family::Arch);
        assert_eq!(parse("ID=endeavouros\n").family, Family::Arch);
        assert_eq!(parse("ID=ubuntu\nID_LIKE=debian\n").family, Family::Debian);
        assert_eq!(parse("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n").family, Family::Debian);
        assert_eq!(parse("ID=pop\nID_LIKE=\"ubuntu debian\"\n").family, Family::Debian);
        assert_eq!(parse("ID=debian\n").family, Family::Debian);
        assert_eq!(parse("ID=fedora\n").family, Family::Fedora);
        assert_eq!(parse("ID=\"rhel\"\nID_LIKE=\"fedora\"\n").family, Family::Fedora);
        assert_eq!(parse("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n").family, Family::Fedora);
        assert_eq!(parse("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n").family, Family::Suse);
        assert_eq!(parse("ID=\"opensuse-leap\"\n").family, Family::Suse);
        // an unknown id that names a known family in ID_LIKE
        assert_eq!(parse("ID=mydistro\nID_LIKE=arch\n").family, Family::Arch);
        assert_eq!(parse("ID=nixos\n").family, Family::Unknown);
        assert_eq!(parse("").family, Family::Unknown);
    }
}
