//! The serial console of a VM run by Neximus (QEMU's `-serial` socket) and SSH into a VM, as terminal launches.
//!
//! The console is a terminal running a small bridge program (socat, else python3) that puts its terminal in raw
//! mode and copies between it and the serial socket, so the keys typed in Neximus reach the guest unchanged. The
//! socket of a VM on an SSH server is reached through a local proxy socket that forwards each connection over the
//! SSH connection (see host.rs). The last part of the serial log is shown first, so the boot messages written
//! before the console was opened are not lost.
use super::host::{local_run_root, Host};
use super::sh_quote;
use crate::term::Launch;
use std::io::{Read, Write};
use crate::os::posix::net::{UnixListener, UnixStream};

/// Raw mode, then copies stdin → socket and socket → stdout; Ctrl+] leaves.
const PY_CONSOLE: &str = r#"import os,sys,socket,select,tty,termios
s=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1])
fd=sys.stdin.fileno();old=termios.tcgetattr(fd);tty.setraw(fd)
try:
  while True:
    r,_,_=select.select([fd,s],[],[])
    if s in r:
      d=s.recv(65536)
      if not d: break
      os.write(1,d)
    if fd in r:
      d=os.read(fd,4096)
      if not d or b'\x1d' in d: break
      s.sendall(d)
finally:
  termios.tcsetattr(fd,termios.TCSADRAIN,old)
"#;

/// The program that bridges a terminal and a local unix socket: socat, else python3.
pub fn bridge(sock: &str) -> Result<(String, Vec<String>), String> {
    if let Some(p) = crate::agents::which("socat") {
        return Ok((p, vec!["-,raw,echo=0,escape=0x1d".into(), format!("UNIX-CONNECT:{sock}")]));
    }
    if let Some(p) = crate::agents::which("python3") {
        return Ok((p, vec!["-c".into(), PY_CONSOLE.into(), sock.into()]));
    }
    Err("The serial console needs socat or python3 on this machine (sudo pacman -S socat).".into())
}

/// A terminal launch for the serial console of a VM: `sock` and `log` are paths on `host`.
pub fn console_launch(host: &Host, vm_id: &str, name: &str, sock: &str, log: &str) -> Result<Launch, String> {
    let local_sock = match host {
        Host::Local => sock.to_string(),
        Host::Remote(_) => proxy(host, &format!("{}-{vm_id}-serial", host.id()), sock, Some(log))?,
    };
    let (program, args) = bridge(&local_sock)?;
    // the log first (local VM: tail; remote: the proxy sends it), then the live console
    let mut script = String::new();
    if host.is_local() {
        script.push_str(&format!("tail -c 6000 {} 2>/dev/null | tr -d '\\000'; ", sh_quote(log)));
    }
    script.push_str("exec ");
    script.push_str(&super::sh_join(&std::iter::once(program).chain(args).collect::<Vec<_>>()));
    Ok(Launch {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        cwd: crate::store::home().to_string_lossy().into_owned(),
        env: Vec::new(),
        banner: format!("Serial console of {name} — Ctrl+] leaves. Press Enter if the screen stays empty.\r\n"),
    })
}

/// A local socket that forwards every connection to a unix socket of a server (over SSH). Returns its path.
/// `log`: a file of the server whose last part is sent first to each connection.
pub fn proxy(host: &Host, name: &str, remote_sock: &str, log: Option<&str>) -> Result<String, String> {
    let dir = local_run_root();
    crate::os::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    let path = dir.join(format!("p-{}.sock", &safe[..safe.len().min(60)]));
    let path_s = path.to_string_lossy().into_owned();
    if crate::os::net::unix_connect(&path).is_ok() {
        return Ok(path_s); // already listening (this run of Neximus)
    }
    let _ = crate::os::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| format!("{path_s}: {e}"))?;
    let host = host.clone();
    let remote = remote_sock.to_string();
    let log = log.map(String::from);
    std::thread::Builder::new()
        .name("vm-proxy".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut local) = conn else { break };
                if !host.alive() {
                    break;
                }
                let host = host.clone();
                let remote = remote.clone();
                let log = log.clone();
                std::thread::spawn(move || {
                    if let Some(l) = &log {
                        if let Ok(o) = host.run(&["tail".into(), "-c".into(), "6000".into(), l.clone()]) {
                            let _ = local.write_all(o.stdout.replace('\0', "").as_bytes());
                        }
                    }
                    let mut far = match host.connect_unix(&remote) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = local.write_all(format!("\r\n[neximus] {e}\r\n").as_bytes());
                            return;
                        }
                    };
                    let Ok(mut far_w) = far.try_clone() else { return };
                    let Ok(mut local_r) = local.try_clone() else { return };
                    let up = std::thread::spawn(move || {
                        let mut buf = [0u8; 16384];
                        while let Ok(n) = local_r.read(&mut buf) {
                            if n == 0 || far_w.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                        far_w.shutdown();
                    });
                    let mut buf = [0u8; 16384];
                    while let Ok(n) = far.read(&mut buf) {
                        if n == 0 || local.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = local.shutdown(std::net::Shutdown::Both);
                    let _ = up.join();
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(path_s)
}

/// How ssh reaches the guest's forwarded SSH port: directly on this machine, through the server for a VM there.
pub fn ssh_args(host: &Host, port: u16, user: &str, known_hosts: &str) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "-p".into(),
        port.to_string(),
        "-o".into(),
        "StrictHostKeyChecking=accept-new".into(),
        "-o".into(),
        format!("UserKnownHostsFile={known_hosts}"),
        "-o".into(),
        "ServerAliveInterval=30".into(),
    ];
    if let Host::Remote(r) = host {
        // the server as saved: an alias of ~/.ssh/config keeps its settings (key, port...)
        let s = &r.server;
        let mut jump = String::new();
        if !s.username.is_empty() {
            jump.push_str(&s.username);
            jump.push('@');
        }
        jump.push_str(&s.host);
        if let Some(p) = s.port.filter(|p| *p != 22 && *p != 0) {
            jump.push_str(&format!(":{p}"));
        }
        a.push("-J".into());
        a.push(jump);
    }
    a.push(if user.is_empty() { "127.0.0.1".into() } else { format!("{user}@127.0.0.1") });
    a
}

/// `ssh` into the guest; `remote_command`: run there in a terminal (-t), else a login shell.
pub fn ssh_launch(host: &Host, port: u16, user: &str, known_hosts: &str, remote_command: Option<&str>, banner: &str) -> Result<Launch, String> {
    let ssh = crate::agents::which("ssh").ok_or("ssh is not installed on this machine (sudo pacman -S openssh).")?;
    let mut args = vec!["-t".to_string()];
    args.extend(ssh_args(host, port, user, known_hosts));
    if let Some(c) = remote_command {
        args.push(c.to_string());
    }
    Ok(Launch { program: ssh, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: Vec::new(), banner: banner.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_command_line() {
        let a = ssh_args(&Host::Local, 2222, "ubuntu", "/d/known_hosts");
        assert_eq!(a.join(" "), "-p 2222 -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=/d/known_hosts -o ServerAliveInterval=30 ubuntu@127.0.0.1");
        assert!(bridge("/x.sock").is_ok());
    }
}
