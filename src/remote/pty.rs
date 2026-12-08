//! Runs a command-line program in a pseudo-terminal and answers its prompts (ssh-keygen asks for passphrases on the
//! terminal only), so no secret ever shows up in a process list.
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Each rule: a regular expression the end of the output must match, and what to type then. Rules are tried from the
/// last one answered on, so a prompt the program skips does not stop the next ones.
pub fn run(program: &str, args: &[&str], rules: &[(&str, String)], timeout: Duration) -> Result<(i32, String), String> {
    let pair = native_pty_system().openpty(PtySize { rows: 10, cols: 200, pixel_width: 0, pixel_height: 0 }).map_err(|e| e.to_string())?;
    let mut cmd = CommandBuilder::new(program);
    cmd.args(args);
    cmd.env("LANG", "C");
    cmd.env("LC_ALL", "C");
    let mut child = pair.slave.spawn_command(cmd).map_err(|e| format!("{program}: {e}"))?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let compiled: Vec<(regex::Regex, &String)> = rules.iter().filter_map(|(p, a)| regex::Regex::new(p).ok().map(|r| (r, a))).collect();
    let mut out = String::new();
    let mut tail = String::new();
    let mut step = 0;
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            while let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
                out.push_str(&String::from_utf8_lossy(&chunk));
            }
            return Ok((status.exit_code() as i32, out.replace('\r', "")));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err(format!("{program} did not finish."));
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                let text = String::from_utf8_lossy(&chunk).into_owned();
                out.push_str(&text);
                tail.push_str(&text);
                if tail.len() > 400 {
                    let cut = tail.len() - 400;
                    let cut = (cut..tail.len()).find(|i| tail.is_char_boundary(*i)).unwrap_or(0);
                    tail.drain(..cut);
                }
                let clean = tail.replace('\r', "");
                if let Some(i) = (step..compiled.len()).find(|i| compiled[*i].0.is_match(&clean)) {
                    let _ = writer.write_all(format!("{}\r", compiled[i].1).as_bytes());
                    let _ = writer.flush();
                    step = i + 1;
                    tail.clear();
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = child.wait().map_err(|e| e.to_string())?;
                return Ok((status.exit_code() as i32, out.replace('\r', "")));
            }
        }
    }
}
