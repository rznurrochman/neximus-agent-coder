//! A one-time download link: a tiny HTTP server that serves one file once, at a random path, until an expiry.
//! After the download (or the expiry) the path answers 410 Gone and the server stops shortly after; any other path
//! is 404. On the LAN it listens on every address; for a public link it listens on 127.0.0.1 and a Cloudflare quick
//! tunnel (`cloudflared tunnel --url http://localhost:<port>`) carries it to a trycloudflare.com address.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use crate::os::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Link {
    pub port: u16,
    /// "/<token>/<file name>"
    pub path: String,
    pub downloaded: Arc<AtomicBool>,
    pub stopped: Arc<AtomicBool>,
    pub expires: Instant,
    /// who downloaded it
    pub by: Arc<Mutex<String>>,
    tunnel: Mutex<Option<Child>>,
    /// the public address of the quick tunnel, once cloudflared printed it
    pub public: Arc<Mutex<Option<String>>>,
}

impl Link {
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(mut c) = self.tunnel.lock().ok().and_then(|mut t| t.take()) {
            let _ = c.kill();
            let _ = c.wait();
        }
        // wake the accept loop
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_millis(200));
    }
    pub fn done(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    pub fn url(&self, host: &str) -> String {
        format!("http://{host}:{}{}", self.port, self.path)
    }
    pub fn public_url(&self) -> Option<String> {
        self.public.lock().ok().and_then(|p| p.clone()).map(|u| format!("{u}{}", self.path))
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Whether the whole answer was written (a client that stops reading is given up on after 30 seconds, so it cannot
/// hold the one thread that serves the link).
fn respond(s: &mut TcpStream, status: &str, headers: &str, body: &[u8]) -> bool {
    let _ = s.set_write_timeout(Some(Duration::from_secs(30)));
    let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{headers}\r\n", body.len());
    s.write_all(head.as_bytes()).is_ok() && s.write_all(body).is_ok() && s.flush().is_ok()
}

/// The request line of a connection: (method, path).
fn read_request(s: &mut TcpStream) -> Option<(String, String)> {
    s.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buf = Vec::new();
    let mut b = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16384 {
        let n = s.read(&mut b).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&b[..n]);
    }
    let text = String::from_utf8_lossy(&buf);
    let line = text.lines().next()?;
    let mut parts = line.split_whitespace();
    Some((parts.next()?.to_string(), parts.next()?.to_string()))
}

/// Starts serving `data` as `file_name`. `lan`: listen on every address (else 127.0.0.1 only).
pub fn serve(data: Vec<u8>, file_name: &str, lan: bool, ttl: Duration) -> Result<Arc<Link>, String> {
    let listener = TcpListener::bind(if lan { "0.0.0.0:0" } else { "127.0.0.1:0" }).map_err(|e| format!("Could not open a port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let name = super::file_name(file_name);
    let link = Arc::new(Link {
        port,
        path: format!("/{}/{}", super::token(24), name),
        downloaded: Arc::new(AtomicBool::new(false)),
        stopped: Arc::new(AtomicBool::new(false)),
        expires: Instant::now() + ttl,
        by: Arc::new(Mutex::new(String::new())),
        tunnel: Mutex::new(None),
        public: Arc::new(Mutex::new(None)),
    });
    let me = Arc::downgrade(&link);
    let path = link.path.clone();
    let downloaded = link.downloaded.clone();
    let stopped = link.stopped.clone();
    let by = link.by.clone();
    let expires = link.expires;
    std::thread::Builder::new()
        .name("share".into())
        .spawn(move || {
            let mut gone_since: Option<Instant> = None;
            loop {
                if stopped.load(Ordering::SeqCst) || me.strong_count() == 0 {
                    break;
                }
                if Instant::now() >= expires && gone_since.is_none() {
                    gone_since = Some(Instant::now());
                }
                // a little after the download or the expiry (late clicks get their 410), the server stops
                if gone_since.is_some_and(|t| t.elapsed() > Duration::from_secs(30)) {
                    break;
                }
                match listener.accept() {
                    Ok((mut s, addr)) => {
                        let _ = s.set_nonblocking(false);
                        let Some((method, p)) = read_request(&mut s) else { continue };
                        if p != path {
                            respond(&mut s, "404 Not Found", "Content-Type: text/plain\r\n", b"Not found\n");
                            continue;
                        }
                        if method != "GET" && method != "HEAD" {
                            respond(&mut s, "405 Method Not Allowed", "Content-Type: text/plain\r\n", b"Method not allowed\n");
                            continue;
                        }
                        if gone_since.is_some() || downloaded.load(Ordering::SeqCst) {
                            respond(&mut s, "410 Gone", "Content-Type: text/plain\r\n", b"This one-time link was already used or has expired.\n");
                            continue;
                        }
                        if method == "HEAD" {
                            // link previews (chat apps) must not use up the download
                            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n", data.len());
                            let _ = s.write_all(head.as_bytes());
                            continue;
                        }
                        // used up only by a download that went through whole
                        if !respond(&mut s, "200 OK", &format!("Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n"), &data) {
                            continue;
                        }
                        downloaded.store(true, Ordering::SeqCst);
                        if let Ok(mut b) = by.lock() {
                            *b = addr.ip().to_string();
                        }
                        gone_since = Some(Instant::now());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
            stopped.store(true, Ordering::SeqCst);
        })
        .map_err(|e| e.to_string())?;
    Ok(link)
}

/// Puts a link on the internet with a Cloudflare quick tunnel; the trycloudflare.com address appears in
/// `link.public` once cloudflared prints it.
pub fn quick_tunnel(link: &Arc<Link>) -> Result<(), String> {
    let exe = super::which("cloudflared").ok_or("cloudflared is not installed.")?;
    let mut child = Command::new(exe)
        .args(["tunnel", "--no-autoupdate", "--url", &format!("http://localhost:{}", link.port)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cloudflared: {e}"))?;
    let err = child.stderr.take();
    *link.tunnel.lock().map_err(|_| "lock")? = Some(child);
    let public = link.public.clone();
    if let Some(mut err) = err {
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut acc = String::new();
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                acc.push_str(&String::from_utf8_lossy(&buf[..n]));
                if let Some(u) = super::cf::quick_tunnel_url(&acc) {
                    if let Ok(mut p) = public.lock() {
                        if p.is_none() {
                            *p = Some(u);
                        }
                    }
                    acc.clear();
                }
                if acc.len() > 65536 {
                    acc.clear();
                }
            }
        });
    }
    Ok(())
}
