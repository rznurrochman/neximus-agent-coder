//! The transfer queue of the Files menu (legacy/server/files.js transfer, #pump, #run): uploads and downloads of files
//! and whole folders between this machine and a Files session, 2 at a time per server, with progress and speed.
//! They run on threads of their own, so they go on while other menus are shown.
//!
//! Over SSH each job picks the fastest way it can (`Method`, shown in the job's row) and falls back to the next one when
//! a way fails early:
//! - a folder: one tar stream over an SSH connection of its own, compressed with zstd (gzip without it) when the link
//!   is slow and the files are not compressed already ("tar+zstd", "tar")
//! - a folder or a big file that is already on the other side: rsync (only changed parts move; an interrupted file
//!   is kept and reused), when both sides have rsync and the system ssh logs in to the server ("rsync")
//! - a big file: several SFTP connections at once, each with its own part of the file ("sftp ×4"); a compressible
//!   file over a slow link goes as one zstd stream instead ("ssh+zstd")
//! - a small file, and FTP / FTPS: one SFTP (or FTP) stream, as before
//!
//! An interrupted SFTP transfer keeps what arrived (cut back to the part that arrived whole); trying it again while the
//! app runs goes on from there when the source did not change.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::fs::{self, RemoteFs};
use super::xfer::{self, Codec};
use super::{local, sessions, ssh};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const MAX_RUNNING_PER_SERVER: usize = 2;
const KEEP_FINISHED: usize = 100;
/// Below this a single file goes as one SFTP stream on the session's connection (nothing to set up).
const SMALL: u64 = 4 * 1024 * 1024;
/// From this size a file is split between several SFTP connections.
const BIG: u64 = 32 * 1024 * 1024;
/// SFTP connections of one parallel job.
const WORKERS: usize = 4;
const BUF: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Done,
    Error,
    Cancelled,
}

impl JobState {
    pub fn active(self) -> bool {
        matches!(self, JobState::Queued | JobState::Running)
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub color: String,
    pub direction: Direction,
    pub name: String,
    /// full paths of the source and the target
    pub local: String,
    pub remote: String,
    pub state: JobState,
    pub dir: bool,
    pub bytes: u64,
    pub total: Option<u64>,
    pub files: usize,
    pub files_done: usize,
    /// bytes per second (a running average; the overall average once done)
    pub speed: f64,
    pub error: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// the local side is root's (through sudo)
    pub root: bool,
    /// how it goes: "tar+zstd", "rsync", "sftp ×4", "sftp", "ftp" ("" until it started)
    pub method: String,
    cancel: Arc<AtomicBool>,
    sample: (i64, u64),
    /// bytes that were there already (a resumed transfer), left out of the average speed
    base: u64,
}

fn jobs() -> &'static Mutex<Vec<Job>> {
    static J: OnceLock<Mutex<Vec<Job>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(Vec::new()))
}

static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Grows with every change of the queue (the Files menu redraws when it changed).
pub fn generation() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

pub fn list() -> Vec<Job> {
    jobs().lock().clone()
}

/// The servers with transfers queued or running.
pub fn busy_servers() -> Vec<String> {
    jobs().lock().iter().filter(|j| j.state.active()).map(|j| j.server_id.clone()).collect()
}

/// Queues transfers: `items` are (local path, remote path), the full paths of source and target.
pub fn transfer(server_id: &str, server_name: &str, color: &str, direction: Direction, items: &[(String, String)], root: bool) -> Result<(), String> {
    if !sessions::is_connected(server_id) {
        return Err("Not connected. Click Connect first.".into());
    }
    if items.is_empty() {
        return Err("Nothing to transfer.".into());
    }
    let mut new = Vec::new();
    for (l, r) in items {
        let local = local::local_path(l)?.to_string_lossy().into_owned();
        let remote = fs::remote_path(r)?;
        let name = if direction == Direction::Upload { Path::new(&local).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { fs::remote_name(&remote).to_string() };
        new.push(Job {
            id: crate::agents::uuid(),
            server_id: server_id.to_string(),
            server_name: server_name.to_string(),
            color: color.to_string(),
            direction,
            name,
            local,
            remote,
            state: JobState::Queued,
            dir: false,
            bytes: 0,
            total: None,
            files: 0,
            files_done: 0,
            speed: 0.0,
            error: None,
            created_at: fs::now_ms(),
            started_at: None,
            ended_at: None,
            root,
            method: String::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            sample: (0, 0),
            base: 0,
        });
    }
    jobs().lock().extend(new);
    trim();
    pump();
    changed();
    Ok(())
}

pub fn cancel(job_id: &str) {
    let mut list = jobs().lock();
    if let Some(j) = list.iter_mut().find(|j| j.id == job_id) {
        match j.state {
            JobState::Queued => {
                j.state = JobState::Cancelled;
                j.ended_at = Some(fs::now_ms());
            }
            JobState::Running => j.cancel.store(true, Ordering::Relaxed),
            _ => {}
        }
    }
    drop(list);
    changed();
}

/// Queues a failed or cancelled transfer again (an interrupted SFTP file goes on from where it stopped).
pub fn retry(job_id: &str) -> Result<(), String> {
    {
        let mut list = jobs().lock();
        let j = list.iter_mut().find(|j| j.id == job_id).ok_or("This transfer is gone.")?;
        if !matches!(j.state, JobState::Error | JobState::Cancelled) {
            return Ok(());
        }
        if !sessions::is_connected(&j.server_id) {
            return Err("Not connected. Click Connect first.".into());
        }
        j.state = JobState::Queued;
        j.bytes = 0;
        j.base = 0;
        j.files_done = 0;
        j.speed = 0.0;
        j.error = None;
        j.method.clear();
        j.started_at = None;
        j.ended_at = None;
        j.created_at = fs::now_ms();
        j.cancel = Arc::new(AtomicBool::new(false));
    }
    pump();
    changed();
    Ok(())
}

/// Cancels every transfer of a server (before its session closes).
pub fn cancel_server(server_id: &str) {
    let ids: Vec<String> = jobs().lock().iter().filter(|j| j.server_id == server_id && j.state.active()).map(|j| j.id.clone()).collect();
    for id in ids {
        cancel(&id);
    }
}

pub fn clear_finished() {
    jobs().lock().retain(|j| j.state.active());
    changed();
}

fn trim() {
    let mut list = jobs().lock();
    let finished: Vec<String> = list.iter().filter(|j| !j.state.active()).map(|j| j.id.clone()).collect();
    if finished.len() > KEEP_FINISHED {
        let drop: Vec<String> = finished[..finished.len() - KEEP_FINISHED].to_vec();
        list.retain(|j| !drop.contains(&j.id));
    }
}

fn pump() {
    let mut start = Vec::new();
    {
        let mut list = jobs().lock();
        let n = list.len();
        for i in 0..n {
            if list[i].state != JobState::Queued {
                continue;
            }
            let sid = list[i].server_id.clone();
            let running = list.iter().filter(|j| j.server_id == sid && j.state == JobState::Running).count();
            if running >= MAX_RUNNING_PER_SERVER {
                continue;
            }
            let now = fs::now_ms();
            let j = &mut list[i];
            j.state = JobState::Running;
            j.started_at = Some(now);
            j.sample = (now, 0);
            start.push(j.clone());
        }
    }
    for job in start {
        std::thread::Builder::new()
            .name("transfer".into())
            .spawn(move || {
                let id = job.id.clone();
                let result = run(&job);
                finish(&id, result);
                trim();
                pump();
                changed();
            })
            .ok();
    }
}

fn update(id: &str, f: impl FnOnce(&mut Job)) {
    if let Some(j) = jobs().lock().iter_mut().find(|j| j.id == id) {
        f(j);
    }
    changed();
}

fn finish(id: &str, result: Result<(), String>) {
    update(id, |j| {
        let now = fs::now_ms();
        j.ended_at = Some(now);
        if j.cancel.load(Ordering::Relaxed) {
            j.state = JobState::Cancelled;
            return;
        }
        match result {
            Ok(()) => {
                j.state = JobState::Done;
                let secs = ((now - j.started_at.unwrap_or(now)) as f64 / 1000.0).max(0.001);
                j.speed = j.total.unwrap_or(j.bytes).saturating_sub(j.base) as f64 / secs;
                j.bytes = j.total.unwrap_or(j.bytes);
            }
            Err(e) => {
                j.state = JobState::Error;
                j.error = Some(e);
            }
        }
    });
    if let Some(s) = jobs().lock().iter().find(|j| j.id == id).and_then(|j| sessions::get(&j.server_id)) {
        s.touch();
    }
}

fn progress(id: &str, bytes: u64) {
    progress_files(id, bytes, None);
}

fn progress_files(id: &str, bytes: u64, files_done: Option<usize>) {
    let mut list = jobs().lock();
    if let Some(j) = list.iter_mut().find(|j| j.id == id) {
        if j.state != JobState::Running {
            return;
        }
        j.bytes = bytes;
        if let Some(f) = files_done {
            j.files_done = if j.files > 0 { f.min(j.files) } else { f };
        }
        let now = fs::now_ms();
        let dt = now - j.sample.0;
        if dt >= 500 {
            let instant = (bytes.saturating_sub(j.sample.1)) as f64 * 1000.0 / dt as f64;
            j.speed = if j.speed > 0.0 { j.speed * 0.6 + instant * 0.4 } else { instant };
            j.sample = (now, bytes);
        }
    }
    drop(list);
    changed();
}

/// A new way of moving the job: its label, and the counters from zero (or from what is there already).
fn begin(id: &str, method: &str, base: u64) {
    update(id, |j| {
        j.method = method.to_string();
        j.bytes = base;
        j.base = base;
        j.files_done = 0;
        j.speed = 0.0;
        j.sample = (fs::now_ms(), base);
    });
}

struct Plan {
    dir: bool,
    /// (local, remote) folders to make
    dirs: Vec<(PathBuf, String)>,
    /// (local, remote, size)
    files: Vec<(PathBuf, String, u64)>,
}

fn plan_local(local: &Path, remote: &str) -> Result<Plan, String> {
    let m = crate::os::fs::metadata(local).map_err(|_| format!("{} does not exist.", local.display()))?;
    if !m.nx_is_dir() {
        return Ok(Plan { dir: false, dirs: vec![], files: vec![(local.to_path_buf(), remote.to_string(), m.len())] });
    }
    let mut plan = Plan { dir: true, dirs: vec![(local.to_path_buf(), remote.to_string())], files: vec![] };
    fn walk(l: &Path, r: &str, plan: &mut Plan) -> Result<(), String> {
        let mut entries: Vec<_> = crate::os::fs::read_dir(l).map_err(|e| format!("{}: {e}", l.display()))?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            let cl = e.path();
            let cr = fs::join_remote(r, &name);
            if ft.nx_is_dir() {
                plan.dirs.push((cl.clone(), cr.clone()));
                walk(&cl, &cr, plan)?;
            } else if ft.nx_is_file() {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                plan.files.push((cl, cr, size));
            }
        }
        Ok(())
    }
    walk(local, remote, &mut plan)?;
    Ok(plan)
}

fn plan_remote(rfs: &mut dyn RemoteFs, remote: &str, local: &Path) -> Result<Plan, String> {
    let (dir, size) = rfs.stat(remote).ok_or_else(|| format!("{remote} does not exist."))?;
    if !dir {
        return Ok(Plan { dir: false, dirs: vec![], files: vec![(local.to_path_buf(), remote.to_string(), size.unwrap_or(0))] });
    }
    let mut plan = Plan { dir: true, dirs: vec![(local.to_path_buf(), remote.to_string())], files: vec![] };
    fn walk(rfs: &mut dyn RemoteFs, r: &str, l: &Path, plan: &mut Plan) -> Result<(), String> {
        for e in rfs.list(r)? {
            // a name from the server must never climb out of the target folder
            if !fs::safe_name(&e.name) {
                continue;
            }
            let cr = fs::join_remote(r, &e.name);
            let cl = l.join(&e.name);
            if e.dir && !e.link {
                plan.dirs.push((cl.clone(), cr.clone()));
                walk(rfs, &cr, &cl, plan)?;
            } else if !e.dir {
                plan.files.push((cl, cr, e.size.unwrap_or(0)));
            }
        }
        Ok(())
    }
    walk(rfs, remote, local, &mut plan)?;
    Ok(plan)
}

/// What a job moves, in numbers.
#[derive(Clone, Debug, Default)]
struct Stats {
    files: usize,
    bytes: u64,
    /// bytes in files that are compressed already
    packed: u64,
    /// the length of a tar stream of it
    tar: u64,
}

fn stats_of(plan: &Plan) -> Stats {
    let bytes = plan.files.iter().map(|f| f.2).sum();
    let packed = plan.files.iter().filter(|f| xfer::is_packed(&f.1)).map(|f| f.2).sum();
    Stats { files: plan.files.len(), bytes, packed, tar: xfer::tar_size(plan.files.iter().map(|f| f.2), plan.dirs.len()) }
}

fn stage() -> Result<PathBuf, String> {
    let dir = super::ssh::runtime_dir().join(format!("transfer-{}", crate::agents::uuid()));
    crate::os::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn run(job: &Job) -> Result<(), String> {
    let session = sessions::get(&job.server_id).ok_or("Disconnected.")?;
    let cancelled = || job.cancel.load(Ordering::Relaxed);
    if cancelled() {
        return Err("Cancelled.".into());
    }
    // as root, the local side is a staging folder: root's file is copied into it before an upload, a download is
    // moved from it into place afterwards
    let mut temp: Option<PathBuf> = None;
    let mut local = PathBuf::from(&job.local);
    if job.root {
        let t = stage()?;
        if job.direction == Direction::Upload {
            local = local::root_copy_out(&job.local, &t).map_err(|e| e.to_string())?;
        } else {
            local = t.join(Path::new(&job.local).file_name().unwrap_or_default());
        }
        temp = Some(t);
    }
    #[cfg(test)]
    let legacy = LEGACY.load(Ordering::Relaxed);
    #[cfg(not(test))]
    let legacy = false;
    let result = (|| {
        if session.ssh().is_some() && !legacy {
            run_ssh(job, &session, &local)?;
        } else {
            let mut rfs = session.open()?;
            run_plain(job, &session, &mut *rfs, &local)?;
        }
        if job.root && job.direction == Direction::Download {
            local::root_move_in(&local, &job.local).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if let Some(t) = temp {
        let _ = crate::os::fs::remove_dir_all(t);
    }
    result
}

/// FTP / FTPS: file by file on one connection.
fn run_plain(job: &Job, session: &sessions::FileSession, rfs: &mut dyn RemoteFs, local: &Path) -> Result<(), String> {
    begin(&job.id, &session.protocol().replace("-implicit", ""), 0);
    let cancelled = || job.cancel.load(Ordering::Relaxed);
    let plan = if job.direction == Direction::Upload { plan_local(local, &job.remote)? } else { plan_remote(rfs, &job.remote, local)? };
    let total: u64 = plan.files.iter().map(|f| f.2).sum();
    update(&job.id, |j| {
        j.dir = plan.dir;
        j.total = Some(total);
        j.files = plan.files.len();
    });
    for (l, r) in &plan.dirs {
        if job.direction == Direction::Download {
            crate::os::fs::create_dir_all(l).map_err(|e| format!("{}: {e}", l.display()))?;
        } else if !rfs.stat(r).is_some_and(|s| s.0) {
            rfs.mkdir(r)?;
        }
    }
    let mut base = 0u64;
    for (l, r, size) in &plan.files {
        if cancelled() {
            return Err("Cancelled.".to_string());
        }
        let id = job.id.clone();
        let cancel = job.cancel.clone();
        let b = base;
        let mut on = move |done: u64| {
            progress(&id, b + done);
            !cancel.load(Ordering::Relaxed)
        };
        let r2 = if job.direction == Direction::Download { rfs.download(r, l, &mut on) } else { rfs.upload(l, r, &mut on) };
        if let Err(e) = r2 {
            if job.direction == Direction::Download {
                let _ = crate::os::fs::remove_file(l);
            }
            return Err(e);
        }
        base += size;
        update(&job.id, |j| {
            j.bytes = base;
            j.files_done += 1;
        });
    }
    Ok(())
}

/// The ways of moving a job over SSH, fastest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    /// SFTP over this many connections at once
    Sftp(usize),
    /// one tar stream over an SSH exec channel
    Tar(Codec),
    /// one file as a compressed stream over an SSH exec channel
    Stream(Codec),
    /// rsync over the system ssh (compressing or not)
    Rsync(bool),
}

impl Method {
    fn label(self) -> String {
        match self {
            Method::Sftp(1) => "sftp".into(),
            Method::Sftp(n) => format!("sftp ×{n}"),
            Method::Tar(c) if c.is_none() => "tar".into(),
            Method::Tar(c) => format!("tar+{}", c.name()),
            Method::Stream(c) => format!("ssh+{}", c.name()),
            Method::Rsync(false) => "rsync".into(),
            Method::Rsync(true) => "rsync -z".into(),
        }
    }
}

/// What a job knows before it picks its ways.
#[derive(Clone, Debug, Default)]
struct Facts {
    dir: bool,
    /// the file's size, or every file's
    bytes: u64,
    files: usize,
    /// the target is there already (a file or a folder)
    dest_exists: bool,
    /// an earlier try left part of the file: go on from this byte
    resume: Option<u64>,
    /// a connection of its own could be opened (for streams)
    own_conn: bool,
    local: xfer::Tools,
    remote: xfer::Tools,
    /// rsync logs in with the system ssh
    rsync: bool,
    codec: Option<Codec>,
}

/// The ways to try, in order (the last one always works when the server works).
fn choose(f: &Facts) -> Vec<Method> {
    let codec = f.codec.unwrap_or(Codec::None);
    let mut m = Vec::new();
    if let Some(at) = f.resume {
        m.push(Method::Sftp(if f.bytes.saturating_sub(at) >= BIG { WORKERS } else { 1 }));
    }
    if f.dest_exists && f.rsync && f.local.rsync && f.remote.rsync && (f.dir || f.bytes >= SMALL) && f.resume.is_none() {
        m.push(Method::Rsync(!codec.is_none()));
    }
    if f.dir {
        if f.own_conn && f.local.tar && f.remote.tar {
            m.push(Method::Tar(codec));
        }
        m.push(Method::Sftp(if f.files > 1 || f.bytes >= BIG { WORKERS } else { 1 }));
    } else {
        if f.own_conn && !codec.is_none() && f.bytes >= SMALL {
            m.push(Method::Stream(codec));
        }
        m.push(Method::Sftp(if f.bytes >= BIG { WORKERS } else { 1 }));
    }
    m.dedup();
    m
}

#[cfg(test)]
static FORCE: Mutex<Option<Method>> = Mutex::new(None);
/// tests: the file-by-file loop of FTP over SFTP too (how every transfer went before)
#[cfg(test)]
static LEGACY: AtomicBool = AtomicBool::new(false);

fn mtime_secs(m: &crate::os::fs::Metadata) -> i64 {
    use crate::os::posix::fs::MetadataExt;
    m.mtime()
}

fn run_ssh(job: &Job, session: &Arc<sessions::FileSession>, local: &Path) -> Result<(), String> {
    let up = job.direction == Direction::Upload;
    let cancelled = || job.cancel.load(Ordering::Relaxed);
    let main = session.ssh().ok_or("Not an SSH server.")?;
    let sftp = main.sftp()?;
    // the source
    let (dir, size, src_mtime) = if up {
        let m = crate::os::fs::metadata(local).map_err(|_| format!("{} does not exist.", local.display()))?;
        (m.nx_is_dir(), if m.nx_is_dir() { 0 } else { m.len() }, mtime_secs(&m))
    } else {
        let st = sftp.stat(Path::new(&job.remote)).map_err(|_| format!("{} does not exist.", job.remote))?;
        (st.nx_is_dir(), if st.nx_is_dir() { 0 } else { st.size.unwrap_or(0) }, st.mtime.unwrap_or(0) as i64)
    };
    // the target
    let (dest_exists, dest_len) = if up {
        match sftp.stat(Path::new(&job.remote)) {
            Ok(st) => (true, (!st.nx_is_dir()).then(|| st.size.unwrap_or(0))),
            Err(_) => (false, None),
        }
    } else if job.root {
        (false, None) // the staging folder is empty
    } else {
        match crate::os::fs::metadata(local) {
            Ok(m) => (true, (!m.nx_is_dir()).then(|| m.len())),
            Err(_) => (false, None),
        }
    };
    let resume = if dir || job.root { None } else { resume_from(job, local, &job.remote, size, src_mtime, dest_len) };
    update(&job.id, |j| j.dir = dir);
    if !dir {
        update(&job.id, |j| {
            j.total = Some(size);
            j.files = 1;
        });
    }
    let item = |start: u64| Item { local: local.to_path_buf(), remote: job.remote.clone(), size, start };

    #[cfg(test)]
    let forced = *FORCE.lock();
    #[cfg(not(test))]
    let forced: Option<Method> = None;

    // a small file: one SFTP stream on the session's connection, nothing to set up
    if !dir && size < SMALL && resume.is_none() && forced.is_none() {
        begin(&job.id, "sftp", 0);
        return sftp_files(job, session, None, &[], vec![item(0)], 1, up);
    }

    // a connection of its own (streams use it alone; SFTP uses it as one of its connections)
    let own = session.connect_more().ok();
    let probe_on: &ssh::Conn = own.as_ref().unwrap_or(&main);
    let remote_tools = xfer::remote_tools(&job.server_id, |cmd| probe_on.exec(cmd, Duration::from_secs(20)).map(|o| o.stdout));
    let local_tools = xfer::local_tools();
    let mut plan: Option<Plan> = None;
    let stats = if !dir {
        Stats { files: 1, bytes: size, packed: if xfer::is_packed(&job.name) { size } else { 0 }, tar: xfer::tar_size([size], 0) }
    } else if up {
        let p = plan_local(local, &job.remote)?;
        let s = stats_of(&p);
        plan = Some(p);
        s
    } else {
        let counted = if remote_tools.find_printf && remote_tools.awk {
            probe_on.exec(&xfer::dir_stats_script(&job.remote), Duration::from_secs(300)).ok().filter(|o| o.code == 0).and_then(|o| xfer::parse_dir_stats(&o.stdout))
        } else {
            None
        };
        match counted {
            Some(d) => Stats { files: d.files, bytes: d.bytes, packed: d.packed, tar: d.tar },
            None => {
                let mut rfs = session.open()?;
                let p = plan_remote(&mut *rfs, &job.remote, local)?;
                let s = stats_of(&p);
                plan = Some(p);
                s
            }
        }
    };
    update(&job.id, |j| {
        j.total = Some(stats.bytes);
        j.files = stats.files;
    });
    if cancelled() {
        return Err("Cancelled.".into());
    }
    // the compression: none on a LAN or for compressed files
    let mostly_packed = stats.bytes > 0 && stats.packed as f64 >= stats.bytes as f64 * 0.7;
    let can_compress = !mostly_packed && ((local_tools.zstd && remote_tools.zstd) || (local_tools.gzip && remote_tools.gzip));
    let speed = match (&own, can_compress) {
        (Some(c), true) => xfer::link_speed(&job.server_id, &c.session),
        _ => None,
    };
    let codec = xfer::choose_codec(speed, mostly_packed, &local_tools, &remote_tools);
    // rsync, when the target is there already (only then has it something to compare with)
    let mut rsync = None;
    let rsync_needed = forced.map(|m| matches!(m, Method::Rsync(_))).unwrap_or(dest_exists && (dir || size >= SMALL) && resume.is_none());
    if rsync_needed && local_tools.rsync && remote_tools.rsync {
        rsync = rsync_for(job, session, &main);
    }
    let facts = Facts { dir, bytes: stats.bytes, files: stats.files, dest_exists, resume, own_conn: own.is_some(), local: local_tools, remote: remote_tools, rsync: rsync.is_some(), codec: Some(codec) };
    let methods = match forced {
        Some(m) => vec![m],
        None => choose(&facts),
    };

    let mut own = own;
    let mut last = String::from("Nothing could move the files.");
    for (i, m) in methods.iter().enumerate() {
        if cancelled() {
            return Err("Cancelled.".into());
        }
        let at = if matches!(m, Method::Sftp(_)) { resume.unwrap_or(0) } else { 0 };
        begin(&job.id, &format!("{}{}", m.label(), if at > 0 { " (resumed)" } else { "" }), at);
        let r = match *m {
            Method::Sftp(n) => {
                if dir {
                    if plan.is_none() {
                        let mut rfs = session.open()?;
                        plan = Some(if up { plan_local(local, &job.remote)? } else { plan_remote(&mut *rfs, &job.remote, local)? });
                    }
                    let p = plan.as_ref().unwrap();
                    let items = p.files.iter().map(|(l, r, s)| Item { local: l.clone(), remote: r.clone(), size: *s, start: 0 }).collect();
                    let items = with_resume(job, items, up, &sftp);
                    sftp_files(job, session, own.take(), &p.dirs, items, n, up)
                } else {
                    sftp_files(job, session, own.take(), &[], vec![item(at)], n, up)
                }
            }
            Method::Tar(c) => match &own {
                Some(conn) => tar_folder(job, conn, local, &stats, c),
                None => Err("No connection of its own.".into()),
            },
            Method::Stream(c) => match &own {
                Some(conn) => stream_file(job, conn, local, size, c),
                None => Err("No connection of its own.".into()),
            },
            Method::Rsync(z) => match &rsync {
                Some(r) => rsync_job(job, r, local, dir, z, &stats),
                None => Err("rsync cannot reach the server.".into()),
            },
        };
        match r {
            Ok(()) => return Ok(()),
            Err(e) if cancelled() => return Err(e),
            Err(e) => {
                // a way that failed early gives way to the next one; one that failed half-way says why
                let moved = jobs().lock().iter().find(|j| j.id == job.id).map(|j| j.bytes.saturating_sub(j.base)).unwrap_or(0);
                last = e;
                if i + 1 == methods.len() || (stats.bytes > 0 && moved > stats.bytes / 4) {
                    break;
                }
            }
        }
    }
    Err(last)
}

/// rsync to this session's server through the system ssh, when a login with it works.
fn rsync_for(job: &Job, session: &sessions::FileSession, main: &ssh::Conn) -> Option<xfer::Rsync> {
    let (blob, _) = main.session.host_key()?;
    let kind = ssh::blob_type(blob);
    let r = xfer::rsync_for(&session.server, session.password(), Some((&kind, blob))).ok()?;
    r.works(&job.server_id).then_some(r)
}

fn tick_of<'a>(job: &'a Job, total: u64, tar: Option<u64>, input: Arc<AtomicU64>, names: Arc<AtomicUsize>) -> impl FnMut() -> bool + 'a {
    move || {
        let done = input.load(Ordering::Relaxed);
        let bytes = match tar {
            Some(t) => xfer::scale(done, t, total),
            None => done.min(total),
        };
        let n = names.load(Ordering::Relaxed);
        progress_files(&job.id, bytes, (n > 0).then_some(n));
        !job.cancel.load(Ordering::Relaxed)
    }
}

fn remote_failed(e: &xfer::Ended, codec: Codec) -> String {
    if e.code == 127 {
        return format!("tar{} is not installed on the server.", if codec.is_none() { String::new() } else { format!(" or {}", codec.name()) });
    }
    format!("On the server: {}", e.why())
}

/// A folder as one tar stream over the job's own connection.
fn tar_folder(job: &Job, conn: &ssh::Conn, local: &Path, stats: &Stats, codec: Codec) -> Result<(), String> {
    let cancelled = || job.cancel.load(Ordering::Relaxed);
    if job.direction == Direction::Upload {
        let names = xfer::nul_list(&xfer::top_names(local)?);
        let mut p = xfer::pack(xfer::Source::Tar { dir: local, names, recursive: true }, codec)?;
        let listed = Arc::new(AtomicUsize::new(0));
        let mut count = xfer::NameCount::new(listed.clone());
        let mut tick = tick_of(job, stats.bytes, Some(stats.tar), p.input.clone(), listed);
        let mut reader = p.take();
        let r = xfer::pump(&conn.session, &xfer::remote_unpack(&job.remote, codec), Some(&mut reader), Some(&mut count), &mut tick);
        drop(reader);
        if !matches!(&r, Ok(e) if e.code == 0) {
            p.kill();
        }
        let packed = p.finish();
        let ended = r?;
        if ended.code != 0 {
            return Err(remote_failed(&ended, codec));
        }
        packed
    } else {
        let mut u = xfer::unpack(xfer::Sink::Tar(local), codec)?;
        let mut tick = tick_of(job, stats.bytes, Some(stats.tar), u.input.clone(), u.names.clone());
        let r = xfer::pump(&conn.session, &xfer::remote_pack(&job.remote, codec), None, Some(u.writer()), &mut tick);
        if r.is_err() {
            u.kill();
        }
        let unpacked = u.finish();
        let ended = match r {
            Ok(e) => e,
            Err(e) if cancelled() => return Err(e),
            Err(e) => return Err(unpacked.err().unwrap_or(e)),
        };
        if ended.code != 0 || xfer::remote_tar_failure(&ended.stderr).is_some() {
            return Err(remote_failed(&ended, codec));
        }
        unpacked
    }
}

/// One file as a compressed stream over the job's own connection.
fn stream_file(job: &Job, conn: &ssh::Conn, local: &Path, size: u64, codec: Codec) -> Result<(), String> {
    let cancelled = || job.cancel.load(Ordering::Relaxed);
    let none = Arc::new(AtomicUsize::new(0));
    if job.direction == Direction::Upload {
        let mut p = xfer::pack(xfer::Source::File(local), codec)?;
        let mut tick = tick_of(job, size, None, p.input.clone(), none);
        let mut reader = p.take();
        let r = xfer::pump(&conn.session, &xfer::remote_write(&job.remote, codec), Some(&mut reader), None, &mut tick);
        drop(reader);
        if !matches!(&r, Ok(e) if e.code == 0) {
            p.kill();
        }
        let packed = p.finish();
        let ended = r?;
        if ended.code != 0 {
            return Err(remote_failed(&ended, codec));
        }
        packed
    } else {
        let mut u = xfer::unpack(xfer::Sink::File(local), codec)?;
        let mut tick = tick_of(job, size, None, u.input.clone(), none);
        let r = xfer::pump(&conn.session, &xfer::remote_read(&job.remote, codec), None, Some(u.writer()), &mut tick);
        if r.is_err() {
            u.kill();
        }
        let unpacked = u.finish();
        let ended = match r {
            Ok(e) => e,
            Err(e) if cancelled() => return Err(e),
            Err(e) => return Err(unpacked.err().unwrap_or(e)),
        };
        if ended.code != 0 {
            let _ = crate::os::fs::remove_file(local);
            return Err(remote_failed(&ended, codec));
        }
        unpacked
    }
}

/// rsync of a folder (its content into the target folder) or a file.
fn rsync_job(job: &Job, r: &xfer::Rsync, local: &Path, dir: bool, compress: bool, stats: &Stats) -> Result<(), String> {
    let mut args: Vec<OsString> = ["-s", "-rlpt", "--partial"].iter().map(OsString::from).collect();
    if compress {
        args.push("-z".into());
    }
    let l = if dir { format!("{}/", local.display()) } else { local.display().to_string() };
    let rm = r.remote(&if dir { format!("{}/", job.remote.trim_end_matches('/')) } else { job.remote.clone() });
    if job.direction == Direction::Upload {
        args.push(l.into());
        args.push(rm.into());
    } else {
        args.push(rm.into());
        args.push(l.into());
    }
    let total = stats.bytes;
    r.run(&args, None, &mut |live| {
        let checked = live.checked.load(Ordering::Relaxed) as usize;
        progress_files(&job.id, live.bytes.load(Ordering::Relaxed).min(total), (checked > 0).then_some(checked));
        !job.cancel.load(Ordering::Relaxed)
    })
    .map(|_| ())
}

// ---------- SFTP, several connections at once ----------

#[derive(Clone, Debug)]
struct Item {
    local: PathBuf,
    remote: String,
    size: u64,
    /// the bytes there already (a resumed file)
    start: u64,
}

/// What an earlier, interrupted try left of a file (while the app runs).
#[derive(Clone, Debug, PartialEq)]
struct Partial {
    have: u64,
    size: u64,
    mtime: i64,
}

fn partials() -> &'static Mutex<HashMap<String, Partial>> {
    static P: OnceLock<Mutex<HashMap<String, Partial>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn partial_key(job: &Job, local: &Path, remote: &str) -> String {
    format!("{}\u{0}{:?}\u{0}{}\u{0}{remote}", job.server_id, job.direction, local.display())
}

/// Where to go on with a file: an earlier try of this job's kind left `have` bytes of it, the source did not change
/// since, and the target is still that long.
fn resume_from(job: &Job, local: &Path, remote: &str, size: u64, mtime: i64, dest_len: Option<u64>) -> Option<u64> {
    let p = partials().lock().get(&partial_key(job, local, remote)).cloned()?;
    (p.size == size && p.mtime == mtime && dest_len == Some(p.have) && p.have > 0 && p.have < size).then_some(p.have)
}

/// The files of a folder job that an earlier try left in part.
fn with_resume(job: &Job, mut items: Vec<Item>, up: bool, sftp: &ssh2::Sftp) -> Vec<Item> {
    if job.root || partials().lock().is_empty() {
        return items;
    }
    for it in items.iter_mut() {
        if !partials().lock().contains_key(&partial_key(job, &it.local, &it.remote)) {
            continue;
        }
        let (mtime, dest) = if up {
            (crate::os::fs::metadata(&it.local).map(|m| mtime_secs(&m)).unwrap_or(0), sftp.stat(Path::new(&it.remote)).ok().and_then(|s| s.size))
        } else {
            (sftp.stat(Path::new(&it.remote)).ok().and_then(|s| s.mtime).unwrap_or(0) as i64, crate::os::fs::metadata(&it.local).ok().map(|m| m.len()))
        };
        if let Some(at) = resume_from(job, &it.local, &it.remote, it.size, mtime, dest) {
            it.start = at;
        }
    }
    items
}

/// Moves files over `workers` SFTP connections: `first` (the job's own connection) and more of them (each a
/// connection of its own: several cores, several TCP windows), or channels of the session's connection when no more
/// can be opened. A big file is cut into one part per connection. When it stops half-way, each file is cut back to what
/// arrived whole and remembered for a retry.
fn sftp_files(job: &Job, session: &Arc<sessions::FileSession>, first: Option<ssh::Conn>, dirs: &[(PathBuf, String)], items: Vec<Item>, workers: usize, up: bool) -> Result<(), String> {
    let main = session.ssh().ok_or("Not an SSH server.")?;
    let main_sftp = main.sftp()?;
    // the parts: (item, start, length)
    let mut pieces: Vec<(usize, u64, u64)> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let left = it.size.saturating_sub(it.start);
        if left >= BIG && workers > 1 {
            let each = left.div_ceil(workers as u64);
            let mut at = it.start;
            while at < it.size {
                let len = each.min(it.size - at);
                pieces.push((i, at, len));
                at += len;
            }
        } else {
            pieces.push((i, it.start, left));
        }
    }
    let n = workers.min(pieces.len()).max(1);
    // the connections
    let mut conns: Vec<ssh::Conn> = Vec::new();
    if n > 1 || first.is_some() {
        conns.extend(first);
    }
    if n > 1 && n > conns.len() {
        let more = n - conns.len();
        let opened: Vec<Option<ssh::Conn>> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..more).map(|_| s.spawn(|| session.connect_more().ok())).collect();
            hs.into_iter().map(|h| h.join().ok().flatten()).collect()
        });
        conns.extend(opened.into_iter().flatten());
    }
    let mut sftps: Vec<ssh2::Sftp> = conns.iter().filter_map(|c| c.sftp().ok()).take(n).collect();
    while sftps.len() < n {
        sftps.push(main.sftp()?);
    }
    // the folders
    for (l, r) in dirs {
        if up {
            if !main_sftp.stat(Path::new(r)).is_ok_and(|s| s.nx_is_dir()) {
                main_sftp.mkdir(Path::new(r), 0o755).map_err(|e| format!("{r}: {}", fs::se(e)))?;
            }
        } else {
            crate::os::fs::create_dir_all(l).map_err(|e| format!("{}: {e}", l.display()))?;
        }
    }
    // a file in several parts is made (or emptied) once, before its parts are written
    let parts: Vec<usize> = (0..items.len()).map(|i| pieces.iter().filter(|p| p.0 == i).count()).collect();
    for (i, it) in items.iter().enumerate() {
        if parts[i] > 1 && it.start == 0 {
            if up {
                let mode = file_mode(&it.local);
                main_sftp.open_mode(Path::new(&it.remote), ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::TRUNCATE, mode, ssh2::OpenType::File).map_err(|e| format!("{}: {}", it.remote, fs::se(e)))?;
            } else {
                crate::os::fs::File::create(&it.local).map_err(|e| format!("{}: {e}", it.local.display()))?;
            }
        }
    }
    let done: Vec<AtomicU64> = pieces.iter().map(|_| AtomicU64::new(0)).collect();
    let left: Vec<AtomicUsize> = parts.iter().map(|n| AtomicUsize::new(*n)).collect();
    let opened: Vec<AtomicBool> = items.iter().map(|_| AtomicBool::new(false)).collect();
    let queue = Mutex::new((0..pieces.len()).collect::<std::collections::VecDeque<usize>>());
    let total = AtomicU64::new(0);
    let files_done = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let error: Mutex<Option<String>> = Mutex::new(None);
    let live = AtomicUsize::new(sftps.len());
    let base: u64 = items.iter().map(|i| i.start).sum();
    std::thread::scope(|s| {
        for sftp in sftps {
            let (items, pieces, parts, done, left, opened, queue, total, files_done, stop, error, live) = (&items, &pieces, &parts, &done, &left, &opened, &queue, &total, &files_done, &stop, &error, &live);
            s.spawn(move || {
                let mut buf = vec![0u8; BUF];
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(k) = queue.lock().pop_front() else { break };
                    let (i, start, len) = pieces[k];
                    let it = &items[i];
                    opened[i].store(true, Ordering::Relaxed);
                    let fresh = parts[i] == 1 && it.start == 0;
                    match copy_range(&sftp, it, start, len, fresh, up, &done[k], total, stop, &mut buf) {
                        Ok(()) => {
                            if left[i].fetch_sub(1, Ordering::Relaxed) == 1 {
                                files_done.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        Err(e) => {
                            error.lock().get_or_insert(e);
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                live.fetch_sub(1, Ordering::Relaxed);
            });
        }
        loop {
            let running = live.load(Ordering::Relaxed);
            progress_files(&job.id, base + total.load(Ordering::Relaxed), Some(files_done.load(Ordering::Relaxed)));
            if running == 0 {
                break;
            }
            if job.cancel.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    });
    drop(conns);
    let failed = error.lock().take().or_else(|| job.cancel.load(Ordering::Relaxed).then(|| "Cancelled.".to_string()));
    let Some(why) = failed else {
        if !job.root {
            let mut p = partials().lock();
            for it in &items {
                p.remove(&partial_key(job, &it.local, &it.remote));
            }
        }
        return Ok(());
    };
    // what arrived whole stays (and is remembered); a download that got nothing is removed
    for (i, it) in items.iter().enumerate() {
        let untouched = !opened[i].load(Ordering::Relaxed) && (parts[i] == 1 || it.start > 0);
        if left[i].load(Ordering::Relaxed) == 0 || untouched {
            continue;
        }
        let mut have = it.start;
        let mut mine: Vec<(u64, u64, u64)> = pieces.iter().enumerate().filter(|(_, p)| p.0 == i).map(|(k, p)| (p.1, p.2, done[k].load(Ordering::Relaxed))).collect();
        mine.sort_by_key(|p| p.0);
        for (start, len, d) in mine {
            have = start + d;
            if d < len {
                break;
            }
        }
        if up {
            let st = ssh2::FileStat { size: Some(have), uid: None, gid: None, perm: None, atime: None, mtime: None };
            let _ = main_sftp.setstat(Path::new(&it.remote), st);
        } else if have == 0 {
            let _ = crate::os::fs::remove_file(&it.local);
        } else if let Ok(f) = crate::os::fs::OpenOptions::new().write(true).open(&it.local) {
            let _ = f.set_len(have);
        }
        if !job.root && have > 0 {
            let mtime = if up { crate::os::fs::metadata(&it.local).map(|m| mtime_secs(&m)).unwrap_or(0) } else { main_sftp.stat(Path::new(&it.remote)).ok().and_then(|s| s.mtime).unwrap_or(0) as i64 };
            partials().lock().insert(partial_key(job, &it.local, &it.remote), Partial { have, size: it.size, mtime });
        }
    }
    Err(why)
}

fn file_mode(local: &Path) -> i32 {
    use crate::os::posix::fs::PermissionsExt;
    crate::os::fs::metadata(local).map(|m| (m.permissions().mode() & 0o777) as i32).unwrap_or(0o644)
}

/// One part of a file: `len` bytes from `start`, the target emptied first when `fresh`.
#[allow(clippy::too_many_arguments)]
fn copy_range(sftp: &ssh2::Sftp, it: &Item, start: u64, len: u64, fresh: bool, up: bool, done: &AtomicU64, total: &AtomicU64, stop: &AtomicBool, buf: &mut [u8]) -> Result<(), String> {
    let (mut src, mut dst): (Box<dyn Read>, Box<dyn Write>) = if up {
        let mut f = crate::os::fs::File::open(&it.local).map_err(|e| format!("{}: {e}", it.local.display()))?;
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let mut flags = ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE;
        if fresh {
            flags |= ssh2::OpenFlags::TRUNCATE;
        }
        let mut d = sftp.open_mode(Path::new(&it.remote), flags, file_mode(&it.local), ssh2::OpenType::File).map_err(|e| format!("{}: {}", it.remote, fs::se(e)))?;
        d.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        (Box::new(f), Box::new(d))
    } else {
        let mut f = sftp.open(Path::new(&it.remote)).map_err(|e| format!("{}: {}", it.remote, fs::se(e)))?;
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let mut d = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(fresh).open(&it.local).map_err(|e| format!("{}: {e}", it.local.display()))?;
        d.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        (Box::new(f), Box::new(d))
    };
    let mut left = len;
    while left > 0 {
        if stop.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        let want = (buf.len() as u64).min(left) as usize;
        let n = match src.read(&mut buf[..want]) {
            Ok(0) => return Err(format!("{} got shorter while it was copied.", if up { it.local.display().to_string() } else { it.remote.clone() })),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done.fetch_add(n as u64, Ordering::Relaxed);
        total.fetch_add(n as u64, Ordering::Relaxed);
        left -= n as u64;
    }
    dst.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod testing {
    //! Hooks for the sshd tests: force a way, read the remembered partial files.
    use super::*;

    pub fn force(m: Option<&str>) {
        LEGACY.store(m == Some("legacy"), Ordering::Relaxed);
        *FORCE.lock() = m.filter(|m| *m != "legacy").map(|m| match m {
            "sftp" => Method::Sftp(1),
            "sftp4" => Method::Sftp(WORKERS),
            "tar" => Method::Tar(Codec::None),
            "tar+zstd" => Method::Tar(Codec::Zstd(3)),
            "tar+gzip" => Method::Tar(Codec::Gzip(1)),
            "ssh+zstd" => Method::Stream(Codec::Zstd(3)),
            "rsync" => Method::Rsync(false),
            other => panic!("no method {other}"),
        });
    }

    pub fn partial_count() -> usize {
        partials().lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        let all = xfer::Tools { tar: true, gnu_tar: true, zstd: true, gzip: true, rsync: true, rsync_version: (3, 2), sha256: true, xxh128: true, find_printf: true, awk: true };
        Facts { dir: true, bytes: 100 << 20, files: 5000, dest_exists: false, resume: None, own_conn: true, local: all.clone(), remote: all, rsync: true, codec: Some(Codec::Zstd(3)) }
    }

    #[test]
    fn picks_ways() {
        let f = facts();
        assert_eq!(choose(&f), vec![Method::Tar(Codec::Zstd(3)), Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { dest_exists: true, ..f.clone() }), vec![Method::Rsync(true), Method::Tar(Codec::Zstd(3)), Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { own_conn: false, ..f.clone() }), vec![Method::Sftp(WORKERS)]);
        let mut no_tar = f.clone();
        no_tar.remote.tar = false;
        assert_eq!(choose(&no_tar), vec![Method::Sftp(WORKERS)]);
        // a big file
        let big = Facts { dir: false, files: 1, bytes: 1 << 30, codec: Some(Codec::None), ..f.clone() };
        assert_eq!(choose(&big), vec![Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { codec: Some(Codec::Zstd(6)), ..big.clone() }), vec![Method::Stream(Codec::Zstd(6)), Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { dest_exists: true, ..big.clone() }), vec![Method::Rsync(false), Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { dest_exists: true, rsync: false, ..big.clone() }), vec![Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { resume: Some(100), dest_exists: true, ..big.clone() }), vec![Method::Sftp(WORKERS)]);
        assert_eq!(choose(&Facts { resume: Some((1 << 30) - 10), ..big.clone() }), vec![Method::Sftp(1), Method::Sftp(WORKERS)]);
        // a middle-sized file
        assert_eq!(choose(&Facts { bytes: 10 << 20, ..big }), vec![Method::Sftp(1)]);
        assert_eq!(Method::Tar(Codec::Zstd(3)).label(), "tar+zstd");
        assert_eq!(Method::Sftp(4).label(), "sftp ×4");
    }

    #[test]
    fn resume_needs_the_same_source() {
        let job = Job {
            id: "j".into(),
            server_id: "s".into(),
            server_name: String::new(),
            color: String::new(),
            direction: Direction::Upload,
            name: "f".into(),
            local: "/l/f".into(),
            remote: "/r/f".into(),
            state: JobState::Running,
            dir: false,
            bytes: 0,
            total: None,
            files: 0,
            files_done: 0,
            speed: 0.0,
            error: None,
            created_at: 0,
            started_at: None,
            ended_at: None,
            root: false,
            method: String::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            sample: (0, 0),
            base: 0,
        };
        let l = Path::new("/l/f");
        partials().lock().insert(partial_key(&job, l, "/r/f"), Partial { have: 10, size: 100, mtime: 5 });
        assert_eq!(resume_from(&job, l, "/r/f", 100, 5, Some(10)), Some(10));
        assert_eq!(resume_from(&job, l, "/r/f", 100, 6, Some(10)), None, "the source changed");
        assert_eq!(resume_from(&job, l, "/r/f", 100, 5, Some(11)), None, "the target changed");
        assert_eq!(resume_from(&job, l, "/r/f", 101, 5, Some(10)), None);
        partials().lock().remove(&partial_key(&job, l, "/r/f"));
    }
}
