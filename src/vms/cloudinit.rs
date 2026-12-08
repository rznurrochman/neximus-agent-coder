//! The cloud-init seed of the templates (NoCloud): user-data (the user, its password or SSH keys, the hostname,
//! packages, the shared folders to mount), meta-data and network-config, written into <vm>/seed/ on the VM's host.
//! With xorriso, genisoimage or mkisofs they become seed.iso (volume "cidata"); without one the folder itself is
//! given to QEMU as a FAT drive labelled "cidata" (vvfat), which cloud-init finds the same way.
#![allow(dead_code)]
#[allow(unused_imports)]
use crate::os::NxPath;
use super::host::{Caps, Host};

pub fn install_hint() -> &'static str {
    "sudo pacman -S cdrtools (or xorriso)"
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seed {
    pub hostname: String,
    pub user: String,
    /// "" = no password (SSH keys only)
    pub password: String,
    pub ssh_keys: Vec<String>,
    pub packages: Vec<String>,
    /// (mount tag, mount point in the guest, virtiofs | 9p)
    pub mounts: Vec<(String, String, String)>,
    pub runcmd: Vec<String>,
    /// the MAC of the VM's NIC: network-config matches it (DHCP); "" = no network-config (cloud-init's fallback:
    /// DHCP on the first NIC)
    pub mac: String,
}

/// A YAML scalar that is always read as this exact string: a double-quoted YAML string is a superset of a JSON
/// string, so JSON escaping (quotes, backslashes, control characters, newlines) is safe.
pub fn yaml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn yaml_list(items: &[String], indent: &str) -> String {
    items.iter().map(|i| format!("{indent}- {}\n", yaml_str(i))).collect()
}

/// A mount point usable in /etc/fstab (spaces and tabs escaped as fstab wants).
fn fstab_path(p: &str) -> String {
    p.replace('\\', "\\134").replace(' ', "\\040").replace('\t', "\\011")
}

pub fn user_data(s: &Seed) -> String {
    let user = if s.user.trim().is_empty() { "user" } else { s.user.trim() };
    let mut y = String::from("#cloud-config\n");
    if !s.hostname.is_empty() {
        y.push_str(&format!("hostname: {}\npreserve_hostname: false\n", yaml_str(&s.hostname)));
    }
    y.push_str("users:\n");
    y.push_str(&format!("  - name: {}\n", yaml_str(user)));
    y.push_str("    sudo: \"ALL=(ALL) NOPASSWD:ALL\"\n");
    y.push_str("    groups: users\n");
    y.push_str("    shell: /bin/bash\n");
    y.push_str(&format!("    lock_passwd: {}\n", if s.password.is_empty() { "true" } else { "false" }));
    let keys: Vec<String> = s.ssh_keys.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
    if !keys.is_empty() {
        y.push_str("    ssh_authorized_keys:\n");
        y.push_str(&yaml_list(&keys, "      "));
    }
    if !s.password.is_empty() {
        y.push_str("chpasswd:\n  expire: false\n  users:\n");
        y.push_str(&format!("    - name: {}\n      password: {}\n      type: text\n", yaml_str(user), yaml_str(&s.password)));
        y.push_str("ssh_pwauth: true\n");
    }
    let packages: Vec<String> = s.packages.iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    if !packages.is_empty() {
        y.push_str("package_update: true\npackages:\n");
        y.push_str(&yaml_list(&packages, "  "));
    }
    // the shared folders: an fstab line each (nofail: a boot without the share still works), mounted now
    let mut cmds: Vec<Vec<String>> = Vec::new();
    for (tag, mount, kind) in &s.mounts {
        let m = fstab_path(mount);
        let line = super::qemu::fstab_line(if kind == "virtiofs" { "virtiofs" } else { "9p" }, tag, &m);
        let script = format!(
            "mkdir -p {q} && (grep -qsF {l} /etc/fstab || printf '%s\\n' {l} >> /etc/fstab) && (mountpoint -q {q} || mount {q} || true)",
            q = super::sh_quote(mount),
            l = super::sh_quote(&line)
        );
        cmds.push(vec!["sh".into(), "-c".into(), script]);
    }
    for c in &s.runcmd {
        if !c.trim().is_empty() {
            cmds.push(vec!["sh".into(), "-c".into(), c.clone()]);
        }
    }
    if !cmds.is_empty() {
        y.push_str("runcmd:\n");
        for c in cmds {
            y.push_str(&format!("  - [{}]\n", c.iter().map(|w| yaml_str(w)).collect::<Vec<_>>().join(", ")));
        }
    }
    y
}

pub fn meta_data(instance_id: &str, hostname: &str) -> String {
    let mut m = format!("instance-id: {}\n", yaml_str(instance_id));
    if !hostname.is_empty() {
        m.push_str(&format!("local-hostname: {}\n", yaml_str(hostname)));
    }
    m
}

/// Network config v2: DHCP on the NIC with this MAC (matching by MAC works with netplan, networkd,
/// NetworkManager and sysconfig, unlike name globs).
pub fn network_config(mac: &str) -> String {
    format!("version: 2\nethernets:\n  nic0:\n    match:\n      macaddress: {}\n    dhcp4: true\n    dhcp6: true\n", yaml_str(&mac.to_lowercase()))
}

/// The SSH public keys of this user (~/.ssh/*.pub), ed25519 first.
pub fn local_ssh_keys() -> Vec<String> {
    let dir = crate::store::home().join(".ssh");
    let mut keys: Vec<(u8, String)> = Vec::new();
    for e in crate::os::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("pub") {
            continue;
        }
        let Ok(text) = crate::os::fs::read_to_string(&p) else { continue };
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') || l.split_whitespace().count() < 2 {
                continue;
            }
            let rank = if l.starts_with("ssh-ed25519") || l.starts_with("sk-ssh-ed25519") {
                0
            } else if l.starts_with("ecdsa") || l.starts_with("sk-ecdsa") {
                1
            } else if l.starts_with("ssh-rsa") {
                2
            } else {
                3
            };
            if !keys.iter().any(|(_, k)| k == l) {
                keys.push((rank, l.to_string()));
            }
        }
    }
    keys.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    keys.into_iter().map(|(_, k)| k).collect()
}

/// Writes the seed of a VM on its host: returns seed.iso, or the seed folder when no ISO tool is installed (the
/// caller gives it to QEMU as a vvfat drive labelled "cidata").
pub fn build(host: &Host, caps: &Caps, s: &Seed, instance_id: &str, vm_dir: &str) -> Result<String, String> {
    let dir = format!("{}/seed", vm_dir.trim_end_matches('/'));
    host.mkdir(&dir)?;
    host.write_file(&format!("{dir}/user-data"), user_data(s).as_bytes())?;
    host.write_file(&format!("{dir}/meta-data"), meta_data(instance_id, &s.hostname).as_bytes())?;
    let mut files = vec![format!("{dir}/user-data"), format!("{dir}/meta-data")];
    let net = format!("{dir}/network-config");
    if s.mac.is_empty() {
        host.remove(&net);
    } else {
        host.write_file(&net, network_config(&s.mac).as_bytes())?;
        files.push(net);
    }
    let Some(tool) = caps.iso_tool() else { return Ok(dir) };
    let iso = format!("{}/seed.iso", vm_dir.trim_end_matches('/'));
    host.remove(&iso);
    let program = caps.bin(tool).unwrap_or(tool).to_string();
    let mut argv = vec![program];
    if tool == "xorriso" {
        argv.extend(["-as".into(), "mkisofs".into()]);
    }
    argv.extend(["-quiet".into(), "-output".into(), iso.clone(), "-volid".into(), "cidata".into(), "-joliet".into(), "-rock".into()]);
    argv.extend(files);
    let o = host.run(&argv)?;
    if !o.ok() {
        return Err(format!("{tool} could not write the seed ISO: {}", o.error()));
    }
    Ok(iso)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(yaml_str("plain"), "\"plain\"");
        assert_eq!(yaml_str("a: b # c"), "\"a: b # c\"");
        assert_eq!(yaml_str("say \"hi\"\\"), r#""say \"hi\"\\""#);
        assert_eq!(yaml_str("two\nlines"), "\"two\\nlines\"");
        assert_eq!(yaml_str("tab\tbell\u{7}"), "\"tab\\tbell\\u0007\"");
        assert_eq!(fstab_path("/mnt/my share"), "/mnt/my\\040share");
    }

    #[test]
    fn user_data_with_everything() {
        let s = Seed {
            hostname: "web-1".into(),
            user: "ubuntu".into(),
            password: "p: #\"x".into(),
            ssh_keys: vec!["ssh-ed25519 AAAA me@pc".into(), " ".into()],
            packages: vec!["htop".into()],
            mounts: vec![("proj".into(), "/mnt/proj".into(), "9p".into()), ("data".into(), "/srv/data".into(), "virtiofs".into())],
            runcmd: vec!["echo done > /tmp/x".into()],
            mac: String::new(),
        };
        let y = user_data(&s);
        assert!(y.starts_with("#cloud-config\n"));
        assert!(y.contains("hostname: \"web-1\"\n"));
        assert!(y.contains("  - name: \"ubuntu\"\n    sudo: \"ALL=(ALL) NOPASSWD:ALL\"\n"));
        assert!(y.contains("    lock_passwd: false\n"));
        assert!(y.contains("    ssh_authorized_keys:\n      - \"ssh-ed25519 AAAA me@pc\"\n"));
        assert!(!y.contains("- \" \""));
        assert!(y.contains("chpasswd:\n  expire: false\n  users:\n    - name: \"ubuntu\"\n      password: \"p: #\\\"x\"\n      type: text\n"));
        assert!(y.contains("ssh_pwauth: true\n"));
        assert!(y.contains("package_update: true\npackages:\n  - \"htop\"\n"));
        assert!(y.contains("proj /mnt/proj 9p trans=virtio,version=9p2000.L,msize=262144,nofail 0 0"));
        assert!(y.contains("data /srv/data virtiofs defaults,nofail 0 0"));
        assert!(y.contains("  - [\"sh\", \"-c\", \"echo done > /tmp/x\"]\n"));
        // every line of the document is a key, a list item or the header (no broken quoting)
        for line in y.lines() {
            let t = line.trim_start();
            assert!(t.starts_with('#') || t.starts_with("- ") || t.contains(": ") || t.ends_with(':'), "{line}");
        }
    }

    #[test]
    fn keys_only_and_meta() {
        let s = Seed { user: "debian".into(), ssh_keys: vec!["ssh-rsa AAA".into()], ..Default::default() };
        let y = user_data(&s);
        assert!(y.contains("lock_passwd: true"));
        assert!(!y.contains("chpasswd"));
        assert!(!y.contains("ssh_pwauth"));
        assert!(!y.contains("runcmd"));
        assert!(!y.contains("hostname"));
        assert_eq!(meta_data("vm-1", "web"), "instance-id: \"vm-1\"\nlocal-hostname: \"web\"\n");
        assert!(network_config("52:54:00:AB:cd:01").contains("macaddress: \"52:54:00:ab:cd:01\"\n    dhcp4: true"));
    }

    #[test]
    fn build_without_iso_tool() {
        let dir = format!("/tmp/nxb-ci-{}", std::process::id());
        let caps = Caps::default();
        let s = Seed { user: "arch".into(), mac: "52:54:00:00:00:01".into(), ..Default::default() };
        let out = build(&Host::Local, &caps, &s, "i-1", &dir).unwrap();
        assert_eq!(out, format!("{dir}/seed"));
        assert!(crate::os::fs::read_to_string(format!("{dir}/seed/user-data")).unwrap().contains("\"arch\""));
        assert!(std::path::Path::new(&format!("{dir}/seed/network-config")).nx_exists());
        crate::os::fs::remove_dir_all(&dir).unwrap();
    }
}
