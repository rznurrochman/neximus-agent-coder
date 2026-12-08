//! Programs of the desktop: VS Code, the file manager, the desktop's terminal (as legacy/server/ide.js and
//! desktop-terminal.js).
use crate::agents::which;
use crate::os::process::{Command, Stdio};

fn spawn(program: &str, args: &[&str], cwd: Option<&str>) -> Result<(), String> {
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.spawn().map(|_| ()).map_err(|e| format!("{program} did not start: {e}"))
}

/// The desktop's own apps (VS Code, the file manager, a terminal window) would open on the server's screen, not on
/// the phone: the Android app refuses them (their buttons are hidden there too).
fn phone_refuses() -> Result<(), String> {
    if cfg!(target_os = "android") {
        return Err("This opens an app of a PC's desktop: not available on the phone.".into());
    }
    Ok(())
}

pub fn vscode_path() -> Option<String> {
    which("code").or_else(|| which("codium")).or_else(|| which("code-insiders"))
}

pub fn open_vscode(folder: &str) -> Result<(), String> {
    phone_refuses()?;
    let exe = vscode_path().ok_or("VS Code was not found on this machine. Install it from https://code.visualstudio.com")?;
    spawn(&exe, &[folder], None)
}

/// A file or folder in the desktop's default program.
pub fn open_external(target: &str) -> Result<(), String> {
    // (the Android app: a web address opens in the phone's browser; a file of the server has no app here)
    #[cfg(all(target_os = "android", nx_mobile))]
    {
        if target.starts_with("http://") || target.starts_with("https://") {
            return crate::mobile::call("openUrl", serde_json::json!({ "url": target })).map(|_| ());
        }
        return Err("Files and folders of the server open on a PC: use the Files menu here.".into());
    }
    #[allow(unreachable_code)]
    let opener = which("xdg-open").or_else(|| which("gio")).ok_or("xdg-open was not found (package xdg-utils).")?;
    if opener.ends_with("gio") {
        spawn(&opener, &["open", target], None)
    } else {
        spawn(&opener, &[target], None)
    }
}

/// The file manager with the file selected (freedesktop FileManager1), or its folder.
pub fn reveal(path: &str) -> Result<(), String> {
    phone_refuses()?;
    if let Some(dbus) = which("dbus-send") {
        let uri = format!("file://{}", path.replace(' ', "%20"));
        let ok = Command::new(dbus)
            .args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1", "--type=method_call", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems", &format!("array:string:{uri}"), "string:"])
            .stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        if ok {
            return Ok(());
        }
    }
    let dir = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    open_external(&dir)
}

/// The desktop terminals: (key, label, program, arguments before the folder is set as the working directory).
pub const TERMINALS: &[(&str, &str, &str, &[&str])] = &[
    ("xdg-terminal-exec", "System default (xdg-terminal-exec)", "xdg-terminal-exec", &[]),
    ("konsole", "Konsole", "konsole", &["--workdir", "{dir}"]),
    ("gnome-terminal", "GNOME Terminal", "gnome-terminal", &["--working-directory={dir}"]),
    ("kgx", "GNOME Console", "kgx", &["--working-directory={dir}"]),
    ("ptyxis", "Ptyxis", "ptyxis", &["--new-window", "--working-directory={dir}"]),
    ("xfce4-terminal", "Xfce Terminal", "xfce4-terminal", &["--working-directory={dir}"]),
    ("tilix", "Tilix", "tilix", &["--working-directory={dir}"]),
    ("kitty", "kitty", "kitty", &["--directory", "{dir}"]),
    ("alacritty", "Alacritty", "alacritty", &["--working-directory", "{dir}"]),
    ("foot", "foot", "foot", &["--working-directory", "{dir}"]),
    ("wezterm", "WezTerm", "wezterm", &["start", "--cwd", "{dir}"]),
    ("ghostty", "Ghostty", "ghostty", &["--working-directory={dir}"]),
    ("xterm", "XTerm", "xterm", &[]),
];

pub fn installed_terminals() -> Vec<(&'static str, &'static str, String)> {
    TERMINALS.iter().filter_map(|(k, l, p, _)| which(p).map(|path| (*k, *l, path))).collect()
}

pub fn auto_terminal() -> Option<(&'static str, &'static str, String)> {
    let installed = installed_terminals();
    let named = std::env::var("TERMINAL").ok().and_then(|t| t.split_whitespace().next().map(|s| s.rsplit('/').next().unwrap_or(s).to_string()));
    if let Some(n) = named {
        if let Some(t) = installed.iter().find(|t| TERMINALS.iter().any(|x| x.0 == t.0 && x.2 == n)) {
            return Some(t.clone());
        }
    }
    let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    let prefer: &[&str] = if desk.contains("kde") { &["konsole"] } else if desk.contains("gnome") { &["kgx", "ptyxis", "gnome-terminal"] } else if desk.contains("xfce") { &["xfce4-terminal"] } else { &[] };
    for k in prefer {
        if let Some(t) = installed.iter().find(|t| t.0 == *k) {
            return Some(t.clone());
        }
    }
    installed.into_iter().next()
}

/// The terminal of the settings ('' = automatic) in `dir`; returns its label.
pub fn open_terminal(dir: &str, preferred: &str) -> Result<&'static str, String> {
    phone_refuses()?;
    let t = installed_terminals().into_iter().find(|t| t.0 == preferred).or_else(auto_terminal).ok_or("No terminal program was found on this machine.")?;
    let def = TERMINALS.iter().find(|x| x.0 == t.0).unwrap();
    let args: Vec<String> = def.3.iter().map(|a| a.replace("{dir}", dir)).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    spawn(&t.2, &argv, Some(dir))?;
    Ok(t.1)
}
