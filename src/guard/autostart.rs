//! Starting the guard at login: an XDG autostart entry (~/.config/autostart/neximus-guard.desktop) that starts the
//! terminal daemon (`neximus --pty-daemon`), which runs the guard. Nothing else in Neximus starts at login, so this
//! is its own switch in the Guard tab.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::{Path, PathBuf};

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".config"));
    base.join("autostart/neximus-guard.desktop")
}

/// The program to start: the AppImage file itself when run from one (its mount changes each time), else this binary.
pub fn program() -> PathBuf {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.nx_exists()).or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| PathBuf::from("neximus"))
}

/// Exec= quoting of the desktop entry spec: the argument in double quotes, with \ " ` $ escaped.
pub fn exec_quote(arg: &str) -> String {
    let mut s = String::from("\"");
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('"');
    s
}

pub fn desktop_entry(program: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Neximus Guard\nComment=Keeps the desktop alive while agents build (CPU, memory and disk guard of Neximus Agent Coder)\nExec={} --pty-daemon\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\nX-KDE-autostart-phase=2\n",
        exec_quote(&program.to_string_lossy()).replace('%', "%%")
    )
}

pub fn enabled() -> bool {
    path().nx_exists()
}

pub fn set(on: bool) -> Result<(), String> {
    let p = path();
    if on {
        if let Some(d) = p.parent() {
            crate::os::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        crate::os::fs::write(&p, desktop_entry(&program())).map_err(|e| e.to_string())
    } else {
        match crate::os::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry() {
        let e = desktop_entry(Path::new("/home/u/Apps/Neximus Agent \"Coder\" 100%.AppImage"));
        assert!(e.contains("Exec=\"/home/u/Apps/Neximus Agent \\\"Coder\\\" 100%%.AppImage\" --pty-daemon\n"), "{e}");
        assert!(e.starts_with("[Desktop Entry]\nType=Application\n"));
        assert_eq!(exec_quote("a$b`c\\d"), "\"a\\$b\\`c\\\\d\"");
    }
}
