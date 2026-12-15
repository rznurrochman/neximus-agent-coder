//! Installing the root helper once: a root-owned copy in /usr/local/libexec (the AppImage's mount moves, so it never
//! runs from there) and a polkit action that lets the active local session run it without a password. The commands
//! are shown before they run (with sudo, in a terminal of the app); Uninstall removes both files.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::os::posix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const HELPER_PATH: &str = "/usr/local/libexec/neximus-guard-helper";
pub const POLICY_PATH: &str = "/usr/share/polkit-1/actions/io.neximus.guard-helper.policy";
pub const ACTION_ID: &str = "io.neximus.guard-helper";

pub fn policy_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE policyconfig PUBLIC "-//freedesktop//DTD PolicyKit Policy Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/PolicyKit/1/policyconfig.dtd">
<policyconfig>
  <vendor>Neximus Agent Coder</vendor>
  <action id="{ACTION_ID}">
    <description>Protect your desktop apps from the out-of-memory killer</description>
    <message>Neximus Guard wants to lower the OOM score of one of your own processes</message>
    <defaults>
      <allow_any>no</allow_any>
      <allow_inactive>no</allow_inactive>
      <allow_active>yes</allow_active>
    </defaults>
    <annotate key="org.freedesktop.policykit.exec.path">{HELPER_PATH}</annotate>
  </action>
</policyconfig>
"#
    )
}

pub fn shq(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// The program to copy: the small helper beside this binary (target/*/, the AppImage's usr/bin), else this binary
/// itself (it has the same `--guard-helper` mode).
pub fn helper_source() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    if let Some(dir) = exe.parent() {
        let small = dir.join("neximus-guard-helper");
        if small.nx_is_file() {
            return small;
        }
    }
    exe
}

/// The helper to install, checked and made readable for root: Err when only the whole app could be installed.
///
/// - Polkit allows the *path* of the helper, whatever its arguments: with the app binary copied there, anyone in the
///   session could run all of Neximus as root without a password. Only the small helper (which takes one command)
///   is installed.
/// - In an AppImage the helper sits on the user's FUSE mount, which root cannot read: it is copied to the user's
///   runtime folder first.
pub fn helper_for_install() -> Result<PathBuf, String> {
    let source = helper_source();
    if source.file_name().and_then(|n| n.to_str()) != Some("neximus-guard-helper") {
        return Err("The small guard helper (neximus-guard-helper) is not next to the app, so nothing was installed. Build it with `cargo build` (both programs), or use the AppImage.".into());
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.nx_is_dir()).unwrap_or_else(|| crate::store::data_dir().join("work"));
    crate::os::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let copy = dir.join("neximus-guard-helper.install");
    let _ = crate::os::fs::remove_file(&copy);
    crate::os::fs::copy(&source, &copy).map_err(|e| format!("Could not copy the helper to {}: {e}", copy.display()))?;
    Ok(copy)
}

/// The script run as root: copy the helper, write the policy. `set -e`: it stops at the first error.
pub fn install_script(source: &Path) -> String {
    format!(
        "set -e\numask 022\ninstall -d -o root -g root -m 0755 /usr/local/libexec\ninstall -o root -g root -m 0755 {src} {HELPER_PATH}\ninstall -d -m 0755 /usr/share/polkit-1/actions\ncat > {POLICY_PATH} <<'NEXIMUS_POLICY'\n{policy}NEXIMUS_POLICY\nchown root:root {POLICY_PATH}\nchmod 0644 {POLICY_PATH}\necho 'Neximus Guard helper installed.'\n",
        src = shq(&source.to_string_lossy()),
        policy = policy_xml()
    )
}

pub fn uninstall_script() -> String {
    format!("set -e\nrm -f {HELPER_PATH} {POLICY_PATH}\necho 'Neximus Guard helper removed.'\n")
}

/// What runs in the terminal: sudo with the script as one argument of sh (nothing is read from a file).
pub fn command(script: &str) -> (String, Vec<String>) {
    ("sudo".to_string(), vec!["sh".into(), "-c".into(), script.to_string()])
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Installed,
    Missing,
    /// one of the two files only
    Partial,
    /// not root's, or writable by others: never used
    Unsafe,
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Status::Installed => "installed",
            Status::Missing => "not installed",
            Status::Partial => "partly installed (install again)",
            Status::Unsafe => "UNSAFE: not owned by root or writable by others (not used; uninstall it)",
        }
    }
}

/// A file the helper may trust: a regular file of root's, not writable by group or others.
pub fn root_only(meta: &crate::os::fs::Metadata) -> bool {
    meta.nx_is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0
}

pub fn status_of(helper: &Path, policy: &Path) -> Status {
    let h = crate::os::fs::symlink_metadata(helper).ok();
    let p = crate::os::fs::symlink_metadata(policy).ok();
    match (h, p) {
        (None, None) => Status::Missing,
        (Some(h), Some(p)) => {
            if root_only(&h) && root_only(&p) {
                Status::Installed
            } else {
                Status::Unsafe
            }
        }
        (Some(h), None) if !root_only(&h) => Status::Unsafe,
        _ => Status::Partial,
    }
}

pub fn status() -> Status {
    status_of(Path::new(HELPER_PATH), Path::new(POLICY_PATH))
}

/// Lowers (or sets) the oom_score_adj of one of the user's processes through pkexec and the helper. Waits at most
/// `timeout`; a pkexec that asks for a password (polkit did not allow it) is ended and reported.
pub fn set_oom(pid: u32, value: i32, timeout: std::time::Duration) -> Result<(), String> {
    if status() != Status::Installed {
        return Err("the root helper is not installed".into());
    }
    let mut child = crate::os::process::Command::new("pkexec")
        .args(["--disable-internal-agent", HELPER_PATH, "--guard-helper", "set-oom", &pid.to_string(), &value.to_string()])
        .stdin(crate::os::process::Stdio::null())
        .stdout(crate::os::process::Stdio::null())
        .stderr(crate::os::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("pkexec: {e}"))?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                return match st.code() {
                    Some(0) => Ok(()),
                    Some(4) => Err("the process is gone".into()),
                    Some(126) | Some(127) => Err("polkit did not allow it (is the session active and local?)".into()),
                    Some(c) => {
                        let mut err = String::new();
                        if let Some(mut e) = child.stderr.take() {
                            use std::io::Read;
                            let _ = e.read_to_string(&mut err);
                        }
                        Err(format!("helper exit {c}: {}", err.trim()))
                    }
                    None => Err("pkexec ended by a signal".into()),
                };
            }
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("pkexec waited for a password: polkit did not allow it without one".into());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(30)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_quotes_and_policy() {
        let s = install_script(Path::new("/tmp/.mount_Nex it'x/usr/bin/neximus-guard-helper"));
        assert!(s.contains("install -o root -g root -m 0755 '/tmp/.mount_Nex it'\\''x/usr/bin/neximus-guard-helper' /usr/local/libexec/neximus-guard-helper"));
        assert!(s.starts_with("set -e\n"));
        assert!(s.contains("<allow_active>yes</allow_active>"));
        assert!(s.contains("<allow_any>no</allow_any>"));
        assert!(s.contains(&format!("<annotate key=\"org.freedesktop.policykit.exec.path\">{HELPER_PATH}</annotate>")));
        // the heredoc ends on its own line
        assert!(s.contains("</policyconfig>\nNEXIMUS_POLICY\n"));
        let (prog, args) = command(&s);
        assert_eq!(prog, "sudo");
        assert_eq!(args.len(), 3);
        assert!(uninstall_script().contains(&format!("rm -f {HELPER_PATH} {POLICY_PATH}")));
    }

    #[test]
    fn status_of_files() {
        let dir = std::env::temp_dir().join(format!("nx-guard-st-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        let (h, p) = (dir.join("h"), dir.join("p"));
        assert_eq!(status_of(&h, &p), Status::Missing);
        crate::os::fs::write(&p, "x").unwrap();
        assert_eq!(status_of(&h, &p), Status::Partial);
        crate::os::fs::write(&h, "x").unwrap();
        // our own files are not root's
        assert_eq!(status_of(&h, &p), Status::Unsafe);
        let _ = crate::os::fs::remove_dir_all(&dir);
        // a root-owned file of the system passes the check
        if let Ok(m) = crate::os::fs::metadata("/usr/bin/env") {
            assert!(root_only(&m));
        }
    }
}
