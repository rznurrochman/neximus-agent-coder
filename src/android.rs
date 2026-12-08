//! The Android app (mobile/, scripts/build-mobile.sh): the same program as the desktop app, run by a NativeActivity.
//! Raven draws the desktop's window on the activity's surface (vendor/raven/src/platform/android); the C side of the
//! activity (mobile/android_entry.c, android_native_app_glue) calls `nx_android_main` on its own thread.
//!
//! Before the app starts, its folders go into the app's private storage (HOME, XDG_*, NEXIMUS_DATA, TMPDIR) and the
//! files of ui/ (the XML, themes, fonts, help), packed into the library by mobile/build.rs, are written to
//! <files>/ui when this build's are not there yet (NEXIMUS_UI_DIR points to them).
use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};

extern "C" {
    fn Randroid_set_app(app: *mut c_void);
    /// android_native_app_glue's ANativeActivity_onCreate, renamed by mobile/build.rs
    fn nx_glue_on_create(activity: *mut c_void, saved: *mut c_void, saved_size: usize);
}

/// What NativeActivity calls when it loads the library: the glue's, which starts android_main on its thread.
///
/// # Safety
/// Called by the system with the activity of this app.
#[no_mangle]
pub unsafe extern "C" fn ANativeActivity_onCreate(activity: *mut c_void, saved: *mut c_void, saved_size: usize) {
    nx_glue_on_create(activity, saved, saved_size);
}

/// ui/ as mobile/build.rs packs it: per file a u32 path length, the path, a u64 size, the bytes (little endian).
static UI_PACK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ui.pack"));
/// changes with every build of the pack: the files are written again when it differs
static UI_STAMP: &str = include_str!(concat!(env!("OUT_DIR"), "/ui.stamp"));

/// The files of a pack: (relative path, bytes).
fn unpack(pack: &[u8]) -> Vec<(&str, &[u8])> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let u32_at = |i: usize| u32::from_le_bytes(pack[i..i + 4].try_into().unwrap()) as usize;
    let u64_at = |i: usize| u64::from_le_bytes(pack[i..i + 8].try_into().unwrap()) as usize;
    while i + 4 <= pack.len() {
        let n = u32_at(i);
        i += 4;
        let path = std::str::from_utf8(&pack[i..i + n]).unwrap_or("");
        i += n;
        let size = u64_at(i);
        i += 8;
        out.push((path, &pack[i..i + size]));
        i += size;
    }
    out
}

/// Writes ui/ to `dir` unless this build's files are there already.
fn install_ui(dir: &Path) -> std::io::Result<()> {
    let stamp = dir.join(".stamp");
    if std::fs::read_to_string(&stamp).ok().as_deref() == Some(UI_STAMP) {
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(dir);
    for (path, bytes) in unpack(UI_PACK) {
        // (paths come from our own build: still, nothing outside the folder)
        if path.is_empty() || path.starts_with('/') || path.split('/').any(|p| p == "..") {
            continue;
        }
        let file = dir.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&file, bytes)?;
    }
    std::fs::write(stamp, UI_STAMP)
}

/// The app's folders, all in its private storage.
fn set_folders(files: &Path) {
    let sub = |name: &str| -> PathBuf {
        let p = files.join(name);
        let _ = std::fs::create_dir_all(&p);
        p
    };
    let home = sub("home");
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", sub("home/.config"));
    std::env::set_var("XDG_DATA_HOME", sub("home/.local/share"));
    std::env::set_var("XDG_CACHE_HOME", sub("cache"));
    std::env::set_var("XDG_STATE_HOME", sub("home/.local/state"));
    std::env::set_var("XDG_RUNTIME_DIR", sub("run"));
    std::env::set_var("TMPDIR", sub("tmp"));
    std::env::set_var("NEXIMUS_DATA", sub("data").join("state.json"));
    std::env::set_var("NEXIMUS_UI_DIR", files.join("ui"));
    std::env::set_var("NEXIMUS_MOBILE", "1");
    // paths under it stay on the phone (src/os/fs.rs); everything else is the server's
    std::env::set_var("NEXIMUS_LOCAL_ROOT", files);
    // the CA certificates of Android, for TLS to the server (OpenSSL looks here)
    std::env::set_var("SSL_CERT_DIR", "/system/etc/security/cacerts");
}

/// The paired server, as the pairing screen saved it: <files>/data/server.json {url, token, env}.
pub fn server_file() -> PathBuf {
    crate::store::data_dir().join("server.json")
}

/// The server's own environment, so that the shared code finds the server's home, PATH, sockets and tools (the
/// phone's own folders are set by `set_folders` and stay: NEXIMUS_DATA, NEXIMUS_LOCAL_ROOT, NEXIMUS_UI_DIR).
fn apply_server_env(info: &serde_json::Value) {
    let s = |k: &str| info[k].as_str().unwrap_or("").to_string();
    if !s("home").is_empty() {
        std::env::set_var("HOME", s("home"));
    }
    if !s("user").is_empty() {
        std::env::set_var("USER", s("user"));
    }
    // the XDG folders follow the server's home (the store, the UI files and the bridges are local by their own paths)
    for k in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"] {
        std::env::remove_var(k);
    }
    std::env::set_var("TMPDIR", "/tmp");
    // the program on the server: the code that names Neximus' own binary (APPIMAGE first) names the server's
    if !s("exe").is_empty() {
        std::env::set_var("APPIMAGE", s("exe"));
    }
    if let Some(env) = info["env"].as_object() {
        for (k, v) in env {
            match v.as_str() {
                Some(v) if !v.is_empty() => std::env::set_var(k, v),
                _ => std::env::remove_var(k),
            }
        }
    }
}

/// Connects to the paired server when there is one: the link, the server's environment (asked now, or the one saved
/// at the last start when the server cannot be reached) and the store's replica.
fn connect_server() {
    let Ok(text) = std::fs::read_to_string(server_file()) else { return };
    let Ok(mut saved) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    let (url, token) = (saved["url"].as_str().unwrap_or("").to_string(), saved["token"].as_str().unwrap_or("").to_string());
    if url.is_empty() || token.is_empty() || crate::os::link::set(Some((&url, &token))).is_err() {
        return;
    }
    let info = match crate::os::link::get().map(|l| l.info()) {
        Some(Ok(info)) => {
            saved["info"] = info.clone();
            let _ = std::fs::write(server_file(), serde_json::to_string_pretty(&saved).unwrap_or_default());
            info
        }
        _ => {
            log("the server cannot be reached: the last known state");
            saved["info"].clone()
        }
    };
    apply_server_env(&info);
    if let Err(e) = crate::os::replica::pull_now() {
        log(&format!("store: {e} (the copy of the last start is used)"));
    }
}

/// Called by mobile/android_entry.c (android_main) with the glue's android_app and the activity's files folder.
///
/// # Safety
/// `app` is the android_app of this activity; `files` is a NUL-terminated path.
#[no_mangle]
pub unsafe extern "C" fn nx_android_main(app: *mut c_void, files: *const c_char) {
    let files = PathBuf::from(CStr::from_ptr(files).to_string_lossy().into_owned());
    set_folders(&files);
    if let Err(e) = install_ui(&files.join("ui")) {
        log(&format!("cannot write the UI files: {e}"));
    }
    // (debug builds count what this thread, the UI's, waits for: from the start)
    crate::os::link::mark_ui_thread();
    connect_server();
    // the menus are made (and checked) for a window at least 412 units wide (dp, a Pixel's): on a narrower phone (or
    // a larger display size setting) Raven draws them a little smaller instead of cutting them at the right edge
    if std::env::var_os("RAVEN_MIN_WIDTH").is_none() {
        std::env::set_var("RAVEN_MIN_WIDTH", "412");
    }
    Randroid_set_app(app);
    log("starting");
    crate::main();
    log("ended");
}

/// A line in logcat (tag "neximus").
pub fn log(msg: &str) {
    extern "C" {
        fn __android_log_write(prio: i32, tag: *const c_char, text: *const c_char) -> i32;
    }
    let tag = c"neximus";
    let text = std::ffi::CString::new(msg.replace('\0', " ")).unwrap_or_default();
    unsafe { __android_log_write(4, tag.as_ptr(), text.as_ptr()) };
}

#[cfg(test)]
mod tests {
    #[test]
    fn packs_unpack() {
        let mut pack = Vec::new();
        for (p, b) in [("main.xml", b"<Window/>".as_slice()), ("themes/a.xml", b"".as_slice())] {
            pack.extend((p.len() as u32).to_le_bytes());
            pack.extend(p.as_bytes());
            pack.extend((b.len() as u64).to_le_bytes());
            pack.extend(b);
        }
        let files = super::unpack(&pack);
        assert_eq!(files, vec![("main.xml", b"<Window/>".as_slice()), ("themes/a.xml", b"".as_slice())]);
    }
}
