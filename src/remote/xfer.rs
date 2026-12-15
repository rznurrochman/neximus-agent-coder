//! Fast transfers over SSH, shared by the Files queue (`transfers`) and Publish (`crate::publish::engine`): the system
//! `tar`, `zstd` / `gzip` and `rsync` programs on both sides, driven through an SSH exec channel (or, for rsync, the
//! system `ssh` with the same settings as the saved server).
//!
//! - `Tools`: which of those programs a side has (`local_tools`, `PROBE` run on the server)
//! - the link speed (a timed probe, remembered per server for a while) and the compression it calls for (`Codec`)
//! - `pump`: a command on a dedicated SSH connection with a stream on its stdin and / or stdout (non-blocking, so the
//!   remote output never fills up while the input is still being sent)
//! - `pack` / `unpack`: local tar (or a file) through a compressor, counting the bytes before compression
//! - `Rsync`: rsync over the system ssh, reaching the server as the saved server does (alias, key, ProxyJump, password
//!   through the askpass helper), with the host key the app already checked; only used when a test login works
//! - content hashes (sha256sum or xxh128) of a list of files on both sides
//!
//! Everything blocks: call it on a worker thread.
use crate::os::posix::libc;
use super::server;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use crate::os::process::CommandExt;
use std::path::{Path, PathBuf};
use crate::os::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long what was found out about a server (its programs, its link speed, a working rsync) is kept.
const REMEMBER: Duration = Duration::from_secs(10 * 60);
/// A link this fast is a LAN: compressing would only cost time.
pub const FAST_LINK: f64 = 50e6;

/// 'text' for sh, with ' inside escaped.
pub fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A script run by sh (the login shell of the user may be fish or csh).
pub fn sh(script: &str) -> String {
    format!("sh -c {}", shq(script))
}

// ---------- the programs of a side ----------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    pub tar: bool,
    pub gnu_tar: bool,
    pub zstd: bool,
    pub gzip: bool,
    pub rsync: bool,
    /// (major, minor) of rsync
    pub rsync_version: (u32, u32),
    pub sha256: bool,
    /// `xxhsum -H2` (XXH128) works
    pub xxh128: bool,
    /// GNU find (-printf)
    pub find_printf: bool,
    pub awk: bool,
}

/// What a side has, printed as "has:NAME" lines (POSIX sh).
pub const PROBE: &str = r#"for t in tar zstd gzip rsync sha256sum awk; do command -v "$t" >/dev/null 2>&1 && echo "has:$t"; done
tar --version 2>/dev/null | head -n 1 | grep -q GNU && echo has:gnutar
printf x | xxhsum -H2 >/dev/null 2>&1 && echo has:xxh128
find . -maxdepth 0 -printf '' >/dev/null 2>&1 && echo has:findprintf
rsync --version 2>/dev/null | head -n 1 | sed 's/^/rsyncver:/'
exit 0"#;

pub fn parse_tools(text: &str) -> Tools {
    let mut t = Tools::default();
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("rsyncver:") {
            // "rsync  version 3.2.7  protocol version 31"
            let mut words = v.split_whitespace();
            while let Some(w) = words.next() {
                if w == "version" {
                    let ver = words.next().unwrap_or("");
                    let mut nums = ver.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse::<u32>().unwrap_or(0));
                    t.rsync_version = (nums.next().unwrap_or(0), nums.next().unwrap_or(0));
                    break;
                }
            }
            continue;
        }
        match line.strip_prefix("has:") {
            Some("tar") => t.tar = true,
            Some("gnutar") => t.gnu_tar = true,
            Some("zstd") => t.zstd = true,
            Some("gzip") => t.gzip = true,
            Some("rsync") => t.rsync = true,
            Some("sha256sum") => t.sha256 = true,
            Some("xxh128") => t.xxh128 = true,
            Some("findprintf") => t.find_printf = true,
            Some("awk") => t.awk = true,
            _ => {}
        }
    }
    t
}

/// The programs of this machine (found once).
pub fn local_tools() -> Tools {
    static T: OnceLock<Tools> = OnceLock::new();
    T.get_or_init(|| {
        let out = Command::new("sh").arg("-c").arg(PROBE).stdin(Stdio::null()).stderr(Stdio::null()).output();
        out.map(|o| parse_tools(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    })
    .clone()
}

struct Remembered<T> {
    at: Instant,
    value: T,
}

fn recall<T: Clone>(map: &Mutex<HashMap<String, Remembered<T>>>, key: &str) -> Option<T> {
    let m = map.lock();
    m.get(key).filter(|r| r.at.elapsed() < REMEMBER).map(|r| r.value.clone())
}

fn keep<T>(map: &Mutex<HashMap<String, Remembered<T>>>, key: &str, value: T) {
    map.lock().insert(key.to_string(), Remembered { at: Instant::now(), value });
}

fn tools_map() -> &'static Mutex<HashMap<String, Remembered<Tools>>> {
    static M: OnceLock<Mutex<HashMap<String, Remembered<Tools>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The programs of a server, found by `probe` (which runs `sh(PROBE)` there and returns its output) and remembered for
/// a while under `key` (the server id).
pub fn remote_tools(key: &str, probe: impl FnOnce(&str) -> Result<String, String>) -> Tools {
    if let Some(t) = recall(tools_map(), key) {
        return t;
    }
    match probe(&sh(PROBE)) {
        Ok(text) => {
            let t = parse_tools(&text);
            keep(tools_map(), key, t.clone());
            t
        }
        Err(_) => Tools::default(),
    }
}

// ---------- the link and the compression ----------

fn speed_map() -> &'static Mutex<HashMap<String, Remembered<f64>>> {
    static M: OnceLock<Mutex<HashMap<String, Remembered<f64>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn known_speed(key: &str) -> Option<f64> {
    recall(speed_map(), key)
}

pub fn remember_speed(key: &str, bytes_per_sec: f64) {
    keep(speed_map(), key, bytes_per_sec);
}

/// Bytes that do not compress (a xorshift stream), for timing the link.
pub fn noise(n: usize) -> Vec<u8> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15 ^ n as u64;
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(n);
    out
}

/// The command a link probe sends its bytes to.
pub fn sink_command() -> String {
    sh("cat >/dev/null")
}

/// Times the link: `send(bytes)` runs `sink_command()` on the server with those bytes on its stdin and returns once it
/// ended. An empty run first gives the cost of a command; then 256 KB, and more when that was quick (so a slow link
/// costs little time; a fast one gets a longer sample). Bytes per second, or None when the probe failed.
pub fn measure(send: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Option<f64> {
    let t = Instant::now();
    send(&[]).ok()?;
    let base = t.elapsed();
    let small = noise(256 * 1024);
    let t = Instant::now();
    send(&small).ok()?;
    let e = t.elapsed().saturating_sub(base).as_secs_f64().max(0.000_5);
    let s1 = small.len() as f64 / e;
    if s1 < 4e6 {
        return Some(s1);
    }
    // about a quarter of a second of data at the first guess (a login shell starting on the server is noise)
    let big = noise(((s1 * 0.25) as usize).clamp(1 << 20, 16 << 20));
    let t = Instant::now();
    send(&big).ok()?;
    let e = t.elapsed().saturating_sub(base).as_secs_f64().max(0.000_5);
    Some((big.len() as f64 / e).max(s1))
}

/// How a stream is compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    None,
    Zstd(i32),
    Gzip(i32),
}

impl Codec {
    pub fn is_none(self) -> bool {
        self == Codec::None
    }
    /// "zstd", "gzip" or ""
    pub fn name(self) -> &'static str {
        match self {
            Codec::None => "",
            Codec::Zstd(_) => "zstd",
            Codec::Gzip(_) => "gzip",
        }
    }
    /// "zstd -3", "gzip -6", "no compression"
    pub fn label(self) -> String {
        match self {
            Codec::None => "no compression".into(),
            Codec::Zstd(l) => format!("zstd -{l}"),
            Codec::Gzip(l) => format!("gzip -{l}"),
        }
    }
    /// The program and arguments that compress stdin to stdout (zstd on every core).
    pub fn compress_argv(self) -> Vec<String> {
        match self {
            Codec::None => vec![],
            Codec::Zstd(l) => vec!["zstd".into(), "-T0".into(), format!("-{l}"), "-q".into(), "-c".into()],
            Codec::Gzip(l) => vec!["gzip".into(), format!("-{l}"), "-c".into()],
        }
    }
    pub fn decompress_argv(self) -> Vec<String> {
        match self {
            Codec::None => vec![],
            Codec::Zstd(_) => vec!["zstd".into(), "-d".into(), "-q".into(), "-c".into()],
            Codec::Gzip(_) => vec!["gzip".into(), "-d".into(), "-c".into()],
        }
    }
    pub fn compress_sh(self) -> String {
        self.compress_argv().join(" ")
    }
    pub fn decompress_sh(self) -> String {
        self.decompress_argv().join(" ")
    }
}

/// The compression for a link of `speed` bytes per second (None: not measured), when both sides have the program:
/// none on a LAN or for data that is mostly compressed already, zstd (gzip without it) stronger as the link is slower.
pub fn choose_codec(speed: Option<f64>, mostly_packed: bool, local: &Tools, remote: &Tools) -> Codec {
    if mostly_packed {
        return Codec::None;
    }
    let s = speed.unwrap_or(20e6);
    if s >= FAST_LINK {
        return Codec::None;
    }
    let (z, g) = if s >= 10e6 {
        (3, 1)
    } else if s >= 2e6 {
        (6, 6)
    } else {
        (12, 9)
    };
    if local.zstd && remote.zstd {
        Codec::Zstd(z)
    } else if local.gzip && remote.gzip {
        Codec::Gzip(g)
    } else {
        Codec::None
    }
}

/// Extensions of files that are compressed already (archives, images, audio, video, office files, fonts).
pub const PACKED: &[&str] = &[
    "zip", "gz", "tgz", "xz", "txz", "zst", "tzst", "bz2", "tbz", "tbz2", "lz", "lz4", "lzma", "lzo", "7z", "rar", "cab", "jar", "war", "ear", "apk", "aab", "ipa", "deb", "rpm",
    "whl", "nupkg", "crx", "xpi", "br", "squashfs", "snap", "appimage", "dmg", "jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "heif", "jxl", "jp2", "mp4", "m4v", "mkv",
    "webm", "mov", "avi", "wmv", "flv", "3gp", "mp3", "aac", "m4a", "ogg", "oga", "opus", "flac", "wma", "docx", "xlsx", "pptx", "odt", "ods", "odp", "epub", "pdf", "woff",
    "woff2",
];

pub fn is_packed(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => {
            let ext = ext.to_ascii_lowercase();
            PACKED.contains(&ext.as_str())
        }
        _ => false,
    }
}

/// Are at least 70 % of the bytes in compressed files?
pub fn mostly_packed<S: AsRef<str>>(files: impl IntoIterator<Item = (S, u64)>) -> bool {
    let (mut all, mut packed) = (0u64, 0u64);
    for (name, size) in files {
        all += size;
        if is_packed(name.as_ref()) {
            packed += size;
        }
    }
    all > 0 && packed as f64 >= all as f64 * 0.7
}

/// The awk pattern of PACKED ("zip|gz|...").
fn packed_pattern() -> String {
    PACKED.join("|")
}

// ---------- tar ----------

fn pad512(n: u64) -> u64 {
    n.div_ceil(512) * 512
}

/// About how long a tar stream of these files and folders is.
pub fn tar_size(file_sizes: impl IntoIterator<Item = u64>, dirs: usize) -> u64 {
    file_sizes.into_iter().map(|s| 512 + pad512(s)).sum::<u64>() + dirs as u64 * 512 + 1024
}

/// Tar bytes done as file bytes done (the progress bar counts the files' bytes).
pub fn scale(done: u64, tar_total: u64, total: u64) -> u64 {
    if tar_total == 0 {
        return done.min(total);
    }
    ((done as f64 / tar_total as f64) * total as f64).min(total as f64) as u64
}

/// The files, folders and bytes of a folder of the server, counted there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DirStats {
    pub files: usize,
    /// folders and links
    pub others: usize,
    pub bytes: u64,
    /// bytes in compressed files
    pub packed: u64,
    /// the tar stream's length (headers and padding)
    pub tar: u64,
}

/// Counts a folder of the server (GNU find and awk): prints "files others bytes packed padded".
pub fn dir_stats_script(dir: &str) -> String {
    let awk = format!(
        r#"{{ n=$0; sub(/^[^ ]+ [^ ]+ /,"",n); if ($1=="f") {{ f++; t+=$2; p+=int(($2+511)/512)*512; if (tolower(n) ~ /[^.]\.({})$/) c+=$2 }} else o++ }} END {{ printf "%.0f %.0f %.0f %.0f %.0f\n", f, o, t, c, p }}"#,
        packed_pattern()
    );
    sh(&format!("cd {} && find . -mindepth 1 -printf '%y %s %f\\n' | awk {}", shq(dir), shq(&awk)))
}

pub fn parse_dir_stats(text: &str) -> Option<DirStats> {
    let nums: Vec<u64> = text.split_whitespace().map(|w| w.parse::<f64>().map(|f| f as u64)).collect::<Result<_, _>>().ok()?;
    if nums.len() != 5 {
        return None;
    }
    let (files, others) = (nums[0] as usize, nums[1] as usize);
    Some(DirStats { files, others, bytes: nums[2], packed: nums[3], tar: nums[4] + (files + others) as u64 * 512 + 1024 })
}

/// On the server: unpacks a tar stream (compressed with `codec`) into `dir`, made first. The names unpacked are printed.
pub fn remote_unpack(dir: &str, codec: Codec) -> String {
    let dec = if codec.is_none() { String::new() } else { format!("{} | ", codec.decompress_sh()) };
    sh(&format!("mkdir -p {d} && cd {d} && {dec}tar -x -v -o -f -", d = shq(dir)))
}

/// On the server: packs the content of `dir` into a tar stream (compressed with `codec`). A failing tar prints
/// "NX-TAR-FAILED <code>" on stderr (its exit code is lost in the pipe).
pub fn remote_pack(dir: &str, codec: Codec) -> String {
    let tar = "{ tar -c -f - . || echo \"NX-TAR-FAILED $?\" >&2; }";
    if codec.is_none() {
        return sh(&format!("cd {} && {tar}", shq(dir)));
    }
    sh(&format!("cd {} && {tar} | {}", shq(dir), codec.compress_sh()))
}

/// On the server: writes stdin (compressed with `codec`) into a file, keeping its owner and permissions when it exists.
pub fn remote_write(path: &str, codec: Codec) -> String {
    if codec.is_none() {
        return sh(&format!("cat > {}", shq(path)));
    }
    sh(&format!("{} > {}", codec.decompress_sh(), shq(path)))
}

/// On the server: a file to stdout (compressed with `codec`).
pub fn remote_read(path: &str, codec: Codec) -> String {
    if codec.is_none() {
        return sh(&format!("cat < {}", shq(path)));
    }
    sh(&format!("{} < {}", codec.compress_sh(), shq(path)))
}

/// A tar error code from the stderr of `remote_pack` (codes below 2 are warnings: a file changed while read).
pub fn remote_tar_failure(stderr: &str) -> Option<i32> {
    stderr.lines().filter_map(|l| l.trim().strip_prefix("NX-TAR-FAILED ")).filter_map(|c| c.trim().parse::<i32>().ok()).find(|c| *c >= 2)
}

/// The last useful lines of an error output.
pub fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("NX-TAR-FAILED")).collect();
    lines[lines.len().saturating_sub(n)..].join(" ")
}

// ---------- local processes ----------

struct CountRead<R> {
    inner: R,
    n: Arc<AtomicU64>,
}

impl<R: Read> Read for CountRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.n.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

struct CountWrite<W> {
    inner: W,
    n: Arc<AtomicU64>,
}

impl<W: Write> Write for CountWrite<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.n.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Counts the lines of tar -v output that name a file (a folder ends with '/').
pub struct NameCount {
    pub n: Arc<AtomicUsize>,
    last: u8,
}

impl NameCount {
    pub fn new(n: Arc<AtomicUsize>) -> NameCount {
        NameCount { n, last: b'\n' }
    }
}

impl Write for NameCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for &b in buf {
            if b == b'\n' && self.last != b'/' && self.last != b'\n' {
                self.n.fetch_add(1, Ordering::Relaxed);
            }
            self.last = b;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn spawn(argv: &[String], cwd: Option<&Path>, stdin: Stdio, stdout: Stdio) -> Result<Child, String> {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]).stdin(stdin).stdout(stdout).stderr(Stdio::piped()).process_group(0);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.spawn().map_err(|e| format!("Could not start {}: {e}", argv[0]))
}

fn collect_stderr(child: &mut Child) -> JoinHandle<String> {
    let err = child.stderr.take();
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = err {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            s = String::from_utf8_lossy(&buf).into_owned();
            if s.len() > 8192 {
                let cut = s.len() - 8192;
                let cut = (cut..s.len()).find(|i| s.is_char_boundary(*i)).unwrap_or(0);
                s.drain(..cut);
            }
        }
        s
    })
}

fn kill_group(c: &Child) {
    unsafe { crate::os::kill(-(c.id() as i32), libc::SIGKILL) };
}

/// What a `Packer` reads.
pub enum Source<'a> {
    /// tar of `names` (relative to `dir`; NUL-separated with no NUL at the end is fine), recursing into folders or not
    Tar { dir: &'a Path, names: Vec<u8>, recursive: bool },
    File(&'a Path),
}

/// A local stream to send: tar (or a file) and a compressor, with the bytes read before compression counted.
pub struct Packer {
    procs: Vec<(String, Child, JoinHandle<String>)>,
    threads: Vec<JoinHandle<Result<(), String>>>,
    /// bytes of input (before compression)
    pub input: Arc<AtomicU64>,
    /// bytes of output (sent)
    pub output: Arc<AtomicU64>,
    out: Option<Box<dyn Read + Send>>,
}

pub fn pack(src: Source, codec: Codec) -> Result<Packer, String> {
    let input = Arc::new(AtomicU64::new(0));
    let output = Arc::new(AtomicU64::new(0));
    let mut procs = Vec::new();
    let mut threads = Vec::new();
    let produced: Box<dyn Read + Send> = match src {
        Source::Tar { dir, names, recursive } => {
            let mut argv: Vec<String> = vec!["tar".into(), "-c".into(), "-f".into(), "-".into()];
            if !recursive {
                argv.push("--no-recursion".into());
            }
            argv.extend(["--null".into(), "-T".into(), "-".into()]);
            let mut child = spawn(&argv, Some(dir), Stdio::piped(), Stdio::piped())?;
            let mut list = child.stdin.take().unwrap();
            std::thread::spawn(move || {
                let _ = list.write_all(&names);
            });
            let out = child.stdout.take().unwrap();
            let err = collect_stderr(&mut child);
            procs.push(("tar".to_string(), child, err));
            Box::new(out)
        }
        Source::File(p) => Box::new(crate::os::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?),
    };
    let out: Box<dyn Read + Send> = if codec.is_none() {
        Box::new(CountRead { inner: CountRead { inner: produced, n: input.clone() }, n: output.clone() })
    } else {
        let mut comp = spawn(&codec.compress_argv(), None, Stdio::piped(), Stdio::piped())?;
        let mut sink = comp.stdin.take().unwrap();
        let counted = input.clone();
        let mut from = produced;
        threads.push(std::thread::spawn(move || {
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = match from.read(&mut buf) {
                    Ok(0) => return Ok(()),
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.to_string()),
                };
                counted.fetch_add(n as u64, Ordering::Relaxed);
                if sink.write_all(&buf[..n]).is_err() {
                    return Ok(()); // the compressor is gone: its own error tells why
                }
            }
        }));
        let out = comp.stdout.take().unwrap();
        let err = collect_stderr(&mut comp);
        procs.push((codec.name().to_string(), comp, err));
        Box::new(CountRead { inner: out, n: output.clone() })
    };
    Ok(Packer { procs, threads, input, output, out: Some(out) })
}

impl Packer {
    /// The stream to send (once).
    pub fn take(&mut self) -> Box<dyn Read + Send> {
        self.out.take().unwrap_or_else(|| Box::new(std::io::empty()))
    }

    pub fn kill(&self) {
        for (_, c, _) in &self.procs {
            kill_group(c);
        }
    }

    /// Waits for the processes; an error tells what failed. tar's exit code 1 (a file changed while it was read) is
    /// not an error.
    pub fn finish(mut self) -> Result<(), String> {
        self.out = None;
        let mut first: Option<String> = None;
        for t in self.threads.drain(..) {
            if let Ok(Err(e)) = t.join() {
                first.get_or_insert(format!("Reading the files failed: {e}"));
            }
        }
        for (name, mut c, err) in self.procs.drain(..) {
            let status = c.wait();
            let text = err.join().unwrap_or_default();
            let code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
            let bad = if name == "tar" { code >= 2 || code < 0 } else { code != 0 };
            if bad {
                let why = last_lines(&text, 2);
                first.get_or_insert(if name == "tar" {
                    format!("Packing the files failed: {}", if why.is_empty() { "tar failed".into() } else { why })
                } else {
                    format!("{name} failed: {}", if why.is_empty() { format!("exit code {code}") } else { why })
                });
            }
        }
        match first {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Where an `Unpacker` writes.
pub enum Sink<'a> {
    /// unpack a tar stream into this folder (made first)
    Tar(&'a Path),
    /// a file (created or emptied)
    File(&'a Path),
}

/// A local stream to receive: a decompressor and tar (or a file), counting the bytes after decompression.
pub struct Unpacker {
    procs: Vec<(String, Child, JoinHandle<String>)>,
    threads: Vec<JoinHandle<Result<(), String>>>,
    /// bytes after decompression
    pub input: Arc<AtomicU64>,
    /// files unpacked so far (tar -v)
    pub names: Arc<AtomicUsize>,
    writer: Option<Box<dyn Write + Send>>,
}

pub fn unpack(sink: Sink, codec: Codec) -> Result<Unpacker, String> {
    let input = Arc::new(AtomicU64::new(0));
    let names = Arc::new(AtomicUsize::new(0));
    let mut procs = Vec::new();
    let mut threads = Vec::new();
    let consumer: Box<dyn Write + Send> = match sink {
        Sink::Tar(dir) => {
            crate::os::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let argv: Vec<String> = ["tar", "-x", "-v", "-f", "-", "--no-same-owner"].iter().map(|s| s.to_string()).collect();
            let mut child = spawn(&argv, Some(dir), Stdio::piped(), Stdio::piped())?;
            let mut listed = child.stdout.take().unwrap();
            let n = names.clone();
            threads.push(std::thread::spawn(move || {
                let mut count = NameCount::new(n);
                let _ = std::io::copy(&mut listed, &mut count);
                Ok(())
            }));
            let stdin: ChildStdin = child.stdin.take().unwrap();
            let err = collect_stderr(&mut child);
            procs.push(("tar".to_string(), child, err));
            Box::new(stdin)
        }
        Sink::File(p) => Box::new(std::io::BufWriter::with_capacity(1 << 20, crate::os::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?)),
    };
    let writer: Box<dyn Write + Send> = if codec.is_none() {
        Box::new(CountWrite { inner: consumer, n: input.clone() })
    } else {
        let mut dec = spawn(&codec.decompress_argv(), None, Stdio::piped(), Stdio::piped())?;
        let mut out = dec.stdout.take().unwrap();
        let mut into = CountWrite { inner: consumer, n: input.clone() };
        threads.push(std::thread::spawn(move || {
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = match out.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.to_string()),
                };
                into.write_all(&buf[..n]).map_err(|e| format!("Writing the files failed: {e}"))?;
            }
            into.flush().map_err(|e| format!("Writing the files failed: {e}"))
        }));
        let stdin = dec.stdin.take().unwrap();
        let err = collect_stderr(&mut dec);
        procs.insert(0, (codec.name().to_string(), dec, err));
        Box::new(stdin)
    };
    Ok(Unpacker { procs, threads, input, names, writer: Some(writer) })
}

impl Unpacker {
    pub fn writer(&mut self) -> &mut (dyn Write + Send) {
        self.writer.as_mut().expect("unpacker writer").as_mut()
    }

    pub fn kill(&self) {
        for (_, c, _) in &self.procs {
            kill_group(c);
        }
    }

    pub fn finish(mut self) -> Result<(), String> {
        let mut first: Option<String> = None;
        if let Some(mut w) = self.writer.take() {
            if let Err(e) = w.flush() {
                first = Some(format!("Writing the files failed: {e}"));
            }
        }
        for (name, mut c, err) in self.procs.drain(..) {
            let status = c.wait();
            let text = err.join().unwrap_or_default();
            let code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
            if code != 0 {
                let why = last_lines(&text, 2);
                first.get_or_insert(if name == "tar" {
                    format!("Unpacking the files failed: {}", if why.is_empty() { format!("tar exit code {code}") } else { why })
                } else {
                    format!("{name} failed: {}", if why.is_empty() { format!("exit code {code}") } else { why })
                });
            }
        }
        for t in self.threads.drain(..) {
            if let Ok(Err(e)) = t.join() {
                first.get_or_insert(e);
            }
        }
        match first {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

// ---------- a command with streams, on a dedicated SSH connection ----------

pub struct Ended {
    pub code: i32,
    /// the end of its error output
    pub stderr: String,
}

impl Ended {
    /// "tar: x: Cannot open: Permission denied" or "exit code N"
    pub fn why(&self) -> String {
        let w = last_lines(&self.stderr, 2);
        if w.is_empty() { format!("exit code {}", self.code) } else { w }
    }
}

/// Runs `command` on a session nobody else uses (it is switched to non-blocking while it runs): `stdin` is streamed
/// in, the output goes to `stdout`, and `tick` (about every 100 ms) returns false to stop.
/// A link that died (Wi-Fi gone, VPN dropped, the server rebooted) is noticed after `seconds` instead of the
/// kernel's ~15 minutes of retries (or never, for a read): data not acknowledged for that long fails the socket.
#[cfg(windows)]
pub fn dead_link_timeout(tcp: &std::net::TcpStream, seconds: u32) {
    // (Windows: keepalive, and TCP_MAXRT, its limit of retransmission time)
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{setsockopt, IPPROTO_TCP, SOL_SOCKET, SO_KEEPALIVE, TCP_MAXRT};
    let s = tcp.as_raw_socket() as usize;
    let (on, secs): (u32, u32) = (1, seconds);
    unsafe {
        setsockopt(s, SOL_SOCKET, SO_KEEPALIVE, &on as *const u32 as *const u8, 4);
        setsockopt(s, IPPROTO_TCP, TCP_MAXRT, &secs as *const u32 as *const u8, 4);
    }
}

#[cfg(unix)]
pub fn dead_link_timeout(tcp: &std::net::TcpStream, seconds: u32) {
    use crate::os::posix::fd::AsRawFd;
    let fd = tcp.as_raw_fd();
    let on: libc::c_int = 1;
    let ms: libc::c_uint = seconds * 1000;
    unsafe {
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, &on as *const _ as *const libc::c_void, std::mem::size_of_val(&on) as libc::socklen_t);
        libc::setsockopt(fd, libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, &ms as *const _ as *const libc::c_void, std::mem::size_of_val(&ms) as libc::socklen_t);
    }
}

/// Watches the link of a session while a command runs. A command that only prints (or prints nothing for a while)
/// sends no data, so a dead connection would never fail it: libssh2 then just reports "nothing to read" for ever.
/// An SSH keepalive every 15 seconds gives the socket something to fail on (see `dead_link_timeout`).
pub struct LinkWatch {
    next: Instant,
}

impl Default for LinkWatch {
    fn default() -> LinkWatch {
        LinkWatch { next: Instant::now() + Duration::from_secs(15) }
    }
}

impl LinkWatch {
    /// Err when the connection is gone. Call it in the loop that pumps the channel (the session needs
    /// `set_keepalive(_, n)` with n > 0, or libssh2 sends nothing).
    pub fn check(&mut self, sess: &ssh2::Session) -> Result<(), String> {
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_secs(15);
        match sess.keepalive_send() {
            Ok(_) => Ok(()),
            // would block: the socket is full, the next one tells
            Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => Ok(()),
            Err(e) => Err(format!("The connection to the server was lost ({}).", e.message())),
        }
    }
}

pub fn pump(sess: &ssh2::Session, command: &str, mut stdin: Option<&mut dyn Read>, mut stdout: Option<&mut dyn Write>, tick: &mut dyn FnMut() -> bool) -> Result<Ended, String> {
    sess.set_blocking(true);
    sess.set_timeout(30_000);
    let opened = (|| {
        let mut ch = sess.channel_session().map_err(|e| format!("SSH: {}", e.message()))?;
        ch.exec(command).map_err(|e| format!("SSH: {}", e.message()))?;
        Ok::<_, String>(ch)
    })();
    sess.set_timeout(0);
    let mut ch = opened?;
    sess.set_blocking(false);
    let mut inbuf = vec![0u8; 256 * 1024];
    let mut outbuf = vec![0u8; 256 * 1024];
    let (mut filled, mut off) = (0usize, 0usize);
    let mut input_done = stdin.is_none();
    let mut eof_sent = false;
    let mut err_tail: Vec<u8> = Vec::new();
    let mut last_tick = Instant::now();
    let keep_tail = |tail: &mut Vec<u8>, data: &[u8]| {
        tail.extend_from_slice(data);
        if tail.len() > 16 * 1024 {
            tail.drain(..tail.len() - 8 * 1024);
        }
    };
    let mut link = LinkWatch::default();
    let failure: Option<String> = loop {
        let mut busy = false;
        if let Err(e) = link.check(sess) {
            break Some(e);
        }
        if last_tick.elapsed() >= Duration::from_millis(100) {
            last_tick = Instant::now();
            if !tick() {
                break Some("Cancelled.".into());
            }
        }
        if !input_done {
            if off >= filled {
                let src = stdin.as_mut().unwrap();
                match src.read(&mut inbuf) {
                    Ok(0) => input_done = true,
                    Ok(n) => {
                        filled = n;
                        off = 0;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break Some(format!("Reading the files failed: {e}")),
                }
                busy = true;
            }
            if off < filled {
                match ch.write(&inbuf[off..filled]) {
                    Ok(n) => {
                        off += n;
                        busy |= n > 0;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => break Some(format!("SSH: {e}")),
                }
            }
        } else if !eof_sent {
            match ch.send_eof() {
                Ok(()) => eof_sent = true,
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => {}
                Err(_) => eof_sent = true,
            }
        }
        // drain what the server sent (several reads in a row while data comes)
        let mut out_failed = None;
        for _ in 0..16 {
            match ch.read(&mut outbuf) {
                Ok(n) if n > 0 => {
                    busy = true;
                    if let Some(w) = stdout.as_mut() {
                        if let Err(e) = w.write_all(&outbuf[..n]) {
                            out_failed = Some(format!("Writing the files failed: {e}"));
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        if let Some(f) = out_failed {
            break Some(f);
        }
        if let Ok(n) = ch.stderr().read(&mut outbuf) {
            if n > 0 {
                busy = true;
                keep_tail(&mut err_tail, &outbuf[..n]);
            }
        }
        if ch.eof() {
            break None;
        }
        if !busy {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    if let Some(f) = failure {
        let _ = ch.close();
        sess.set_blocking(true);
        return Err(f);
    }
    sess.set_blocking(true);
    sess.set_timeout(30_000);
    loop {
        match ch.read(&mut outbuf) {
            Ok(n) if n > 0 => {
                if let Some(w) = stdout.as_mut() {
                    w.write_all(&outbuf[..n]).map_err(|e| format!("Writing the files failed: {e}"))?;
                }
            }
            _ => break,
        }
    }
    loop {
        match ch.stderr().read(&mut outbuf) {
            Ok(n) if n > 0 => keep_tail(&mut err_tail, &outbuf[..n]),
            _ => break,
        }
    }
    let _ = ch.wait_close();
    sess.set_timeout(0);
    Ok(Ended { code: ch.exit_status().unwrap_or(-1), stderr: String::from_utf8_lossy(&err_tail).into_owned() })
}

/// The link speed of a server, measured on a dedicated session (or remembered).
pub fn link_speed(key: &str, sess: &ssh2::Session) -> Option<f64> {
    if let Some(s) = known_speed(key) {
        return Some(s);
    }
    let cmd = sink_command();
    let s = measure(&mut |data: &[u8]| {
        let mut r: &[u8] = data;
        let e = pump(sess, &cmd, Some(&mut r), None, &mut || true)?;
        if e.code == 0 { Ok(()) } else { Err(e.why()) }
    })?;
    remember_speed(key, s);
    Some(s)
}

// ---------- rsync over the system ssh ----------

fn rsync_ok_map() -> &'static Mutex<HashMap<String, Remembered<bool>>> {
    static M: OnceLock<Mutex<HashMap<String, Remembered<bool>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The HostKeyAlgorithms for a host key type.
fn host_key_algorithms(kind: &str) -> String {
    match kind {
        "ssh-rsa" => "rsa-sha2-512,rsa-sha2-256,ssh-rsa".into(),
        k => k.to_string(),
    }
}

/// An argument of rsync's -e command line (rsync splits it at spaces and honours quotes, not backslashes).
fn e_arg(a: &str) -> Option<String> {
    if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "_./=:@,+-%[]".contains(c)) {
        return Some(a.to_string());
    }
    if !a.contains('\'') {
        return Some(format!("'{a}'"));
    }
    if !a.contains('"') {
        return Some(format!("\"{a}\""));
    }
    None
}

/// rsync to one saved SSH server through the system ssh.
pub struct Rsync {
    /// the -e value
    pub ssh: String,
    /// the host (alias) of the server
    pub host: String,
    password: String,
    server: Value,
    /// newer than 3.1: --info=progress2
    progress2: bool,
}

/// What the system ssh needs to reach the server as the app does: its port, key, user and extra arguments (the alias
/// brings its ~/.ssh/config block: HostName, ProxyJump, ProxyCommand), the host key the app checked (`host_key`: the
/// type and the blob of the key of the app's connection) in a known_hosts file of its own, and either BatchMode (keys,
/// agent) or the saved password through the askpass helper.
pub fn rsync_for(srv: &Value, password: &str, host_key: Option<(&str, &[u8])>) -> Result<Rsync, String> {
    let exe = server::find_ssh().ok_or(server::SSH_MISSING)?;
    let host = server::s(srv, "host").trim().to_string();
    if host.is_empty() || host.contains(':') || host.starts_with('-') {
        return Err("rsync: this host cannot be named in an rsync path.".into());
    }
    let mut args: Vec<String> = vec![exe];
    if let Some(p) = server::port(srv) {
        args.extend(["-p".into(), p.to_string()]);
    }
    let id = server::s(srv, "identityFile");
    if !id.is_empty() {
        args.extend(["-i".into(), server::expand_home(id).to_string_lossy().into_owned()]);
    }
    let user = server::s(srv, "username");
    if !user.is_empty() {
        args.extend(["-l".into(), user.to_string()]);
    }
    for a in server::split_args(server::s(srv, "args")) {
        let tty = a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| c == 't' || c == 'T');
        if !tty {
            args.push(a);
        }
    }
    for o in ["RequestTTY=no", "RemoteCommand=none", "PermitLocalCommand=no", "ConnectTimeout=20", "ServerAliveInterval=15", "ServerAliveCountMax=4", "ForwardX11=no", "ForwardAgent=no", "ClearAllForwardings=yes"] {
        args.extend(["-o".into(), o.into()]);
    }
    if let Some((kind, blob)) = host_key {
        let b64 = super::hash::b64(blob);
        let file = super::ssh::runtime_dir().join(format!("xfer-{}.known_hosts", super::hash::b64(&super::hash::sha256(server::s(srv, "id").as_bytes()))[..16].replace(['/', '+'], "_")));
        let port = server::port(srv).unwrap_or(22);
        let text = format!("nximus-xfer {kind} {b64}\n[nximus-xfer]:{port} {kind} {b64}\n");
        crate::os::fs::write(&file, text).map_err(|e| format!("known_hosts: {e}"))?;
        for o in [
            "HostKeyAlias=nximus-xfer".to_string(),
            format!("UserKnownHostsFile={}", file.display()),
            "GlobalKnownHostsFile=/dev/null".into(),
            "StrictHostKeyChecking=yes".into(),
            "CheckHostIP=no".into(),
            "UpdateHostKeys=no".into(),
            format!("HostKeyAlgorithms={}", host_key_algorithms(kind)),
        ] {
            args.extend(["-o".into(), o]);
        }
    }
    if password.is_empty() {
        args.extend(["-o".into(), "BatchMode=yes".into()]);
    } else {
        args.extend(["-o".into(), "NumberOfPasswordPrompts=1".into()]);
    }
    let ssh = args.iter().map(|a| e_arg(a)).collect::<Option<Vec<_>>>().ok_or("rsync: an ssh argument cannot be quoted for rsync.")?.join(" ");
    let progress2 = local_tools().rsync_version >= (3, 1);
    Ok(Rsync { ssh, host, password: password.to_string(), server: srv.clone(), progress2 })
}

/// Counters of a running rsync.
#[derive(Default)]
pub struct RsyncLive {
    pub bytes: AtomicU64,
    /// entries checked so far and in all (to-chk)
    pub checked: AtomicU64,
    pub entries: AtomicU64,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct RsyncStats {
    pub files: u64,
    pub transferred: u64,
    pub sent: u64,
    pub received: u64,
}

/// "      1,234,567  12%   10.50MB/s    0:00:10 (xfr#5, to-chk=95/100)": (bytes, (left, all)).
pub fn parse_progress2(line: &str) -> Option<(u64, Option<(u64, u64)>)> {
    let line = line.trim();
    let first = line.split_whitespace().next()?;
    if !first.starts_with(|c: char| c.is_ascii_digit()) || !line.contains('%') {
        return None;
    }
    let bytes = progress_bytes(first)?;
    let chk = line.split("to-chk=").nth(1).and_then(|rest| {
        let rest = rest.trim_end_matches(')');
        let (a, b) = rest.split_once('/')?;
        Some((a.trim().parse().ok()?, b.trim().trim_end_matches(')').parse().ok()?))
    });
    Some((bytes, chk))
}

/// The byte count of a progress line: "1,234,567" (rsync < 3.4), "1234567B" (rsync 3.4+ prints a unit even with
/// --no-human-readable) or, should a human-readable size slip through, "1.23M".
fn progress_bytes(word: &str) -> Option<u64> {
    let unit_at = word.find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.')).unwrap_or(word.len());
    let (num, unit) = word.split_at(unit_at);
    let scale: f64 = match unit.trim_end_matches(['B', 'b']).to_ascii_uppercase().trim_end_matches('I') {
        "" => {
            // no unit, or a bare "B": separators are thousands separators
            return num.replace([',', '.'], "").parse().ok();
        }
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let v: f64 = num.replace(',', ".").parse().ok()?;
    Some((v * scale) as u64)
}

pub fn parse_rsync_stats(text: &str) -> RsyncStats {
    let num = |key: &str| -> u64 {
        text.lines().find_map(|l| l.trim().strip_prefix(key)).map(|v| v.trim().split_whitespace().next().unwrap_or("0").replace([',', '.'], "")).and_then(|v| v.parse().ok()).unwrap_or(0)
    };
    RsyncStats {
        files: num("Number of regular files transferred:"),
        transferred: num("Total transferred file size:"),
        sent: num("Total bytes sent:"),
        received: num("Total bytes received:"),
    }
}

impl Rsync {
    fn askpass_env(&self) -> Vec<(String, String)> {
        if self.password.is_empty() {
            return Vec::new();
        }
        super::ssh::terminal_launch(&self.server, Some(&self.password)).map(|(_, _, env)| env).unwrap_or_default()
    }

    fn prepare(&self, cmd: &mut Command) {
        cmd.envs(self.askpass_env());
        // no terminal: nothing can ever be asked there
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    /// `host:path`
    pub fn remote(&self, path: &str) -> String {
        format!("{}:{path}", self.host)
    }

    /// Does the system ssh log in and find rsync on the server? Remembered under `key` for a while.
    pub fn works(&self, key: &str) -> bool {
        if let Some(ok) = recall(rsync_ok_map(), key) {
            return ok;
        }
        let ok = self.try_login();
        keep(rsync_ok_map(), key, ok);
        ok
    }

    fn try_login(&self) -> bool {
        let argv = server::split_args(&self.ssh);
        let Some((exe, rest)) = argv.split_first() else { return false };
        let mut cmd = Command::new(exe);
        cmd.args(rest).arg(&self.host).arg("rsync --version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        self.prepare(&mut cmd);
        let Ok(mut child) = cmd.spawn() else { return false };
        let mut out = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            s
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if started.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    unsafe { crate::os::kill(-(child.id() as i32), libc::SIGKILL) };
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let text = reader.join().unwrap_or_default();
        status.is_some_and(|s| s.success()) && text.contains("rsync") && text.contains("version")
    }

    /// Runs rsync with `args` (sources and destination included; -e, progress and --stats are added). `input` goes to
    /// its stdin (a --files-from=- list). `tick` gets the counters about every 100 ms and returns false to stop.
    pub fn run(&self, args: &[OsString], input: Option<Vec<u8>>, tick: &mut dyn FnMut(&RsyncLive) -> bool) -> Result<RsyncStats, String> {
        let mut cmd = Command::new("rsync");
        cmd.arg("-e").arg(&self.ssh).arg("--stats");
        if self.progress2 {
            cmd.args(["--info=progress2", "--no-inc-recursive", "--no-human-readable"]);
        }
        cmd.args(args).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.prepare(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("Could not start rsync: {e}"))?;
        if let (Some(data), Some(mut sin)) = (input, child.stdin.take()) {
            std::thread::spawn(move || {
                let _ = sin.write_all(&data);
            });
        }
        let live = Arc::new(RsyncLive::default());
        let mut out = child.stdout.take().unwrap();
        let l2 = live.clone();
        let reader = std::thread::spawn(move || {
            let mut all = String::new();
            let mut cur = String::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                for ch in String::from_utf8_lossy(&buf[..n]).chars() {
                    if ch == '\r' || ch == '\n' {
                        if let Some((b, chk)) = parse_progress2(&cur) {
                            l2.bytes.store(b, Ordering::Relaxed);
                            if let Some((left, all_n)) = chk {
                                l2.entries.store(all_n, Ordering::Relaxed);
                                l2.checked.store(all_n.saturating_sub(left), Ordering::Relaxed);
                            }
                        } else if !cur.trim().is_empty() {
                            all.push_str(&cur);
                            all.push('\n');
                        }
                        cur.clear();
                    } else {
                        cur.push(ch);
                    }
                }
            }
            all.push_str(&cur);
            all
        });
        let err = collect_stderr(&mut child);
        let mut stopped = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) => {}
                Err(_) => break None,
            }
            if !stopped && !tick(&live) {
                stopped = true;
                unsafe { crate::os::kill(-(child.id() as i32), libc::SIGTERM) };
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let text = reader.join().unwrap_or_default();
        let errs = err.join().unwrap_or_default();
        if stopped {
            return Err("Cancelled.".into());
        }
        let code = status.and_then(|s| s.code()).unwrap_or(-1);
        if code != 0 {
            let why = last_lines(&errs, 2);
            return Err(format!("rsync failed (exit code {code}){}", if why.is_empty() { String::new() } else { format!(": {why}") }));
        }
        Ok(parse_rsync_stats(&text))
    }
}

// ---------- content hashes ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashKind {
    Xxh128,
    Sha256,
}

impl HashKind {
    pub fn command(self) -> &'static str {
        match self {
            HashKind::Xxh128 => "xxhsum -H2",
            HashKind::Sha256 => "sha256sum",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            HashKind::Xxh128 => "xxh128",
            HashKind::Sha256 => "sha256",
        }
    }
}

/// The fastest hash both sides have.
pub fn choose_hash(local: &Tools, remote: &Tools) -> Option<HashKind> {
    if local.xxh128 && remote.xxh128 {
        Some(HashKind::Xxh128)
    } else if local.sha256 && remote.sha256 {
        Some(HashKind::Sha256)
    } else {
        None
    }
}

/// On the server: the hashes of the files whose NUL-separated names come on stdin, relative to `dir`.
pub fn remote_hash_script(dir: &str, kind: HashKind) -> String {
    sh(&format!("cd {} && xargs -0 {} -- 2>/dev/null; exit 0", shq(dir), kind.command()))
}

/// "hash  name" lines (sha256sum, xxhsum) into name -> hash. A name with a newline or a backslash is escaped by those
/// programs (the line then starts with '\'), as is undone here.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let (escaped, line) = match line.strip_prefix('\\') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let Some((hash, name)) = line.split_once("  ").or_else(|| line.split_once(" *")) else { continue };
        if hash.is_empty() || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let name = if escaped { name.replace("\\n", "\n").replace("\\\\", "\\") } else { name.to_string() };
        out.insert(name, hash.to_ascii_lowercase());
    }
    out
}

/// The hashes of files of this machine (relative names under `dir`), by the system's hash program on every core.
pub fn local_sums(dir: &Path, names: &[String], kind: HashKind) -> Result<HashMap<String, String>, String> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let jobs = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).min(8).to_string();
    let per = (names.len() / 8).clamp(1, 64).to_string();
    let mut argv: Vec<String> = vec!["xargs".into(), "-0".into(), "-P".into(), jobs, "-n".into(), per];
    argv.extend(kind.command().split(' ').map(String::from));
    argv.push("--".into());
    let mut child = spawn(&argv, Some(dir), Stdio::piped(), Stdio::piped())?;
    let list: Vec<u8> = names.iter().flat_map(|n| n.bytes().chain(std::iter::once(0))).collect();
    let mut sin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        let _ = sin.write_all(&list);
    });
    // (stderr is drained while stdout is read: a thousand "No such file" lines would fill its pipe and block the hash program)
    let errs = collect_stderr(&mut child);
    let mut out = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).map_err(|e| e.to_string())?;
    let _ = errs.join();
    let _ = child.wait();
    Ok(parse_sums(&out))
}

/// The NUL-separated list of names (a tar -T / xargs -0 input).
pub fn nul_list<S: AsRef<str>>(names: &[S]) -> Vec<u8> {
    names.iter().flat_map(|n| n.as_ref().bytes().chain(std::iter::once(0))).collect()
}

/// The names of the entries of a local folder (for packing its content, not the folder itself).
pub fn top_names(dir: &Path) -> Result<Vec<String>, String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    Ok(v)
}

/// A file of the scratch folder of this user (for tests and staging).
pub fn scratch(name: &str) -> PathBuf {
    super::ssh::runtime_dir().join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_and_codecs() {
        let t = parse_tools("has:tar\nhas:gnutar\nhas:zstd\nhas:rsync\nrsyncver:rsync  version 3.2.7  protocol version 31\nhas:xxh128\nhas:sha256sum\n");
        assert!(t.tar && t.gnu_tar && t.zstd && t.rsync && t.xxh128 && t.sha256 && !t.gzip);
        assert_eq!(t.rsync_version, (3, 2));
        let none = Tools::default();
        let gz = Tools { gzip: true, ..Default::default() };
        let both = Tools { gzip: true, zstd: true, ..Default::default() };
        assert_eq!(choose_codec(Some(100e6), false, &both, &both), Codec::None);
        assert_eq!(choose_codec(Some(20e6), false, &both, &both), Codec::Zstd(3));
        assert_eq!(choose_codec(Some(5e6), false, &both, &both), Codec::Zstd(6));
        assert_eq!(choose_codec(Some(0.5e6), false, &both, &both), Codec::Zstd(12));
        assert_eq!(choose_codec(Some(0.5e6), true, &both, &both), Codec::None);
        assert_eq!(choose_codec(Some(5e6), false, &both, &gz), Codec::Gzip(6));
        assert_eq!(choose_codec(Some(5e6), false, &both, &none), Codec::None);
        assert_eq!(Codec::Zstd(3).compress_sh(), "zstd -T0 -3 -q -c");
        assert_eq!(choose_hash(&t, &t), Some(HashKind::Xxh128));
        assert_eq!(choose_hash(&t, &Tools { sha256: true, ..Default::default() }), Some(HashKind::Sha256));
    }

    #[test]
    fn packed_files() {
        assert!(is_packed("a.ZIP") && is_packed("x.tar.gz") && is_packed("v.mkv"));
        assert!(!is_packed("a.txt") && !is_packed(".png") && !is_packed("zip"));
        assert!(mostly_packed([("a.jpg", 800u64), ("b.txt", 200)]));
        assert!(!mostly_packed([("a.jpg", 600u64), ("b.txt", 400)]));
        assert!(!mostly_packed(Vec::<(String, u64)>::new()));
    }

    #[test]
    fn tar_math() {
        assert_eq!(tar_size([1u64, 512, 0], 1), 512 + 512 + 512 + 512 + 512 + 512 + 1024);
        assert_eq!(scale(50, 100, 1000), 500);
        assert_eq!(scale(200, 100, 1000), 1000);
        let s = parse_dir_stats("3 2 1000 600 2048\n").unwrap();
        assert_eq!((s.files, s.others, s.bytes, s.packed), (3, 2, 1000, 600));
        assert_eq!(s.tar, 2048 + 5 * 512 + 1024);
        assert!(parse_dir_stats("x").is_none());
        assert_eq!(remote_tar_failure("tar: a: file changed as we read it\nNX-TAR-FAILED 1\n"), None);
        assert_eq!(remote_tar_failure("NX-TAR-FAILED 2\n"), Some(2));
        let n = Arc::new(AtomicUsize::new(0));
        let mut c = NameCount::new(n.clone());
        c.write_all(b"./\n./a/\n./a/b.txt\n./c").unwrap();
        c.write_all(b"\n").unwrap();
        assert_eq!(n.load(Ordering::Relaxed), 2);
        assert_eq!(shq("it's"), "'it'\\''s'");
    }

    #[test]
    fn rsync_output() {
        assert_eq!(parse_progress2("     1,234,567  12%   10.50MB/s    0:00:10 (xfr#5, to-chk=95/100)"), Some((1234567, Some((95, 100)))));
        assert_eq!(parse_progress2("  32768 100%  0.00kB/s  0:00:00"), Some((32768, None)));
        assert_eq!(parse_progress2("sending incremental file list"), None);
        // rsync 3.4+ with --no-human-readable
        assert_eq!(parse_progress2("       20000000B   2% 80838995B/s    0:00:00 (xfr#1, to-chk=39/40)"), Some((20000000, Some((39, 40)))));
        assert_eq!(parse_progress2("          32768B   0%       0B/s    0:00:00  "), Some((32768, None)));
        assert_eq!(parse_progress2("  1.50M  12%  1.00MB/s  0:00:01"), Some((1572864, None)));
        let s = parse_rsync_stats("Number of files: 10\nNumber of regular files transferred: 3\nTotal transferred file size: 1,024 bytes\nTotal bytes sent: 2,000\nTotal bytes received: 35\n");
        assert_eq!(s, RsyncStats { files: 3, transferred: 1024, sent: 2000, received: 35 });
        assert_eq!(e_arg("/a b/k").as_deref(), Some("'/a b/k'"));
        assert_eq!(e_arg("-oFoo=bar").as_deref(), Some("-oFoo=bar"));
        assert_eq!(host_key_algorithms("ssh-rsa"), "rsa-sha2-512,rsa-sha2-256,ssh-rsa");
    }

    #[test]
    fn sums() {
        let m = parse_sums("ba78  a b.txt\n\\06b0  x\\ny\nzz  bad\n");
        assert_eq!(m.get("a b.txt").map(String::as_str), Some("ba78"));
        assert_eq!(m.get("x\ny").map(String::as_str), Some("06b0"));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn local_streams() {
        // pack + unpack through zstd and gzip on this machine (when they are there)
        let tools = local_tools();
        if !tools.tar {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("nx-xfer-local-{}", std::process::id()));
        let src = tmp.join("src");
        crate::os::fs::create_dir_all(src.join("d")).unwrap();
        crate::os::fs::write(src.join("a.txt"), "hello ".repeat(10_000)).unwrap();
        crate::os::fs::write(src.join("d/b.bin"), noise(100_000)).unwrap();
        for codec in [Codec::None, Codec::Zstd(3), Codec::Gzip(1)] {
            if (codec.name() == "zstd" && !tools.zstd) || (codec.name() == "gzip" && !tools.gzip) {
                continue;
            }
            let dst = tmp.join(format!("dst-{}", codec.name()));
            let mut p = pack(Source::Tar { dir: &src, names: nul_list(&top_names(&src).unwrap()), recursive: true }, codec).unwrap();
            let mut u = unpack(Sink::Tar(&dst), codec).unwrap();
            let mut r = p.take();
            std::io::copy(&mut r, u.writer()).unwrap();
            drop(r);
            p.finish().unwrap();
            let names = u.names.clone();
            u.finish().unwrap();
            assert_eq!(crate::os::fs::read(dst.join("a.txt")).unwrap().len(), 60_000, "{codec:?}");
            assert_eq!(crate::os::fs::read(dst.join("d/b.bin")).unwrap(), noise(100_000));
            assert_eq!(names.load(Ordering::Relaxed), 2);
        }
        let sums = local_sums(&src, &["a.txt".to_string(), "d/b.bin".to_string()], if tools.xxh128 { HashKind::Xxh128 } else { HashKind::Sha256 });
        if tools.sha256 || tools.xxh128 {
            assert_eq!(sums.unwrap().len(), 2);
        }
        let _ = crate::os::fs::remove_dir_all(&tmp);
    }
}
