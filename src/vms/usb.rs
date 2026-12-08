//! The USB devices of a host, for passthrough to a VM (QEMU's usb-host device on the VM's xHCI controller), read
//! from /sys/bus/usb/devices with one shell script (the same on a server). Hubs are left out.
#![allow(dead_code)]
use super::host::Host;

#[derive(Clone, Debug, PartialEq)]
pub struct UsbDev {
    pub bus: u32,
    pub dev: u32,
    pub vendor: u16,
    pub product: u16,
    /// "Logitech USB Receiver", or "046d:c52b" when the device names nothing
    pub name: String,
    pub hub: bool,
    /// the sysfs name: "1-4", "usb1" for a root hub
    pub path: String,
}

impl UsbDev {
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor, self.product)
    }

    /// /dev/bus/usb/BBB/DDD
    pub fn node(&self) -> String {
        format!("/dev/bus/usb/{:03}/{:03}", self.bus, self.dev)
    }
}

pub const SCRIPT: &str = r#"for d in /sys/bus/usb/devices/*; do [ -r "$d/idVendor" ] || continue; printf '@@ %s\n' "${d##*/}"; for f in busnum devnum idVendor idProduct manufacturer product bDeviceClass speed; do printf '%s=%s\n' "$f" "$(cat "$d/$f" 2>/dev/null)"; done; done"#;

/// The devices of the script's output, hubs included (marked), in bus and device order.
pub fn parse(text: &str) -> Vec<UsbDev> {
    let mut out = Vec::new();
    for block in text.split("@@ ").skip(1) {
        let mut lines = block.lines();
        let path = lines.next().unwrap_or("").trim().to_string();
        let (mut bus, mut dev, mut vendor, mut product) = (0u32, 0u32, None, None);
        let (mut manufacturer, mut name, mut class) = (String::new(), String::new(), String::new());
        for l in lines {
            let Some((k, v)) = l.split_once('=') else { continue };
            let v = v.trim();
            match k {
                "busnum" => bus = v.parse().unwrap_or(0),
                "devnum" => dev = v.parse().unwrap_or(0),
                "idVendor" => vendor = u16::from_str_radix(v, 16).ok(),
                "idProduct" => product = u16::from_str_radix(v, 16).ok(),
                "manufacturer" => manufacturer = v.to_string(),
                "product" => name = v.to_string(),
                "bDeviceClass" => class = v.to_string(),
                _ => {}
            }
        }
        let (Some(vendor), Some(product)) = (vendor, product) else { continue };
        let hub = vendor == 0x1d6b || class == "09" || path.starts_with("usb");
        let label = match (manufacturer.is_empty(), name.is_empty()) {
            (_, false) if manufacturer.is_empty() || name.to_lowercase().starts_with(&manufacturer.to_lowercase()) => name,
            (false, false) => format!("{manufacturer} {name}"),
            (false, true) => manufacturer,
            (true, true) => format!("{vendor:04x}:{product:04x}"),
            (true, false) => name,
        };
        out.push(UsbDev { bus, dev, vendor, product, name: label, hub, path });
    }
    out.sort_by_key(|d| (d.hub, d.bus, d.dev));
    out
}

/// The devices that can be passed to a VM (no hubs).
pub fn list(host: &Host) -> Vec<UsbDev> {
    match host.sh(SCRIPT) {
        Ok(o) => parse(&o.stdout).into_iter().filter(|d| !d.hub).collect(),
        Err(_) => Vec::new(),
    }
}

/// QEMU (run as the user) can open the device.
pub fn accessible(host: &Host, dev: &UsbDev) -> bool {
    let n = dev.node();
    host.run(&["test".into(), "-r".into(), n.clone(), "-a".into(), "-w".into(), n]).map(|o| o.ok()).unwrap_or(false)
}

/// What to do when QEMU cannot open the device.
pub fn access_hint(dev: &UsbDev) -> String {
    format!(
        "QEMU runs as you and cannot open {node}. Give your user access with a udev rule, then unplug the device and plug it in again:\n\n\
echo 'SUBSYSTEM==\"usb\", ATTR{{idVendor}}==\"{v:04x}\", ATTR{{idProduct}}==\"{p:04x}\", MODE=\"0660\", TAG+=\"uaccess\"' | sudo tee /etc/udev/rules.d/50-neximus-vm.rules\n\
sudo udevadm control --reload-rules",
        node = dev.node(),
        v = dev.vendor,
        p = dev.product
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        let t = "@@ 3-10\nbusnum=3\ndevnum=4\nidVendor=0bda\nidProduct=d922\nmanufacturer=Realtek\nproduct=Bluetooth Radio\nbDeviceClass=e0\nspeed=12\n\
@@ 3-9\nbusnum=3\ndevnum=2\nidVendor=174f\nidProduct=1826\nmanufacturer=\nproduct=\nbDeviceClass=ef\nspeed=480\n\
@@ usb1\nbusnum=1\ndevnum=1\nidVendor=1d6b\nidProduct=0002\nmanufacturer=Linux 6.1 xhci-hcd\nproduct=xHCI Host Controller\nbDeviceClass=09\nspeed=480\n\
@@ 1-4\nbusnum=1\ndevnum=5\nidVendor=046d\nidProduct=c52b\nmanufacturer=Logitech\nproduct=USB Receiver\nbDeviceClass=00\n\
@@ 1-2\nbusnum=1\ndevnum=3\nidVendor=05e3\nidProduct=0610\nmanufacturer=GenesysLogic\nproduct=USB2.1 Hub\nbDeviceClass=09\n";
        let l = parse(t);
        assert_eq!(l.len(), 5);
        assert_eq!(l[0].name, "Logitech USB Receiver");
        assert_eq!(l[0].id(), "046d:c52b");
        assert_eq!(l[0].node(), "/dev/bus/usb/001/005");
        assert_eq!(l[1].name, "174f:1826");
        assert_eq!(l[2].name, "Realtek Bluetooth Radio");
        assert!(l[3].hub && l[4].hub);
        assert!(access_hint(&l[0]).contains(r#"ATTR{idVendor}=="046d", ATTR{idProduct}=="c52b""#));
    }

    #[test]
    fn this_machine() {
        // the script runs and every device it finds parses (there may be none in a container)
        let o = Host::Local.sh(SCRIPT).unwrap();
        let all = parse(&o.stdout);
        assert_eq!(all.len(), o.stdout.matches("@@ ").count());
    }
}
