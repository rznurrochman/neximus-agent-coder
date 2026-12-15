//! What this build of Neximus is: the version, how it was packaged, when it was built and what it runs on. Settings
//! shows it (desktop: the Version card; web: /api/meta `build`), so a bug report can say exactly which build it was.
use crate::os::posix::libc;

/// The version of the app (Cargo.toml; the Android app and the server package carry the same one).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How this binary was installed: an AppImage, the server package (`--serve`), or a build from the sources.
pub fn kind(serving: bool) -> &'static str {
    if serving {
        "Web server"
    } else if std::env::var_os("APPIMAGE").is_some() {
        "Desktop (AppImage)"
    } else {
        "Desktop (built from source)"
    }
}

/// When the running binary was built: its modification time (kept by the AppImage and the server tarball), as the
/// local "YYYY-MM-DD HH:MM".
pub fn build_date() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let ms = crate::os::fs::metadata(exe).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    let secs = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    Some(format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min))
}

/// The OS and CPU, e.g. "Linux x86_64 (CachyOS)".
pub fn platform() -> String {
    let os_name = crate::os::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_default();
    let base = format!("Linux {}", std::env::consts::ARCH);
    if os_name.is_empty() { base } else { format!("{base} ({os_name})") }
}

/// The lines of the Version card, in order: (label, value).
pub fn lines(serving: bool) -> Vec<(&'static str, String)> {
    let mut v = vec![("Version", VERSION.to_string()), ("Edition", kind(serving).to_string())];
    if let Some(d) = build_date() {
        v.push(("Built", d));
    }
    v.push(("Platform", platform()));
    v.push(("Web API", crate::server::API_VERSION.to_string()));
    v
}

/// The same as one text block, for "Copy".
pub fn text(serving: bool) -> String {
    let mut out = String::from("Neximus Agent Coder\n");
    for (k, val) in lines(serving) {
        out.push_str(&format!("{k}: {val}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn lines_start_with_the_version() {
        let l = super::lines(false);
        assert_eq!(l[0], ("Version", env!("CARGO_PKG_VERSION").to_string()));
        assert!(l.iter().any(|(k, _)| *k == "Platform"));
        assert!(super::text(true).contains("Edition: Web server"));
    }
}
