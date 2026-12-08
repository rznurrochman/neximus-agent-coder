//! A VM as saved in the "vms" collection of the store (JSON, camelCase), and where its files are.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const COLLECTION: &str = "vms";

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Disk {
    /// absolute path (on the VM's host)
    pub path: String,
    /// qcow2 | raw
    pub format: String,
    /// virtio | sata | nvme
    pub bus: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Forward {
    /// tcp | udp
    pub proto: String,
    pub host_port: u16,
    pub guest_port: u16,
    /// the host address it listens on (127.0.0.1 unless the user opens it to the network)
    pub host_addr: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Share {
    /// the folder of the host
    pub path: String,
    /// the mount tag the guest mounts
    pub tag: String,
    /// where the guest mounts it (cloud-init VMs mount it there by themselves)
    pub mount: String,
    pub readonly: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct VmDef {
    pub id: String,
    pub name: String,
    /// "" = this machine, else the id of a saved server ("servers")
    pub host: String,
    pub arch: String,
    pub cpus: u32,
    /// MiB
    pub memory: u32,
    pub disks: Vec<Disk>,
    /// the ISO in the CD drive ("" = empty)
    pub cdrom: String,
    /// bios | uefi
    pub firmware: String,
    pub secure_boot: bool,
    pub tpm: bool,
    pub machine: String,
    /// nat | bridge | none
    pub network: String,
    pub bridge: String,
    /// virtio | e1000e | "" (virtio, e1000e for Windows: it has no virtio driver of its own)
    pub nic: String,
    pub mac: String,
    pub port_forwards: Vec<Forward>,
    pub shared_folders: Vec<Share>,
    /// std | virtio | qxl | none
    pub display: String,
    pub autostart: bool,
    /// linux | windows | other
    pub os: String,
    /// the cloud-init seed ISO (templates)
    pub seed: String,
    /// the user of the guest for SSH (cloud-init templates set it)
    pub ssh_user: String,
    pub template: String,
    /// more qemu arguments, as typed
    pub extra_args: String,
    pub notes: String,
    pub created_at: String,
}

impl Default for VmDef {
    fn default() -> Self {
        VmDef {
            id: String::new(),
            name: String::new(),
            host: String::new(),
            arch: "x86_64".into(),
            cpus: 2,
            memory: 2048,
            disks: Vec::new(),
            cdrom: String::new(),
            firmware: "bios".into(),
            secure_boot: false,
            tpm: false,
            machine: "q35".into(),
            network: "nat".into(),
            bridge: "br0".into(),
            nic: String::new(),
            mac: String::new(),
            port_forwards: Vec::new(),
            shared_folders: Vec::new(),
            display: "std".into(),
            autostart: false,
            os: "linux".into(),
            seed: String::new(),
            ssh_user: String::new(),
            template: String::new(),
            extra_args: String::new(),
            notes: String::new(),
            created_at: String::new(),
        }
    }
}

impl VmDef {
    pub fn from_json(v: &Value) -> Option<VmDef> {
        let d: VmDef = serde_json::from_value(v.clone()).ok()?;
        (!d.id.is_empty()).then_some(d)
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// The forwarded host port of the guest's SSH (guest port 22).
    pub fn ssh_port(&self) -> Option<u16> {
        self.port_forwards.iter().find(|f| f.guest_port == 22 && f.proto != "udp").map(|f| f.host_port)
    }

    /// What is wrong with it, before it is saved or started.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the VM a name.".into());
        }
        if !(1..=256).contains(&self.cpus) {
            return Err("CPUs: 1 to 256.".into());
        }
        if !(64..=4 * 1024 * 1024).contains(&self.memory) {
            return Err("Memory: at least 64 MiB.".into());
        }
        let mut ports = std::collections::HashSet::new();
        for f in &self.port_forwards {
            if f.host_port == 0 || f.guest_port == 0 {
                return Err("A port forward needs a host port and a guest port.".into());
            }
            if !ports.insert((f.proto.clone(), f.host_port)) {
                return Err(format!("Host port {} is forwarded twice.", f.host_port));
            }
        }
        let mut tags = std::collections::HashSet::new();
        for s in &self.shared_folders {
            if s.path.trim().is_empty() {
                return Err("A shared folder needs a folder of the host.".into());
            }
            if s.tag.is_empty() || s.tag.len() > 31 || !s.tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                return Err(format!("Mount tag \"{}\": 1 to 31 letters, digits, _ or -.", s.tag));
            }
            if !tags.insert(s.tag.clone()) {
                return Err(format!("Mount tag \"{}\" is used twice.", s.tag));
            }
        }
        Ok(())
    }
}

/// A MAC address in QEMU's range (52:54:00), the same for an id each time.
pub fn mac_for(id: &str) -> String {
    let h = id.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    format!("52:54:00:{:02x}:{:02x}:{:02x}", (h >> 16) as u8, (h >> 8) as u8, h as u8)
}

/// A mount tag from a folder name ("my project" → "my_project").
pub fn tag_for(path: &str, taken: &[String]) -> String {
    let base: String = std::path::Path::new(path.trim_end_matches('/'))
        .file_name()
        .map(|n| n.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect())
        .unwrap_or_default();
    let base = if base.is_empty() { "share".to_string() } else { base.chars().take(24).collect() };
    let mut tag = base.clone();
    let mut n = 2;
    while taken.contains(&tag) {
        tag = format!("{base}{n}");
        n += 1;
    }
    tag
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip_and_defaults() {
        let v = serde_json::json!({"id": "a1", "name": "web", "memory": 4096, "portForwards": [{"proto": "tcp", "hostPort": 2222, "guestPort": 22}]});
        let d = VmDef::from_json(&v).unwrap();
        assert_eq!(d.cpus, 2);
        assert_eq!(d.memory, 4096);
        assert_eq!(d.firmware, "bios");
        assert_eq!(d.ssh_port(), Some(2222));
        let back = d.to_json();
        assert_eq!(back["portForwards"][0]["hostPort"], 2222);
        assert_eq!(back["createdAt"], "");
        assert!(VmDef::from_json(&serde_json::json!({"name": "x"})).is_none());
    }

    #[test]
    fn validation() {
        let mut d = VmDef { id: "x".into(), name: "x".into(), ..Default::default() };
        assert!(d.validate().is_ok());
        d.port_forwards = vec![Forward { proto: "tcp".into(), host_port: 80, guest_port: 80, host_addr: String::new() }; 2];
        assert!(d.validate().is_err());
        d.port_forwards.clear();
        d.shared_folders.push(Share { path: "/a".into(), tag: "bad tag".into(), ..Default::default() });
        assert!(d.validate().is_err());
    }

    #[test]
    fn macs_and_tags() {
        assert_eq!(mac_for("abc"), mac_for("abc"));
        assert!(mac_for("abc").starts_with("52:54:00:"));
        assert_eq!(tag_for("/home/u/my project/", &[]), "my_project");
        assert_eq!(tag_for("/x/src", &["src".into()]), "src2");
    }
}
