//! Disk images: create, inspect, resize, convert and snapshot qcow2 / raw files. qemu-img does it when the host has
//! it; without it a qcow2 image is written here (an empty qcow2 v3: header, refcount table and block, L1 table),
//! its header and snapshot table are read here, and the rest is done by QEMU itself: a temporary
//! `qemu-system-* -machine none` process with only a QMP socket opens the images as block nodes and resizes them
//! (block_resize), copies them (a blockdev-mirror job) or takes internal snapshots (blockdev-snapshot-internal-sync).
#![allow(dead_code)]
use super::host::{Caps, Host};
use super::qmp::Qmp;
use super::sh_quote;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub const CLUSTER_BITS: u32 = 16;
const CLUSTER: u64 = 1 << CLUSTER_BITS;
const QCOW2_MAGIC: u32 = 0x5146_49fb;

pub fn install_hint() -> &'static str {
    "sudo pacman -S qemu-img"
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snap {
    pub id: String,
    pub name: String,
    pub vm_state_size: u64,
    /// unix seconds
    pub date: i64,
    pub vm_clock_ns: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImgInfo {
    /// qcow2 | raw | ...
    pub format: String,
    pub virtual_size: u64,
    /// bytes allocated on the host's disk
    pub actual_size: u64,
    pub backing: String,
    pub snapshots: Vec<Snap>,
}

fn qemu_img(caps: &Caps) -> Option<String> {
    caps.bin("qemu-img").map(String::from)
}

fn run_ok(host: &Host, argv: Vec<String>, what: &str, timeout: Duration) -> Result<String, String> {
    let o = host.run_input(&argv, None, timeout)?;
    if o.ok() {
        Ok(o.stdout)
    } else {
        Err(format!("{what}: {}", o.error()))
    }
}

// ---------- the qcow2 writer and readers ----------

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_be_bytes());
}
fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_be_bytes());
}
fn get16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
fn get32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}
fn get64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

/// The L1 entries of an image of `size` bytes (each L2 table maps cluster_size / 8 clusters).
pub fn l1_entries(size: u64) -> u64 {
    let per_l2 = (CLUSTER / 8) * CLUSTER;
    size.div_ceil(per_l2)
}

/// An empty qcow2 v3 image of `size` bytes: cluster 0 the header, 1 the refcount table, 2 its refcount block,
/// 3.. the L1 table (all zero: nothing allocated, it reads as zeros). 16-bit refcounts.
pub fn qcow2_empty(size: u64) -> Vec<u8> {
    let l1 = l1_entries(size);
    let l1_clusters = (l1 * 8).div_ceil(CLUSTER).max(1);
    let clusters = 3 + l1_clusters;
    let mut b = vec![0u8; (clusters * CLUSTER) as usize];
    put32(&mut b, 0, QCOW2_MAGIC);
    put32(&mut b, 4, 3); // version
    put64(&mut b, 8, 0); // backing file offset
    put32(&mut b, 16, 0); // backing file size
    put32(&mut b, 20, CLUSTER_BITS);
    put64(&mut b, 24, size);
    put32(&mut b, 32, 0); // no encryption
    put32(&mut b, 36, l1 as u32);
    put64(&mut b, 40, 3 * CLUSTER); // L1 table
    put64(&mut b, 48, CLUSTER); // refcount table
    put32(&mut b, 56, 1); // refcount table clusters
    put32(&mut b, 60, 0); // snapshots
    put64(&mut b, 64, 0);
    put64(&mut b, 72, 0); // incompatible features
    put64(&mut b, 80, 0); // compatible features
    put64(&mut b, 88, 0); // autoclear features
    put32(&mut b, 96, 4); // refcount order: 16 bits
    put32(&mut b, 100, 104); // header length
    // header extensions: only the end marker (type 0, length 0) at 104
    // refcount table: one block, at cluster 2
    put64(&mut b, CLUSTER as usize, 2 * CLUSTER);
    // refcount block: every cluster of the file is used once
    for c in 0..clusters as usize {
        let off = 2 * CLUSTER as usize + c * 2;
        b[off..off + 2].copy_from_slice(&1u16.to_be_bytes());
    }
    b
}

/// The header of a qcow2 image: (version, virtual size, backing file, number of snapshots, snapshot table offset).
pub fn parse_qcow2_header(b: &[u8]) -> Option<(u32, u64, String, u32, u64)> {
    if get32(b, 0)? != QCOW2_MAGIC {
        return None;
    }
    let version = get32(b, 4)?;
    let backing_off = get64(b, 8)? as usize;
    let backing_len = get32(b, 16)? as usize;
    let size = get64(b, 24)?;
    let nb = get32(b, 60)?;
    let snap_off = get64(b, 64)?;
    let backing = if backing_off > 0 && backing_len > 0 { b.get(backing_off..backing_off + backing_len).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default() } else { String::new() };
    Some((version, size, backing, nb, snap_off))
}

/// The entries of a qcow2 snapshot table (the bytes from its offset on).
pub fn parse_snapshot_table(b: &[u8], n: u32) -> Vec<Snap> {
    let mut out = Vec::new();
    let mut p = 0usize;
    for _ in 0..n {
        let (Some(id_len), Some(name_len), Some(date), Some(clock), Some(state32), Some(extra)) = (get16(b, p + 12), get16(b, p + 14), get32(b, p + 16), get64(b, p + 24), get32(b, p + 32), get32(b, p + 36)) else { break };
        let extra = extra as usize;
        let mut state = state32 as u64;
        if extra >= 8 {
            if let Some(large) = get64(b, p + 40) {
                state = large;
            }
        }
        let id_at = p + 40 + extra;
        let name_at = id_at + id_len as usize;
        let (Some(id), Some(name)) = (b.get(id_at..name_at), b.get(name_at..name_at + name_len as usize)) else { break };
        out.push(Snap { id: String::from_utf8_lossy(id).into_owned(), name: String::from_utf8_lossy(name).into_owned(), vm_state_size: state, date: date as i64, vm_clock_ns: clock });
        let len = 40 + extra + id_len as usize + name_len as usize;
        p += len.div_ceil(8) * 8;
    }
    out
}

/// `len` bytes of a file of the host from `off` (fewer at its end).
pub fn read_range(host: &Host, path: &str, off: u64, len: usize) -> Result<Vec<u8>, String> {
    match host {
        Host::Local => {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = crate::os::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
            f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
            let mut v = Vec::with_capacity(len);
            f.take(len as u64).read_to_end(&mut v).map_err(|e| format!("{path}: {e}"))?;
            Ok(v)
        }
        Host::Remote(_) => {
            // commands' output is text: the bytes come as hex
            let script = format!("tail -c +{} {} | head -c {len} | od -An -v -tx1", off + 1, sh_quote(path));
            let o = host.sh(&script)?;
            if !o.ok() {
                return Err(o.error());
            }
            Ok(parse_hex(&o.stdout))
        }
    }
}

pub fn parse_hex(text: &str) -> Vec<u8> {
    text.split_whitespace().filter_map(|h| u8::from_str_radix(h, 16).ok()).collect()
}

/// Bytes the file takes on the host's disk.
fn allocated(host: &Host, path: &str) -> u64 {
    match host {
        Host::Local => {
            use crate::os::posix::fs::MetadataExt;
            crate::os::fs::metadata(path).map(|m| m.blocks() * 512).unwrap_or(0)
        }
        Host::Remote(_) => host
            .run(&["stat".into(), "-c".into(), "%b %B".into(), path.into()])
            .ok()
            .filter(|o| o.ok())
            .and_then(|o| {
                let mut it = o.stdout.split_whitespace();
                Some(it.next()?.parse::<u64>().ok()? * it.next()?.parse::<u64>().ok()?)
            })
            .unwrap_or(0),
    }
}

/// What qemu-img info --output=json says.
pub fn parse_qemu_img_info(text: &str) -> Result<ImgInfo, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("qemu-img info: {e}"))?;
    let snapshots = v["snapshots"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| Snap {
            id: s["id"].as_str().unwrap_or("").to_string(),
            name: s["name"].as_str().unwrap_or("").to_string(),
            vm_state_size: s["vm-state-size"].as_u64().unwrap_or(0),
            date: s["date-sec"].as_i64().unwrap_or(0),
            vm_clock_ns: s["vm-clock-sec"].as_u64().unwrap_or(0) * 1_000_000_000 + s["vm-clock-nsec"].as_u64().unwrap_or(0),
        })
        .collect();
    Ok(ImgInfo {
        format: v["format"].as_str().unwrap_or("").to_string(),
        virtual_size: v["virtual-size"].as_u64().unwrap_or(0),
        actual_size: v["actual-size"].as_u64().unwrap_or(0),
        backing: v["full-backing-filename"].as_str().or(v["backing-filename"].as_str()).unwrap_or("").to_string(),
        snapshots,
    })
}

/// The format, sizes, backing file and internal snapshots of an image.
pub fn info(host: &Host, caps: &Caps, path: &str) -> Result<ImgInfo, String> {
    if let Some(q) = qemu_img(caps) {
        // -U: also while a running VM holds the image
        let out = run_ok(host, vec![q, "info".into(), "-U".into(), "--output=json".into(), path.into()], "qemu-img info", Duration::from_secs(60))?;
        return parse_qemu_img_info(&out);
    }
    let head = read_range(host, path, 0, 65536)?;
    let actual = allocated(host, path);
    match parse_qcow2_header(&head) {
        Some((_, size, mut backing, nb, snap_off)) => {
            let boff = get64(&head, 8).unwrap_or(0);
            if backing.is_empty() && boff > 0 {
                let len = get32(&head, 16).unwrap_or(0) as usize;
                backing = String::from_utf8_lossy(&read_range(host, path, boff, len.min(4096))?).into_owned();
            }
            let snapshots = if nb > 0 && snap_off > 0 {
                let table = read_range(host, path, snap_off, (nb as usize * 1024 + 4096).min(4 << 20))?;
                parse_snapshot_table(&table, nb)
            } else {
                Vec::new()
            };
            Ok(ImgInfo { format: "qcow2".into(), virtual_size: size, actual_size: actual, backing, snapshots })
        }
        None => {
            let size = host.file_size(path).ok_or_else(|| format!("{path}: cannot be read"))?;
            Ok(ImgInfo { format: "raw".into(), virtual_size: size, actual_size: actual, ..Default::default() })
        }
    }
}

// ---------- QEMU as qemu-img ----------

fn random_id() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let h = (t as u64) ^ ((std::process::id() as u64) << 32);
    format!("img-{:x}", h.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 24)
}

fn pid_alive(host: &Host, pid: u32, marker: &str) -> bool {
    match host {
        Host::Local => crate::os::fs::read(format!("/proc/{pid}/cmdline")).map(|c| String::from_utf8_lossy(&c).contains(marker)).unwrap_or(false),
        Host::Remote(_) => host.sh(&format!("tr '\\0' ' ' < /proc/{pid}/cmdline 2>/dev/null | grep -qF {}", sh_quote(marker))).map(|o| o.ok()).unwrap_or(false),
    }
}

/// Runs `f` on a temporary QEMU without a machine (only block nodes), then ends it.
fn with_temp_qemu<T>(host: &Host, caps: &Caps, f: impl FnOnce(&mut Qmp) -> Result<T, String>) -> Result<T, String> {
    let program = caps
        .bin("qemu-system-x86_64")
        .or_else(|| caps.bins.iter().find(|(k, _)| k.starts_with("qemu-system-")).map(|(_, v)| v.as_str()))
        .ok_or_else(|| format!("Neither qemu-img nor QEMU is installed on this host ({}).", install_hint()))?
        .to_string();
    let dir = host.run_dir(&random_id());
    host.mkdir_private(&dir)?;
    let sock = format!("{dir}/qmp.sock");
    let pidfile = format!("{dir}/qemu.pid");
    let argv: Vec<String> = vec![
        program,
        "-machine".into(),
        "none".into(),
        "-nodefaults".into(),
        "-no-user-config".into(),
        "-display".into(),
        "none".into(),
        "-daemonize".into(),
        "-pidfile".into(),
        pidfile.clone(),
        "-qmp".into(),
        format!("unix:{sock},server=on,wait=off"),
    ];
    let started = host.run_input(&argv, None, Duration::from_secs(30)).and_then(|o| if o.ok() { Ok(()) } else { Err(format!("QEMU did not start: {}", o.error())) });
    let result = started.and_then(|_| {
        let mut q = Qmp::open(host.connect_unix(&sock)?)?;
        let r = f(&mut q);
        let _ = q.execute("quit", None);
        r
    });
    // make sure it ended
    let pid: Option<u32> = host.read_file(&pidfile).ok().and_then(|b| String::from_utf8_lossy(&b).trim().parse().ok());
    if let Some(pid) = pid {
        let until = Instant::now() + Duration::from_secs(5);
        while pid_alive(host, pid, &dir) {
            if Instant::now() > until {
                let _ = host.sh(&format!("kill -9 {pid}"));
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = host.remove_all(&dir);
    result
}

/// Opens an image in a temporary QEMU as node `node` (its format node; the file node is `node`-file).
fn add_node(q: &mut Qmp, node: &str, path: &str, format: &str, read_only: bool) -> Result<(), String> {
    let mut args = json!({
        "driver": if format == "raw" { "raw" } else { "qcow2" },
        "node-name": node,
        "read-only": read_only,
        "file": {"driver": "file", "filename": path, "node-name": format!("{node}-file"), "read-only": read_only},
    });
    if !read_only {
        args["discard"] = json!("unmap");
        args["detect-zeroes"] = json!("unmap");
    }
    q.execute("blockdev-add", Some(args)).map(|_| ())
}

fn del_node(q: &mut Qmp, node: &str) {
    let _ = q.execute("blockdev-del", Some(json!({"node-name": node})));
}

/// Waits for a job to conclude (it was started with auto-dismiss off; a mirror is completed once ready), dismisses
/// it and returns its error.
fn wait_job(q: &mut Qmp, id: &str, max: Duration) -> Result<(), String> {
    let until = Instant::now() + max;
    loop {
        let jobs = q.execute("query-jobs", None)?;
        q.events.clear();
        let job = jobs.as_array().into_iter().flatten().find(|j| j["id"].as_str() == Some(id)).cloned();
        let Some(job) = job else { return Err(format!("the job {id} disappeared")) };
        let status = job["status"].as_str().unwrap_or("");
        if status == "ready" {
            // a mirror that copied everything: switch to the copy, which ends it
            q.execute("job-complete", Some(json!({"id": id})))?;
        }
        if status == "concluded" || status == "null" {
            let _ = q.execute("job-dismiss", Some(json!({"id": id})));
            return match job["error"].as_str() {
                Some(e) => Err(e.to_string()),
                None => Ok(()),
            };
        }
        if Instant::now() > until {
            let _ = q.execute("job-cancel", Some(json!({"id": id})));
            return Err(format!("the copy did not finish after {} minutes", max.as_secs() / 60));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ---------- operations ----------

fn check_format(format: &str) -> Result<&'static str, String> {
    match format {
        "qcow2" | "" => Ok("qcow2"),
        "raw" => Ok("raw"),
        f => Err(format!("Unsupported disk format {f} (qcow2 or raw).")),
    }
}

fn parent_dir(host: &Host, path: &str) -> Result<(), String> {
    match std::path::Path::new(path).parent() {
        Some(p) if !p.as_os_str().is_empty() => host.mkdir(&p.to_string_lossy()),
        _ => Ok(()),
    }
}

/// A new empty disk of `size` bytes.
pub fn create(host: &Host, caps: &Caps, path: &str, format: &str, size: u64) -> Result<(), String> {
    let format = check_format(format)?;
    if size == 0 {
        return Err("A disk needs a size.".into());
    }
    if host.exists(path) {
        return Err(format!("{path} already exists."));
    }
    parent_dir(host, path)?;
    if let Some(q) = qemu_img(caps) {
        run_ok(host, vec![q, "create".into(), "-q".into(), "-f".into(), format.into(), path.into(), size.to_string()], "qemu-img create", Duration::from_secs(60))?;
        return Ok(());
    }
    match format {
        "raw" => match host {
            Host::Local => crate::os::fs::File::create(path).and_then(|f| f.set_len(size)).map_err(|e| format!("{path}: {e}")),
            Host::Remote(_) => run_ok(host, vec!["truncate".into(), "-s".into(), size.to_string(), path.into()], "truncate", Duration::from_secs(30)).map(|_| ()),
        },
        _ => host.write_file(path, &qcow2_empty(size)),
    }
}

/// Grows a disk (VM stopped) to `new_size` bytes.
pub fn resize(host: &Host, caps: &Caps, path: &str, new_size: u64) -> Result<(), String> {
    let i = info(host, caps, path)?;
    if new_size < i.virtual_size {
        return Err(format!(
            "A disk cannot be shrunk here ({} → {}): shrink the partitions in the guest first, then use qemu-img resize --shrink.",
            super::bytes(i.virtual_size as f64),
            super::bytes(new_size as f64)
        ));
    }
    if new_size == i.virtual_size {
        return Ok(());
    }
    if let Some(q) = qemu_img(caps) {
        run_ok(host, vec![q, "resize".into(), "-q".into(), "-f".into(), i.format.clone(), path.into(), new_size.to_string()], "qemu-img resize", Duration::from_secs(120))?;
        return Ok(());
    }
    if !i.snapshots.is_empty() {
        return Err(format!("This disk has internal snapshots: delete them before resizing it, or install qemu-img ({}).", install_hint()));
    }
    let fmt = i.format.clone();
    with_temp_qemu(host, caps, |q| {
        add_node(q, "d0", path, &fmt, false)?;
        let r = q.execute("block_resize", Some(json!({"node-name": "d0", "size": new_size}))).map(|_| ());
        del_node(q, "d0");
        r
    })
}

/// Copies a disk into a new file of another format (qcow2 ↔ raw). A backing file's data is copied in.
pub fn convert(host: &Host, caps: &Caps, src: &str, dst: &str, dst_format: &str) -> Result<(), String> {
    let dst_format = check_format(dst_format)?;
    if host.exists(dst) {
        return Err(format!("{dst} already exists."));
    }
    let i = info(host, caps, src)?;
    if let Some(q) = qemu_img(caps) {
        return run_ok(host, vec![q, "convert".into(), "-U".into(), "-f".into(), i.format.clone(), "-O".into(), dst_format.into(), src.into(), dst.into()], "qemu-img convert", Duration::from_secs(6 * 3600)).map(|_| ());
    }
    create(host, caps, dst, dst_format, i.virtual_size)?;
    let sfmt = i.format.clone();
    let r = with_temp_qemu(host, caps, |q| {
        add_node(q, "src", src, &sfmt, true)?;
        if let Err(e) = add_node(q, "dst", dst, dst_format, false) {
            del_node(q, "src");
            return Err(e);
        }
        // a mirror job, not a backup job: it skips the areas that read as zeros, so the copy stays sparse (a
        // backup job writes them, allocating the whole raw file)
        let r = q
            .execute("blockdev-mirror", Some(json!({"job-id": "nxconv", "device": "src", "target": "dst", "sync": "full", "auto-dismiss": false})))
            .and_then(|_| wait_job(q, "nxconv", Duration::from_secs(6 * 3600)));
        del_node(q, "dst");
        del_node(q, "src");
        r
    });
    if r.is_err() {
        host.remove(dst);
    }
    r
}

/// The disk of a VM made from a downloaded cloud image, `size` bytes (at least the image's size).
pub fn overlay(host: &Host, caps: &Caps, base: &str, dst: &str, size: u64) -> Result<(), String> {
    if host.exists(dst) {
        return Err(format!("{dst} already exists."));
    }
    parent_dir(host, dst)?;
    let i = info(host, caps, base)?;
    let size = size.max(i.virtual_size);
    if let Some(q) = qemu_img(caps) {
        run_ok(host, vec![q, "create".into(), "-q".into(), "-f".into(), "qcow2".into(), "-F".into(), i.format.clone(), "-b".into(), base.into(), dst.into(), size.to_string()], "qemu-img create", Duration::from_secs(60))?;
        return Ok(());
    }
    run_ok(host, vec!["cp".into(), "--reflink=auto".into(), "--sparse=always".into(), base.into(), dst.into()], "copy", Duration::from_secs(3600))?;
    if size > i.virtual_size {
        if let Err(e) = resize(host, caps, dst, size) {
            host.remove(dst);
            return Err(e);
        }
    }
    Ok(())
}

/// Internal snapshots of a stopped VM's disk: create, delete or apply (revert to) `name`.
pub fn snapshot(host: &Host, caps: &Caps, path: &str, op: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err("A snapshot name has no spaces.".into());
    }
    let flag = match op {
        "create" => "-c",
        "delete" => "-d",
        "apply" => "-a",
        _ => return Err(format!("unknown snapshot operation {op}")),
    };
    if let Some(q) = qemu_img(caps) {
        return run_ok(host, vec![q, "snapshot".into(), flag.into(), name.into(), path.into()], "qemu-img snapshot", Duration::from_secs(600)).map(|_| ());
    }
    if op == "apply" {
        return Err(format!("Reverting a stopped VM needs qemu-img ({}), or start the VM from the snapshot.", install_hint()));
    }
    let i = info(host, caps, path)?;
    if i.format != "qcow2" {
        return Err("Snapshots need a qcow2 disk (convert it in Storage).".into());
    }
    if op == "create" && i.snapshots.iter().any(|s| s.name == name) {
        return Err(format!("A snapshot named {name} already exists."));
    }
    with_temp_qemu(host, caps, |q| {
        add_node(q, "d0", path, "qcow2", false)?;
        let cmd = if op == "create" { "blockdev-snapshot-internal-sync" } else { "blockdev-snapshot-delete-internal-sync" };
        let r = q.execute(cmd, Some(json!({"device": "d0", "name": name}))).map(|_| ());
        del_node(q, "d0");
        r
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_qcow2() {
        let size = 20u64 << 30;
        let b = qcow2_empty(size);
        assert_eq!(&b[0..4], b"QFI\xfb");
        assert_eq!(get32(&b, 4), Some(3));
        assert_eq!(get32(&b, 20), Some(16));
        assert_eq!(get64(&b, 24), Some(size));
        assert_eq!(get32(&b, 36), Some(40)); // 20 GiB / 512 MiB
        assert_eq!(get64(&b, 40), Some(3 * 65536));
        assert_eq!(get64(&b, 48), Some(65536));
        assert_eq!(get32(&b, 56), Some(1));
        assert_eq!(get32(&b, 96), Some(4));
        assert_eq!(get32(&b, 100), Some(104));
        assert_eq!(get64(&b, 104), Some(0)); // end of the header extensions
        assert_eq!(get64(&b, 65536), Some(2 * 65536));
        assert_eq!(get16(&b, 2 * 65536), Some(1));
        assert_eq!(get16(&b, 2 * 65536 + 6), Some(1)); // cluster 3: the L1 table
        assert_eq!(get16(&b, 2 * 65536 + 8), Some(0));
        assert_eq!(b.len(), 4 * 65536);
        assert_eq!(parse_qcow2_header(&b), Some((3, size, String::new(), 0, 0)));
        // 4 TiB: 8192 L1 entries = one cluster; 5 TiB: two
        assert_eq!(qcow2_empty(4 << 40).len(), 4 * 65536);
        assert_eq!(qcow2_empty(5 << 40).len(), 5 * 65536);
        assert_eq!(l1_entries(1), 1);
        assert!(parse_qcow2_header(&[0u8; 200]).is_none());
    }

    fn snap_entry(id: &str, name: &str, extra: &[u8], state32: u32, date: u32) -> Vec<u8> {
        let mut e = vec![0u8; 40];
        put64(&mut e, 0, 0x50000);
        put32(&mut e, 8, 1);
        e[12..14].copy_from_slice(&(id.len() as u16).to_be_bytes());
        e[14..16].copy_from_slice(&(name.len() as u16).to_be_bytes());
        put32(&mut e, 16, date);
        put64(&mut e, 24, 62_345_000_000);
        put32(&mut e, 32, state32);
        put32(&mut e, 36, extra.len() as u32);
        e.extend_from_slice(extra);
        e.extend_from_slice(id.as_bytes());
        e.extend_from_slice(name.as_bytes());
        while e.len() % 8 != 0 {
            e.push(0);
        }
        e
    }

    #[test]
    fn snapshot_table_and_header() {
        let mut extra = vec![0u8; 24];
        put64(&mut extra, 0, 5 << 32); // a vm state bigger than 4 GiB
        let mut t = snap_entry("1", "before-update", &extra, 0, 1_763_288_401);
        t.extend(snap_entry("2", "clean", &[], 0, 1_763_290_000));
        let s = parse_snapshot_table(&t, 2);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0], Snap { id: "1".into(), name: "before-update".into(), vm_state_size: 5 << 32, date: 1_763_288_401, vm_clock_ns: 62_345_000_000 });
        assert_eq!(s[1].name, "clean");
        assert_eq!(s[1].vm_state_size, 0);
        assert_eq!(parse_snapshot_table(&t[..50], 2).len(), 0);
        // a header with a backing file
        let mut h = qcow2_empty(1 << 30);
        let backing = b"/images/base.qcow2";
        put64(&mut h, 8, 512);
        put32(&mut h, 16, backing.len() as u32);
        h[512..512 + backing.len()].copy_from_slice(backing);
        put32(&mut h, 60, 2);
        put64(&mut h, 64, 0x40000);
        assert_eq!(parse_qcow2_header(&h), Some((3, 1 << 30, "/images/base.qcow2".into(), 2, 0x40000)));
        assert_eq!(parse_hex(" 51 46 49 fb\n 00 0a"), vec![0x51, 0x46, 0x49, 0xfb, 0, 10]);
    }

    #[test]
    fn qemu_img_json() {
        let j = r#"{"snapshots": [{"icount": 0, "vm-clock-nsec": 345000000, "name": "s1", "date-sec": 1763288401, "date-nsec": 0, "vm-clock-sec": 62, "id": "1", "vm-state-size": 1048576}], "virtual-size": 21474836480, "filename": "d.qcow2", "format": "qcow2", "actual-size": 200704, "backing-filename": "base.img", "full-backing-filename": "/i/base.img"}"#;
        let i = parse_qemu_img_info(j).unwrap();
        assert_eq!(i.format, "qcow2");
        assert_eq!(i.virtual_size, 20 << 30);
        assert_eq!(i.backing, "/i/base.img");
        assert_eq!(i.snapshots[0].vm_clock_ns, 62_345_000_000);
        assert_eq!(i.snapshots[0].vm_state_size, 1 << 20);
    }

    /// Against the QEMU of this machine, without qemu-img: `cargo test -- --ignored live_qemu`.
    #[test]
    #[ignore]
    fn live_qemu() {
        let host = Host::Local;
        let caps = super::super::host::detect(&host);
        assert!(!caps.has("qemu-img"), "this test is for hosts without qemu-img");
        let dir = "/tmp/nxb-img";
        let _ = crate::os::fs::remove_dir_all(dir);
        crate::os::fs::create_dir_all(dir).unwrap();
        let q = format!("{dir}/a.qcow2");
        create(&host, &caps, &q, "qcow2", 1 << 30).unwrap();
        let i = info(&host, &caps, &q).unwrap();
        assert_eq!((i.format.as_str(), i.virtual_size), ("qcow2", 1 << 30));
        resize(&host, &caps, &q, 2 << 30).unwrap();
        assert_eq!(info(&host, &caps, &q).unwrap().virtual_size, 2 << 30);
        assert!(resize(&host, &caps, &q, 1 << 30).is_err());
        snapshot(&host, &caps, &q, "create", "s1").unwrap();
        snapshot(&host, &caps, &q, "create", "s2").unwrap();
        let names: Vec<String> = info(&host, &caps, &q).unwrap().snapshots.into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["s1", "s2"]);
        snapshot(&host, &caps, &q, "delete", "s1").unwrap();
        assert_eq!(info(&host, &caps, &q).unwrap().snapshots.len(), 1);
        assert!(snapshot(&host, &caps, &q, "apply", "s2").is_err());
        snapshot(&host, &caps, &q, "delete", "s2").unwrap();
        let r = format!("{dir}/b.img");
        convert(&host, &caps, &q, &r, "raw").unwrap();
        let ri = info(&host, &caps, &r).unwrap();
        assert_eq!((ri.format.as_str(), ri.virtual_size), ("raw", 2 << 30));
        assert!(ri.actual_size < 4 << 20, "the copy is sparse");
        // data survives raw → qcow2 → raw
        let pattern: Vec<u8> = (0..1 << 20).map(|i: u32| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = crate::os::fs::OpenOptions::new().write(true).open(&r).unwrap();
            f.write_all(b"hello").unwrap();
            f.seek(SeekFrom::Start(1 << 30)).unwrap();
            f.write_all(&pattern).unwrap();
        }
        let q2 = format!("{dir}/c.qcow2");
        convert(&host, &caps, &r, &q2, "qcow2").unwrap();
        assert_eq!(info(&host, &caps, &q2).unwrap().virtual_size, 2 << 30);
        let back = format!("{dir}/e.img");
        convert(&host, &caps, &q2, &back, "raw").unwrap();
        assert_eq!(read_range(&host, &back, 0, 5).unwrap(), b"hello");
        assert_eq!(read_range(&host, &back, 1 << 30, 1 << 20).unwrap(), pattern);
        assert_eq!(read_range(&host, &back, (1 << 30) + (1 << 20), 16).unwrap(), vec![0u8; 16]);
        crate::os::fs::remove_file(&back).unwrap();
        let o = format!("{dir}/d.qcow2");
        overlay(&host, &caps, &q2, &o, 3 << 30).unwrap();
        assert_eq!(info(&host, &caps, &o).unwrap().virtual_size, 3 << 30);
        crate::os::fs::remove_dir_all(dir).unwrap();
    }
}
