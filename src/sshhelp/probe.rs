//! What a server has, read in one short command when its Help panel opens: the distro (family and name), which of
//! the programs the snippets need exist, and whether the login is root or may use sudo. The panel warns before it
//! sends a command whose program is missing or that needs a root the login cannot get.
use super::Family;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default)]
pub struct Probe {
    pub family: Family,
    /// PRETTY_NAME of /etc/os-release
    pub pretty: String,
    pub user: String,
    pub root: bool,
    /// a sudo command exists
    pub sudo: bool,
    /// sudo works without a password (sudo -n true)
    pub sudo_nopass: bool,
    /// the programs found
    pub has: BTreeSet<String>,
    /// the programs that were looked for
    pub asked: BTreeSet<String>,
}

/// Only names that are safe inside the script.
fn safe(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
}

/// The probe script (POSIX sh, read-only) for these programs.
pub fn script(programs: &[String]) -> String {
    let list: Vec<&str> = programs.iter().map(String::as_str).filter(|p| safe(p)).collect();
    format!(
        r#"cat /etc/os-release 2>/dev/null | sed 's/^/os:/'
echo "user=$(id -un 2>/dev/null)"
[ "$(id -u 2>/dev/null)" = 0 ] && echo root=1
command -v sudo >/dev/null 2>&1 && echo sudo=1
sudo -n true >/dev/null 2>&1 && echo sudo_nopass=1
PATH="$PATH:/usr/sbin:/sbin"
for p in {}; do command -v "$p" >/dev/null 2>&1 && echo "has=$p"; done
true"#,
        if list.is_empty() { "true".to_string() } else { list.join(" ") }
    )
}

/// Reads the output of `script`.
pub fn parse(out: &str, asked: &[String]) -> Probe {
    let mut os = String::new();
    let mut p = Probe { asked: asked.iter().filter(|a| safe(a)).cloned().collect(), ..Default::default() };
    for line in out.lines() {
        if let Some(l) = line.strip_prefix("os:") {
            os.push_str(l);
            os.push('\n');
        } else if let Some(v) = line.strip_prefix("user=") {
            p.user = v.trim().to_string();
        } else if line.trim() == "root=1" {
            p.root = true;
        } else if line.trim() == "sudo=1" {
            p.sudo = true;
        } else if line.trim() == "sudo_nopass=1" {
            p.sudo_nopass = true;
        } else if let Some(v) = line.strip_prefix("has=") {
            p.has.insert(v.trim().to_string());
        }
    }
    p.family = Family::from_os_release(&os);
    p.pretty = crate::views::help::helpcore::distro::parse(&os).pretty;
    if os.trim().is_empty() {
        p.pretty.clear();
    }
    p
}

/// What may go wrong when a command that needs `needs` (and root when `sudo`) is sent: the missing programs, and
/// "root" when the login is not root and has no sudo. Programs that were not looked for are not reported.
pub fn problems(p: &Probe, needs: &[String], sudo: bool) -> Vec<String> {
    let mut out: Vec<String> = needs.iter().filter(|n| p.asked.contains(*n) && !p.has.contains(*n)).cloned().collect();
    if sudo && !p.root && !p.sudo && !p.user.is_empty() {
        out.push("sudo".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_probe() {
        let asked = vec!["docker".to_string(), "ufw".to_string(), "bad;name".to_string()];
        let s = script(&asked);
        assert!(s.contains("for p in docker ufw;"));
        assert!(!s.contains("bad;name"));
        let out = "os:NAME=\"Ubuntu\"\nos:ID=ubuntu\nos:ID_LIKE=debian\nos:PRETTY_NAME=\"Ubuntu 24.04 LTS\"\nuser=deploy\nsudo=1\nhas=ufw\n";
        let p = parse(out, &asked);
        assert_eq!(p.family, Family::Debian);
        assert_eq!(p.pretty, "Ubuntu 24.04 LTS");
        assert_eq!(p.user, "deploy");
        assert!(!p.root && p.sudo && !p.sudo_nopass);
        assert_eq!(problems(&p, &["docker".into(), "ufw".into(), "ss".into()], true), vec!["docker"]);
        let none = parse("user=x\n", &[]);
        assert_eq!(problems(&none, &[], true), vec!["sudo"]);
        assert!(none.pretty.is_empty());
    }
}
