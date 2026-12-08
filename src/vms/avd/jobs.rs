//! Background jobs with progress and cancel (system image installs and removals, APK installs), shared by the
//! desktop and the web: `spawn` runs the work on a thread, `list`/`get` show its state, `cancel` asks it to stop,
//! `close` forgets a finished one.
use super::images::Progress;
use super::{SdkInfo, R};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct JobInfo {
    pub id: String,
    /// image-install | image-uninstall | apk-install | …
    pub kind: String,
    pub title: String,
    /// what it works on: the package, the serial…
    pub target: String,
    /// 0–100, None = unknown
    pub percent: Option<u8>,
    pub text: String,
    pub done: bool,
    /// done without an error
    pub ok: bool,
    pub error: Option<String>,
    pub cancelled: bool,
    /// unix seconds
    pub started: u64,
    pub finished: Option<u64>,
}

struct Job {
    info: Mutex<JobInfo>,
    cancel: AtomicBool,
}

static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());

/// What the work of a job gets: report progress, see whether it should stop.
pub struct JobCtx {
    job: Arc<Job>,
}

impl JobCtx {
    pub fn progress(&self, p: Progress) {
        let mut i = self.job.info.lock();
        if p.percent.is_some() {
            i.percent = p.percent;
        }
        if !p.text.is_empty() {
            i.text = p.text;
        }
    }
    pub fn cancelled(&self) -> bool {
        self.job.cancel.load(Ordering::Relaxed)
    }
    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.job.cancel
    }
}

/// Runs `work` on a thread as a job; returns its id at once.
pub fn spawn(kind: &str, title: &str, target: &str, work: impl FnOnce(&JobCtx) -> R<()> + Send + 'static) -> String {
    let id = crate::agents::uuid();
    let job = Arc::new(Job {
        info: Mutex::new(JobInfo { id: id.clone(), kind: kind.into(), title: title.into(), target: target.into(), text: "Starting…".into(), started: super::now_secs(), ..Default::default() }),
        cancel: AtomicBool::new(false),
    });
    {
        let mut all = JOBS.lock();
        // keep the list short: the oldest finished jobs go
        while all.iter().filter(|j| j.info.lock().done).count() >= 50 {
            match all.iter().position(|j| j.info.lock().done) {
                Some(i) => {
                    all.remove(i);
                }
                None => break,
            }
        }
        all.push(job.clone());
    }
    std::thread::spawn(move || {
        let ctx = JobCtx { job: job.clone() };
        let res = work(&ctx);
        let mut i = job.info.lock();
        i.done = true;
        i.finished = Some(super::now_secs());
        i.cancelled = job.cancel.load(Ordering::Relaxed);
        match res {
            Ok(()) => {
                i.ok = true;
                i.percent = Some(100);
                if i.text.is_empty() || i.text.ends_with('…') {
                    i.text = "Done".into();
                }
            }
            Err(e) => {
                i.text = if i.cancelled { "Cancelled".into() } else { "Failed".into() };
                i.error = Some(e);
            }
        }
    });
    id
}

/// All jobs, oldest first.
pub fn list() -> Vec<JobInfo> {
    JOBS.lock().iter().map(|j| j.info.lock().clone()).collect()
}

pub fn get(id: &str) -> Option<JobInfo> {
    JOBS.lock().iter().find(|j| j.info.lock().id == id).map(|j| j.info.lock().clone())
}

/// Asks a running job to stop (false when there is no such running job).
pub fn cancel(id: &str) -> bool {
    match JOBS.lock().iter().find(|j| j.info.lock().id == id) {
        Some(j) if !j.info.lock().done => {
            j.cancel.store(true, Ordering::Relaxed);
            j.info.lock().text = "Cancelling…".into();
            true
        }
        _ => false,
    }
}

/// Forgets a finished job (false when it runs or does not exist).
pub fn close(id: &str) -> bool {
    let mut all = JOBS.lock();
    let before = all.len();
    all.retain(|j| {
        let i = j.info.lock();
        i.id != id || !i.done
    });
    all.len() != before
}

fn busy(kind_prefix: &str, target: &str) -> bool {
    JOBS.lock().iter().any(|j| {
        let i = j.info.lock();
        !i.done && i.kind.starts_with(kind_prefix) && i.target == target
    })
}

/// Downloads and installs a system image as a job (see images::LICENCE_NOTE for the licences).
pub fn install_image(sdk: &SdkInfo, pkg: &str) -> R<String> {
    if !super::valid_pkg(pkg) {
        return Err(format!("Not a valid system image package: \"{pkg}\"."));
    }
    if busy("image-", pkg) {
        return Err(format!("{pkg} is already being installed or removed."));
    }
    sdk.tool("sdkmanager")?;
    sdk.need_java()?;
    let (sdk, p) = (sdk.clone(), pkg.to_string());
    Ok(spawn("image-install", &format!("Download {pkg}"), pkg, move |ctx| super::images::install(&sdk, &p, &|pr| ctx.progress(pr), ctx.cancel_flag())))
}

/// Removes a system image as a job.
pub fn uninstall_image(sdk: &SdkInfo, pkg: &str) -> R<String> {
    if !super::valid_pkg(pkg) {
        return Err(format!("Not a valid system image package: \"{pkg}\"."));
    }
    if busy("image-", pkg) {
        return Err(format!("{pkg} is already being installed or removed."));
    }
    sdk.tool("sdkmanager")?;
    sdk.need_java()?;
    let (sdk, p) = (sdk.clone(), pkg.to_string());
    Ok(spawn("image-uninstall", &format!("Remove {pkg}"), pkg, move |ctx| super::images::uninstall(&sdk, &p, &|pr| ctx.progress(pr), ctx.cancel_flag())))
}

/// Installs an APK as a job; `remove_after` deletes the file when it ends (the web's uploaded temp file).
pub fn install_apk(sdk: &SdkInfo, serial: &str, path: &std::path::Path, remove_after: bool) -> R<String> {
    super::check_serial(serial)?;
    sdk.tool("adb")?;
    let (sdk, s, p) = (sdk.clone(), serial.to_string(), path.to_path_buf());
    let name = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(spawn("apk-install", &format!("Install {name} on {serial}"), serial, move |ctx| {
        let r = super::adb::install_apk(&sdk, &s, &p, &|pr| ctx.progress(pr));
        if remove_after {
            let _ = crate::os::fs::remove_file(&p);
        }
        r.map(|_| ())
    }))
}
