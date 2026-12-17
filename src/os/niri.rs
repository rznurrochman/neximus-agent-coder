//! niri, the scrollable-tiling Wayland compositor: its IPC socket ($NIRI_SOCKET, one JSON request per line, one JSON
//! reply) for what Wayland gives an app no way to do itself, and where its config is (src/hotkey.rs binds the palette).
//!
//! Window focus first goes through xdg-activation (Raven, src/instance.rs); `focus_own_window` is the fallback for a
//! request that came without a token (the tray icon, a notification), and asks niri to focus the window of this
//! process (its pid) instead.
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// The IPC socket of the niri session this process runs in.
pub fn socket() -> Option<PathBuf> {
    std::env::var_os("NIRI_SOCKET").filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// True inside a niri session.
pub fn running() -> bool {
    socket().is_some_and(|s| s.exists())
}

/// One request (JSON) and its reply's `Ok` value; None when niri is not there or answers `Err`.
pub fn request(req: &Value) -> Option<Value> {
    let mut s = UnixStream::connect(socket()?).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(format!("{req}\n").as_bytes()).ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    let mut v: Value = serde_json::from_str(&line).ok()?;
    v.get_mut("Ok").map(Value::take)
}

/// The id of the window of process PID (the first one niri lists), from a `Windows` reply.
fn window_of(windows: &Value, pid: u32) -> Option<u64> {
    windows.get("Windows")?.as_array()?.iter().find(|w| w.get("pid").and_then(Value::as_u64) == Some(pid as u64))?.get("id")?.as_u64()
}

/// Asks niri to focus this process's window (and to bring its workspace into view). Blocking (one round trip of the
/// socket each way): call it off the UI thread.
pub fn focus_own_window() -> bool {
    let Some(windows) = request(&Value::String("Windows".into())) else { return false };
    let Some(id) = window_of(&windows, std::process::id()) else { return false };
    request(&serde_json::json!({ "Action": { "FocusWindow": { "id": id } } })).is_some()
}

/// The niri config file: $NIRI_CONFIG, else ~/.config/niri/config.kdl.
pub fn config_file() -> PathBuf {
    if let Some(p) = std::env::var_os("NIRI_CONFIG").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".config"));
    base.join("niri/config.kdl")
}

/// The folder of the niri config (its includes are beside it).
pub fn config_dir() -> PathBuf {
    config_file().parent().map(PathBuf::from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_window_of_a_pid() {
        let v: Value = serde_json::from_str(r#"{"Windows":[{"id":6,"app_id":"kitty","pid":19141},{"id":9,"app_id":"neximus","pid":4242}]}"#).unwrap();
        assert_eq!(window_of(&v, 4242), Some(9));
        assert_eq!(window_of(&v, 1), None);
    }
}
