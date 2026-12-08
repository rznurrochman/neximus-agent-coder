//! Virtual machines: the saved definitions ("vms" collection), QEMU run by Neximus (command line, QMP, the pidfile
//! and sockets that let a restarted Neximus find its VMs again), libvirt through virsh, the hosts (this machine or a
//! saved SSH server), a VNC client and its widget, the serial console, disks (qemu-img, else a qcow2 writer and QEMU
//! itself), cloud-init seeds, USB devices, live stats and image downloads. src/views/vms.rs builds the menu on it.
//! avd/ is the AVD Manager's backend (Android emulators on this machine).
pub mod avd;
pub mod cloudinit;
pub mod def;
pub mod display;
pub mod host;
pub mod img;
pub mod keys;
pub mod libvirt;
pub mod qemu;
pub mod qmp;
pub mod rfb;
pub mod serial;
pub mod stats;
pub mod templates;
pub mod usb;

/// A word for a POSIX shell: quoted when it needs it.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,@+%".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A command line for a POSIX shell.
pub fn sh_join(words: &[String]) -> String {
    words.iter().map(|w| sh_quote(w)).collect::<Vec<_>>().join(" ")
}

/// Splits a command line typed by the user (quotes and backslashes as a shell does, no expansions).
pub fn sh_split(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('\'') => cur.push(c),
            Some(_) if c == '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                has = true;
            }
            None if c == '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            None if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            None => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 1536 → "1.5 GiB" (from MiB), sizes in bytes with `bytes`.
pub fn bytes(n: f64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n.max(0.0);
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", units[i])
    } else if v >= 100.0 {
        format!("{v:.0} {}", units[i])
    } else {
        format!("{v:.1} {}", units[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("abc/d.e"), "abc/d.e");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_split(r#"-a "b c" 'd e' f\ g"#), vec!["-a", "b c", "d e", "f g"]);
        assert_eq!(sh_split(r#"x "" y"#), vec!["x", "", "y"]);
        assert_eq!(bytes(1536.0 * 1024.0 * 1024.0), "1.5 GiB");
    }
}
