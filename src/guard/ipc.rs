//! The guard's socket ($XDG_RUNTIME_DIR/neximus-guard.sock, only the user may open it): one JSON line in, one JSON
//! line out, one request per connection. The app asks for the status every two seconds and sends the commands of the
//! Guard tab (reload the settings, pause, resume, lower, kill).
#[cfg(unix)]
use crate::os::posix::libc;
use super::engine::Engine;
use parking_lot::Mutex;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use crate::os::posix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const MAX_LINE: usize = 64 * 1024;

pub fn runtime_dir() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("neximus-{}", super::procfs::uid())));
    let _ = crate::os::fs::create_dir_all(&dir);
    dir
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("neximus-guard.sock")
}

static SHARED: OnceLock<Arc<Mutex<Engine>>> = OnceLock::new();

/// The engine of this process (when it runs one).
pub fn shared() -> Option<Arc<Mutex<Engine>>> {
    SHARED.get().cloned()
}

pub fn engine_running() -> bool {
    crate::os::net::unix_connect(socket_path()).is_ok()
}

/// Answers requests for `engine` in a thread. False when the socket cannot be made (another engine has it).
pub fn serve(engine: Arc<Mutex<Engine>>) -> bool {
    let path = socket_path();
    if crate::os::net::unix_connect(&path).is_ok() {
        return false;
    }
    let _ = crate::os::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return false };
    use crate::os::posix::fs::PermissionsExt;
    let _ = crate::os::fs::set_permissions(&path, crate::os::fs::Permissions::from_mode(0o600));
    let _ = SHARED.set(engine.clone());
    std::thread::Builder::new()
        .name("neximus-guard-ipc".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                // only our own user (the socket's mode already says so; the peer's uid is checked too)
                if peer_uid(&stream) != Some(super::procfs::uid()) {
                    continue;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let Ok(read) = stream.try_clone() else { continue };
                let mut line = String::new();
                let mut r = BufReader::new(read).take(MAX_LINE as u64);
                if r.read_line(&mut line).is_err() {
                    continue;
                }
                let req: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                let resp = engine.lock().command(&req);
                let mut w = stream;
                let _ = w.write_all(resp.to_string().as_bytes());
                let _ = w.write_all(b"\n");
            }
        })
        .is_ok()
}

/// (Windows: the socket is in the user's own folder, which only the user can open)
#[cfg(windows)]
fn peer_uid(_s: &UnixStream) -> Option<u32> {
    Some(super::procfs::uid())
}

#[cfg(unix)]
fn peer_uid(s: &UnixStream) -> Option<u32> {
    use crate::os::posix::io::AsRawFd;
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len) };
    (r == 0).then_some(cred.uid)
}

/// One request to the engine.
pub fn request(req: &Value) -> Result<Value, String> {
    let mut s = crate::os::net::unix_connect(socket_path()).map_err(|_| "the guard is not running".to_string())?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    s.write_all(req.to_string().as_bytes()).map_err(|e| e.to_string())?;
    s.write_all(b"\n").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).take(16 * 1024 * 1024).read_line(&mut line).map_err(|e| e.to_string())?;
    serde_json::from_str(line.trim()).map_err(|e| format!("bad answer from the guard: {e}"))
}

use std::io::Read;
