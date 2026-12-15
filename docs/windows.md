# Neximus on Windows

The desktop app builds for `x86_64-pc-windows-msvc` from the same sources as the Linux one. This page is the map of
what differs and where: the port goes in phases (1: it builds, its tests pass and it starts; 2: the terminal daemon
and ConPTY sessions that outlive the app; 3: the Windows side of the Linux-only menus; 4: the installer and the
updater).

## Building and testing

There is no Windows machine in the loop: `.github/workflows/windows.yml` builds on GitHub's `windows-latest` on every
push to the `windows-port` branch (and by hand, workflow_dispatch):

1. Raven as a static `raven.lib` (CMake, Visual Studio, `RAVEN_PLATFORM=win32`, the Vulkan headers of
   `vendor/vulkan-headers`) into `target/raven`, where `.cargo/config.toml` points cargo.
2. `cargo build --release` and `cargo test --release` (the test output is uploaded as `test.log`).
3. `neximus.exe --test` once, then once per menu (`NEXIMUS_VIEW`): every menu must open without a window.
4. A second job (allowed to fail) installs Mesa's software Vulkan (lavapipe, `mesa-dist-win`, pinned) and a Vulkan
   loader built from Khronos' sources, then draws a few menus with `NEXIMUS_OFFSCREEN` and uploads PNGs.

`gh run watch` / `gh run view --log-failed` follow a run; the artifacts hold `neximus.exe`, the logs and the pictures.

A quick type-check from Linux needs no Windows tools beyond what `cargo xwin` brings (clang-cl and the Windows SDK
headers); OpenSSL and Raven are only linked on Windows, so their build scripts are replaced by their outputs:

```
cargo xwin check --target x86_64-pc-windows-msvc --all-targets --config <file>
```

with `<file>` holding a `[target.x86_64-pc-windows-msvc.openssl]` override (`rustc-cfg = ["openssl", "ossl101", ...,
"ossl350"]`, `version_number = "30600030"`, `version = "111"`, `conf = ""`, `include = ...`) and an empty
`[target.x86_64-pc-windows-msvc.raven]` one.

## Conventions

- Platform differences live in `src/os`. `src/os/posix.rs` is the POSIX interface the code is written against: on
  Unix it *is* `libc` and `std::os::unix` (nothing changes there); on Windows (`src/os/win/posix.rs`) the same names
  with the Windows meaning. Code says `use crate::os::posix::libc;` and `crate::os::posix::fs::PermissionsExt`
  instead of `libc` / `std::os::unix`.
- Win32 calls go through `windows-sys` (0.61, the version already in the tree) in `src/os/win/mod.rs`.
- What has no Windows meaning at all is `#[cfg(unix)]` where it is, with a `#[cfg(windows)]` twin next to it that
  says so or falls back (never a stub that pretends). Tests that need Linux are `#[cfg(unix)]` or
  `#[cfg_attr(windows, ignore = "...")]`.
- Linux stays as it was: every Windows branch is behind `cfg(windows)`, and the Linux test suite runs before a push.

## What Windows does instead

| Area | Linux | Windows (now) | Where |
| --- | --- | --- | --- |
| Data | `~/.local/share/neximus` | `%LOCALAPPDATA%\neximus` (`store::data_dir()`, the one entry point; `NEXIMUS_DATA` still wins) | `src/store.rs`, `src/os/win/mod.rs` |
| Configuration (the passwords' key) | `~/.config/neximus` | `%APPDATA%\neximus` (`store::config_dir()`) | `src/store.rs`, `src/secrets.rs` |
| Home | `$HOME` | `%USERPROFILE%` (HOME only when it is a Windows path) | `src/os/win/mod.rs` |
| Random bytes | `/dev/urandom` | OpenSSL's generator (`os::urandom`) | `src/os/mod.rs` |
| File modes (0o600...) | chmod | the read-only flag only; the user's folders are private through their ACLs | `src/os/win/posix.rs` (fs) |
| kill(pid, sig) | signals | TerminateProcess; a negative pid ends the process and its children; signal 0 asks whether it runs; SIGSTOP/SIGCONT unsupported | `src/os/win/mod.rs` |
| Local sockets | unix sockets | AF_UNIX sockets of Windows 10 1803+ (same paths, `%TEMP%` when `XDG_RUNTIME_DIR` is unset); `UnixStream::pair` is a 127.0.0.1 pair | `src/os/win/posix.rs` (net) |
| poll(2) | poll | WSAPoll for sockets; with a pipe among them, PeekNamedPipe every 10 ms | `src/os/win/posix.rs` (libc) |
| Local time | localtime_r / tm_gmtoff | the C runtime, the offset computed | `src/os/win/posix.rs` (libc) |
| Shells | bash, zsh, fish, sh, pwsh | Windows PowerShell (default), pwsh, cmd, Git Bash's bash; `which` follows PATHEXT | `src/agents.rs` |
| PATH lookups | `:` | `;` and PATHEXT | `agents::which` |
| UI files | `../share/neximus/ui`, the source tree | `ui\` beside `neximus.exe`, then the same (no `\\?\` paths) | `src/main.rs` `ui_dir` |
| Proxy commands of SSH | socket pair as stdin/stdout | pipes, two threads carry the bytes | `src/remote/ssh.rs` |

## Not on Windows yet (the boundaries the next phases start from)

- **Terminal daemon** (phase 2): `term::daemon::connect()` returns `None` and `--pty-daemon` exits, so every terminal
  is a `Session` of the app (portable-pty's ConPTY; a watcher closes the console when its program ends, as ConPTY
  only ends its output then). Agents end with the app. The daemon's protocol and code compile on Windows and the
  AF_UNIX sockets work, so the daemon is mainly a matter of starting it detached (DETACHED_PROCESS /
  CREATE_NEW_PROCESS_GROUP instead of `setsid`) and ending sessions without SIGHUP. `src/term/daemon.rs`,
  `src/term/session.rs` (`stop`), `src/term/remote.rs`. The phone's tunnel to the PC's unix sockets
  (`/ws/os/tunnel?unix=`) is refused on Windows (tokio has no unix sockets there): `src/server/os_api.rs`.
- **Services, Cron Jobs, Monitor of "This machine"**: `linux::host::open` refuses `Target::Local` with a message
  (`os::not_on_windows`); their SSH servers work. Windows Services, Task Scheduler and the process list go there
  (phase 3). The local disk list (`linux::collect::local_df`) already reads the Windows drives.
- **Firewall, Proxy, Sites of "This machine"**: `netops::host::open` refuses `LOCAL` the same way (Windows Firewall
  in phase 3).
- **Guard** (Monitor > Guard): Linux only (cgroups, /proc, PSI, pkexec). On Windows the actions do nothing
  (`guard::act`), the root helper refuses (`guard::helper::apply`), the engine never starts (it runs in the daemon).
- **sudo**: `crate::sudo` is Linux's (pkexec / sudo); UAC comes in phase 3.
- **File watching**: the Files page and Publish's folder triggers have no inotify on Windows: the page polls
  (`server::api_workspace::files::Watcher`), Publish scans every 2 s (`publish::engine::Notify`).
  ReadDirectoryChangesW would replace both.
- **LAN addresses for the phone's QR**: only the default route's address (no getifaddrs): `server::desktop`.
- **Local Docker / Podman**: the code looks for unix sockets; Docker Desktop on Windows listens on
  `//./pipe/docker_engine` (a named pipe), not supported yet. Remote engines over SSH work.
- **VMs (QEMU / libvirt), AVD, Android SDK, Dependencies' install scripts**: written for Linux, not adapted.
- **Tray, window, dialogs**: Raven's win32 platform (`Rtray_*` included); not yet looked at on a desktop.
- **Packaging**: the console subsystem (a console opens with the window when started from Explorer; `--test` prints
  there); the dynamic C runtime (`vcruntime140.dll`). The installer phase switches to the windows subsystem and
  `+crt-static` with `RAVEN_MSVC_STATIC_RUNTIME=ON`, and lays out `ui\` beside the exe.
- **The phone's link to a server** (`os::link`, `os::process::remote`, `os::bridge`): Android only; on Windows
  they compile and refuse.
