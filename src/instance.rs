//! One Neximus per user: a second start (`neximus`, `neximus --show`, `neximus --palette`, `neximus --open ID`) hands
//! its request to the running one over a unix socket and exits. Bind `neximus --palette` to a key in the desktop
//! (Hyprland: `bind = SUPER, N, exec, neximus --palette`; niri: `Mod+N { spawn "neximus" "--palette"; }`) for a
//! global hotkey; Wayland gives apps none of their own.
//!
//! The window comes to the front with the keyboard through xdg-activation: the compositor gives the program it starts
//! an XDG_ACTIVATION_TOKEN, which the second start sends along (a line `activation TOKEN` after its request) and the
//! running one hands to Raven for its next Rwindow_focus.
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::OnceLock;

static TOKEN: OnceLock<Option<String>> = OnceLock::new();

/// Takes the activation token the compositor gave this process out of the environment, first thing in main (before
/// any thread): the terminals, agents and the terminal daemon Neximus starts must not inherit a token that is spent.
pub fn take_activation_token() {
    TOKEN.get_or_init(|| {
        let t = std::env::var("XDG_ACTIVATION_TOKEN").ok().filter(|t| !t.is_empty());
        std::env::remove_var("XDG_ACTIVATION_TOKEN");
        // (the X11 startup-notification id some launchers set with it)
        std::env::remove_var("DESKTOP_STARTUP_ID");
        t
    });
}

/// The token of this start, if the compositor gave one.
pub fn activation_token() -> Option<String> {
    TOKEN.get().cloned().flatten()
}

fn socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    // a separate instance per data folder (tests run with another NEXIMUS_DATA)
    let tag = std::env::var("NEXIMUS_DATA").map(|d| format!("-{:x}", d.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)))).unwrap_or_default();
    dir.join(format!("neximus-app{tag}.sock"))
}

/// The request of this start: "show", "palette", "quit" or "open ID".
pub fn request() -> String {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--quit") {
        return "quit".into();
    }
    if args.iter().any(|a| a == "--palette") {
        return "palette".into();
    }
    if let Some(i) = args.iter().position(|a| a == "--open") {
        if let Some(id) = args.get(i + 1) {
            return format!("open {id}");
        }
    }
    "show".into()
}

/// True when another Neximus took the request (this one should exit). Also answers the flags that never open a
/// window (used by scripts/install.sh): `--version` prints the version, `--quit` asks the running Neximus to quit as
/// its Quit button does (agents in the terminal daemon keep running) and exits either way.
pub fn hand_over() -> bool {
    if std::env::args().any(|a| a == "--version") {
        println!("neximus {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    let quit = request() == "quit";
    match UnixStream::connect(socket()) {
        Ok(mut s) => {
            let mut msg = format!("{}\n", request());
            if let Some(t) = activation_token().filter(|t| !t.contains(['\n', '\r'])) {
                msg.push_str(&format!("activation {t}\n"));
            }
            let _ = s.write_all(msg.as_bytes());
            true
        }
        Err(_) if quit => {
            // (scripts/install.sh looks for this text to know the AppImage understands --quit)
            println!("neximus: no running Neximus to quit");
            std::process::exit(0)
        }
        Err(_) => false,
    }
}

/// The request and the activation token of a later start's message.
fn parse(msg: &str) -> (String, Option<String>) {
    let mut lines = msg.lines();
    let req = lines.next().unwrap_or("").trim().to_string();
    let token = lines.find_map(|l| l.trim().strip_prefix("activation ").map(|t| t.trim().to_string())).filter(|t| !t.is_empty());
    (req, token)
}

/// Listens for later starts; their requests run on the UI thread.
pub fn listen(handle: fn(&str)) {
    let path = socket();
    let _ = crate::os::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // (the sender writes its lines and closes; a stuck one must not block the next start)
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut msg = String::new();
            let mut reader = BufReader::new(stream);
            while msg.len() < 4096 && reader.read_line(&mut msg).map(|n| n > 0).unwrap_or(false) {}
            let (req, token) = parse(&msg);
            if req.is_empty() {
                continue;
            }
            if req == "quit" {
                crate::rt::post(|| unsafe { raven::Rquit(0) });
                continue;
            }
            crate::rt::post(move || {
                crate::tray::set_activation_token(token.as_deref());
                handle(&req)
            });
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_reads_the_request_and_the_token() {
        assert_eq!(super::parse("show\n"), ("show".into(), None));
        assert_eq!(super::parse("open a1\nactivation abc-123\n"), ("open a1".into(), Some("abc-123".into())));
        assert_eq!(super::parse("palette\nactivation \n"), ("palette".into(), None));
        assert_eq!(super::parse(""), (String::new(), None));
    }
}
