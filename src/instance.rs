//! One Neximus per user: a second start (`neximus`, `neximus --show`, `neximus --palette`, `neximus --open ID`) hands
//! its request to the running one over a unix socket and exits. Bind `neximus --palette` to a key in the desktop
//! (Hyprland: `bind = SUPER, N, exec, neximus --palette`) for a global hotkey; Wayland gives apps none of their own.
use std::io::{BufRead, BufReader, Write};
use crate::os::posix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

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
            let _ = writeln!(s, "{}", request());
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

/// Listens for later starts; their requests run on the UI thread.
pub fn listen(handle: fn(&str)) {
    let path = socket();
    let _ = crate::os::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok() {
                let req = line.trim().to_string();
                if req == "quit" {
                    crate::rt::post(|| unsafe { raven::Rquit(0) });
                    continue;
                }
                crate::rt::post(move || handle(&req));
            }
        }
    });
}
