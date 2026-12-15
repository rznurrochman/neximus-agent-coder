//! Files on a server, the same operations over SFTP (a logged-in `ssh::Conn`) and FTP / FTPS (explicit or implicit
//! TLS), as legacy/server/files.js SftpFiles and FtpFiles. All calls block: run them on a worker thread.
use super::server;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The largest file the text editor opens.
pub const TEXT_LIMIT: u64 = 5 * 1024 * 1024;
const CHUNK: usize = 256 * 1024;

/// One entry of a folder listing.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    /// bytes (files only)
    pub size: Option<u64>,
    /// modified, in milliseconds since 1970
    pub mtime: Option<i64>,
    /// permission bits (0o7777), when the side has them
    pub mode: Option<u32>,
}

impl Entry {
    /// "drwxr-xr-x"
    pub fn perms(&self) -> String {
        perm_string(self.mode, self.dir, self.link)
    }
}

pub fn perm_string(mode: Option<u32>, dir: bool, link: bool) -> String {
    let Some(mode) = mode else { return String::new() };
    let bits: String = "rwxrwxrwx".chars().enumerate().map(|(i, c)| if mode & (1 << (8 - i)) != 0 { c } else { '-' }).collect();
    format!("{}{bits}", if link { 'l' } else if dir { 'd' } else { '-' })
}

/// Called with the bytes done so far; returns false to stop (cancel).
pub type Progress<'a> = &'a mut dyn FnMut(u64) -> bool;

const CANCELLED: &str = "Cancelled.";

/// The files of one server.
pub trait RemoteFs: Send {
    /// the login folder
    fn home(&mut self) -> Result<String, String>;
    fn list(&mut self, dir: &str) -> Result<Vec<Entry>, String>;
    /// (is a folder, size) or None when it does not exist
    fn stat(&mut self, path: &str) -> Option<(bool, Option<u64>)>;
    fn mkdir(&mut self, path: &str) -> Result<(), String>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String>;
    fn chmod(&mut self, path: &str, mode: u32) -> Result<(), String>;
    fn remove_file(&mut self, path: &str) -> Result<(), String>;
    /// a folder and everything in it
    fn remove_dir(&mut self, path: &str) -> Result<(), String>;
    fn download(&mut self, remote: &str, local: &Path, progress: Progress) -> Result<(), String>;
    fn upload(&mut self, local: &Path, remote: &str, progress: Progress) -> Result<(), String>;
    /// a whole file (at most `limit` bytes)
    fn read(&mut self, path: &str, limit: u64) -> Result<Vec<u8>, String>;
    /// writes into the file itself, so it keeps its owner and permissions
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String>;
    /// the connection is gone (FTP servers drop idle control connections)
    fn closed(&self) -> bool {
        false
    }
}

/// An absolute remote path, normalized ("/a/./b/../c" -> "/a/c").
pub fn remote_path(p: &str) -> Result<String, String> {
    if !p.starts_with('/') || p.contains('\0') || p.len() > 4096 {
        return Err("Path must be an absolute remote path.".into());
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

pub fn join_remote(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{}/{name}", dir.trim_end_matches('/')) }
}

pub fn remote_parent(p: &str) -> Option<String> {
    if p == "/" {
        return None;
    }
    Some(match p.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((d, _)) => d.to_string(),
    })
}

pub fn remote_name(p: &str) -> &str {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p)
}

/// A name the server gave that is safe to use as a local file name.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}

// ---------- SFTP ----------

pub struct SftpFs {
    sftp: ssh2::Sftp,
}

impl SftpFs {
    pub fn new(sftp: ssh2::Sftp) -> SftpFs {
        SftpFs { sftp }
    }
}

pub(crate) fn se(e: ssh2::Error) -> String {
    let m = e.message().to_string();
    match e.code() {
        ssh2::ErrorCode::SFTP(2) => "No such file or folder.".into(),
        ssh2::ErrorCode::SFTP(3) => "Permission denied.".into(),
        ssh2::ErrorCode::SFTP(4) if m.is_empty() => "The server refused (failure).".into(),
        _ if m.is_empty() => "SFTP error".into(),
        _ => m,
    }
}

fn is_dir_mode(perm: Option<u32>) -> bool {
    perm.is_some_and(|p| p & 0o170000 == 0o040000)
}

fn is_link_mode(perm: Option<u32>) -> bool {
    perm.is_some_and(|p| p & 0o170000 == 0o120000)
}

impl RemoteFs for SftpFs {
    fn home(&mut self) -> Result<String, String> {
        self.sftp.realpath(Path::new(".")).map(|p| p.to_string_lossy().into_owned()).map_err(se)
    }

    fn list(&mut self, dir: &str) -> Result<Vec<Entry>, String> {
        let items = self.sftp.readdir(Path::new(dir)).map_err(se)?;
        let mut out = Vec::new();
        for (path, st) in items {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            let link = is_link_mode(st.perm);
            let mut dir = is_dir_mode(st.perm);
            let mut size = st.size;
            if link {
                if let Ok(t) = self.sftp.stat(&path) {
                    dir = is_dir_mode(t.perm);
                    size = t.size;
                }
            }
            out.push(Entry { name, dir, link, size: if dir { None } else { size }, mtime: st.mtime.map(|m| m as i64 * 1000), mode: st.perm.map(|p| p & 0o7777) });
        }
        Ok(out)
    }

    fn stat(&mut self, path: &str) -> Option<(bool, Option<u64>)> {
        self.sftp.stat(Path::new(path)).ok().map(|s| (is_dir_mode(s.perm), s.size))
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        self.sftp.mkdir(Path::new(path), 0o755).map_err(se)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.sftp.rename(Path::new(from), Path::new(to), Some(ssh2::RenameFlags::ATOMIC | ssh2::RenameFlags::NATIVE)).map_err(se)
    }

    fn chmod(&mut self, path: &str, mode: u32) -> Result<(), String> {
        let st = ssh2::FileStat { size: None, uid: None, gid: None, perm: Some(mode), atime: None, mtime: None };
        self.sftp.setstat(Path::new(path), st).map_err(se)
    }

    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        self.sftp.unlink(Path::new(path)).map_err(se)
    }

    fn remove_dir(&mut self, path: &str) -> Result<(), String> {
        for (child, st) in self.sftp.readdir(Path::new(path)).map_err(se)? {
            let name = child.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name == "." || name == ".." {
                continue;
            }
            let c = join_remote(path, &name);
            if is_dir_mode(st.perm) && !is_link_mode(st.perm) {
                self.remove_dir(&c)?;
            } else {
                self.remove_file(&c)?;
            }
        }
        self.sftp.rmdir(Path::new(path)).map_err(se)
    }

    fn download(&mut self, remote: &str, local: &Path, progress: Progress) -> Result<(), String> {
        let mut src = self.sftp.open(Path::new(remote)).map_err(se)?;
        let mut dst = crate::os::fs::File::create(local).map_err(|e| format!("{}: {e}", local.display()))?;
        copy(&mut src, &mut dst, progress)
    }

    fn upload(&mut self, local: &Path, remote: &str, progress: Progress) -> Result<(), String> {
        let mut src = crate::os::fs::File::open(local).map_err(|e| format!("{}: {e}", local.display()))?;
        let mode = crate::os::fs::metadata(local).map(|m| {
            use crate::os::posix::fs::PermissionsExt;
            (m.permissions().mode() & 0o777) as i32
        });
        let mut dst = self
            .sftp
            .open_mode(Path::new(remote), ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::TRUNCATE, mode.unwrap_or(0o644), ssh2::OpenType::File)
            .map_err(se)?;
        copy(&mut src, &mut dst, progress)
    }

    fn read(&mut self, path: &str, limit: u64) -> Result<Vec<u8>, String> {
        let mut f = self.sftp.open(Path::new(path)).map_err(se)?;
        let mut out = Vec::new();
        (&mut f).take(limit + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let mut f = self.sftp.open_mode(Path::new(path), ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::TRUNCATE, 0o644, ssh2::OpenType::File).map_err(se)?;
        f.write_all(data).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())
    }
}

fn copy(src: &mut dyn Read, dst: &mut dyn Write, progress: Progress) -> Result<(), String> {
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0u64;
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if !progress(done) {
            return Err(CANCELLED.into());
        }
    }
    dst.flush().map_err(|e| e.to_string())
}

// ---------- FTP / FTPS ----------

use suppaftp::native_tls::TlsConnector as NativeConnector;
use suppaftp::types::FileType;

pub struct FtpFs<T: suppaftp::TlsStream> {
    c: suppaftp::ImplFtpStream<T>,
    closed: bool,
}

fn fe(e: suppaftp::FtpError) -> String {
    match e {
        suppaftp::FtpError::UnexpectedResponse(r) => {
            let body = String::from_utf8_lossy(&r.body).trim().to_string();
            if body.is_empty() { format!("The server answered {:?}.", r.status) } else { body }
        }
        suppaftp::FtpError::ConnectionError(e) => format!("Connection error: {e}"),
        other => other.to_string(),
    }
}

fn is_conn_err(e: &suppaftp::FtpError) -> bool {
    matches!(e, suppaftp::FtpError::ConnectionError(_))
}

fn connector(insecure: bool) -> Result<NativeConnector, String> {
    let mut b = NativeConnector::builder();
    if insecure {
        b.danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true);
    }
    b.build().map_err(|e| format!("TLS: {e}"))
}

fn first_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    (host, port).to_socket_addrs().map_err(|e| format!("Cannot connect to {host}: {e}"))?.next().ok_or_else(|| format!("Cannot connect to {host}: no address"))
}

/// Logs in to an FTP / FTPS server (a new control connection): what a Files session browses with, and one per
/// transfer.
pub fn open_ftp(v: &Value, password: &str) -> Result<Box<dyn RemoteFs>, String> {
    let protocol = server::protocol(v).to_string();
    let host = server::s(v, "host").to_string();
    let port = server::port(v).unwrap_or(if protocol == "ftps-implicit" { 990 } else { 21 });
    let user = server::s(v, "username").to_string();
    let (user, pass) = if user.is_empty() { ("anonymous".to_string(), if password.is_empty() { "anonymous@".to_string() } else { password.to_string() }) } else { (user, password.to_string()) };
    let insecure = v.get("ftpInsecure").and_then(Value::as_bool).unwrap_or(false);
    let addr = first_addr(&host, port)?;
    let failed = |e: suppaftp::FtpError| -> String {
        if let suppaftp::FtpError::UnexpectedResponse(r) = &e {
            if r.status == suppaftp::Status::NotLoggedIn {
                return format!("Login failed for {user}@{host}: {}", String::from_utf8_lossy(&r.body).trim());
            }
        }
        format!("Cannot connect to {host}: {}", fe(e))
    };
    match protocol.as_str() {
        "ftps" => {
            let mut c = suppaftp::NativeTlsFtpStream::connect_timeout(addr, Duration::from_secs(30)).map_err(failed)?;
            c = c.into_secure(suppaftp::NativeTlsConnector::from(connector(insecure)?), &host).map_err(failed)?;
            c.set_passive_nat_workaround(true);
            c.login(user.as_str(), pass.as_str()).map_err(failed)?;
            c.transfer_type(FileType::Binary).map_err(failed)?;
            Ok(Box::new(FtpFs { c, closed: false }))
        }
        "ftps-implicit" => {
            let tls = connector(insecure)?;
            let local = tls_relay(addr, &host, tls.clone())?;
            let mut c = suppaftp::FtpStream::connect_timeout(local, Duration::from_secs(30)).map_err(failed)?;
            c.login(user.as_str(), pass.as_str()).map_err(failed)?;
            c.custom_command("PBSZ 0", &[suppaftp::Status::CommandOk]).map_err(failed)?;
            c.custom_command("PROT P", &[suppaftp::Status::CommandOk]).map_err(failed)?;
            c.transfer_type(FileType::Binary).map_err(failed)?;
            // the data connections go through a TLS relay of their own
            let real = addr.ip();
            let name = host.clone();
            let mut c = c.passive_stream_builder(move |a: SocketAddr| {
                let ip = a.ip();
                let usable = !(ip.is_loopback() || ip.is_unspecified() || matches!(ip, std::net::IpAddr::V4(v4) if v4.is_private()));
                let target = SocketAddr::new(if usable { ip } else { real }, a.port());
                let local = tls_relay(target, &name, tls.clone()).map_err(|e| suppaftp::FtpError::SecureError(e))?;
                TcpStream::connect(local).map_err(suppaftp::FtpError::ConnectionError)
            });
            c.set_passive_nat_workaround(false);
            Ok(Box::new(FtpFs { c, closed: false }))
        }
        _ => {
            let mut c = suppaftp::FtpStream::connect_timeout(addr, Duration::from_secs(30)).map_err(failed)?;
            c.set_passive_nat_workaround(true);
            c.login(user.as_str(), pass.as_str()).map_err(failed)?;
            c.transfer_type(FileType::Binary).map_err(failed)?;
            Ok(Box::new(FtpFs { c, closed: false }))
        }
    }
}

/// Implicit FTPS: a local port whose one connection is carried over TLS to `target` (the FTP client then talks plain
/// FTP to it). The TCP connection is made at once (so a wrong address fails here), the TLS handshake in the relay's
/// thread: an FTP server only answers it on a data connection once it got the command (RETR, STOR, LIST). The relay
/// ends with either side.
fn tls_relay(target: SocketAddr, domain: &str, tls: NativeConnector) -> Result<SocketAddr, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    let tcp = crate::os::net::connect_timeout(&target, Duration::from_secs(30)).map_err(|e| format!("Cannot connect to {target}: {e}"))?;
    let domain = domain.to_string();
    std::thread::spawn(move || {
        let Ok((mut plain, _)) = listener.accept() else { return };
        drop(listener);
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(60)));
        let Ok(mut secure) = tls.connect(&domain, tcp) else { return };
        let _ = plain.set_nonblocking(true);
        let _ = secure.get_ref().set_read_timeout(Some(Duration::from_millis(15)));
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut busy = false;
            match secure.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = plain.set_nonblocking(false);
                    if plain.write_all(&buf[..n]).is_err() {
                        break;
                    }
                    let _ = plain.set_nonblocking(true);
                    busy = true;
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(_) => break,
            }
            match plain.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if secure.write_all(&buf[..n]).is_err() {
                        break;
                    }
                    let _ = secure.flush();
                    busy = true;
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
                Err(_) => break,
            }
            if !busy {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let _ = secure.shutdown();
    });
    Ok(local)
}

fn ftp_entry(f: &suppaftp::list::File) -> Entry {
    use suppaftp::list::PosixPexQuery as Q;
    let bit = |q: Q, r: u32| -> u32 { (if f.can_read(q) { 4 } else { 0 } | if f.can_write(q) { 2 } else { 0 } | if f.can_execute(q) { 1 } else { 0 }) << r };
    let mode = bit(Q::Owner, 6) | bit(Q::Group, 3) | bit(Q::Others, 0);
    let mtime = f.modified().duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64).filter(|m| *m > 0);
    let dir = f.is_directory();
    Entry { name: f.name().to_string(), dir, link: f.is_symlink(), size: if dir { None } else { Some(f.size() as u64) }, mtime, mode: Some(mode) }
}

impl<T: suppaftp::TlsStream + Send + 'static> FtpFs<T> {
    fn track<R>(&mut self, r: suppaftp::FtpResult<R>) -> Result<R, String> {
        r.map_err(|e| {
            if is_conn_err(&e) {
                self.closed = true;
            }
            fe(e)
        })
    }
}

impl<T: suppaftp::TlsStream + Send + 'static> RemoteFs for FtpFs<T> {
    fn home(&mut self) -> Result<String, String> {
        let r = self.c.pwd();
        self.track(r)
    }

    fn list(&mut self, dir: &str) -> Result<Vec<Entry>, String> {
        let r = self.c.cwd(dir);
        self.track(r)?;
        let lines = match self.c.mlsd(None) {
            Ok(l) => l.into_iter().filter_map(|l| suppaftp::list::ListParser::parse_mlsd(&l).ok()).collect::<Vec<_>>(),
            Err(e) if is_conn_err(&e) => {
                self.closed = true;
                return Err(fe(e));
            }
            Err(_) => {
                let r = self.c.list(None);
                self.track(r)?.iter().filter_map(|l| l.parse::<suppaftp::list::File>().ok()).collect()
            }
        };
        Ok(lines.iter().filter(|f| f.name() != "." && f.name() != "..").map(ftp_entry).collect())
    }

    fn stat(&mut self, path: &str) -> Option<(bool, Option<u64>)> {
        if self.c.cwd(path).is_ok() {
            return Some((true, None));
        }
        self.c.size(path).ok().map(|s| (false, Some(s as u64)))
    }

    fn mkdir(&mut self, path: &str) -> Result<(), String> {
        let r = self.c.mkdir(path);
        self.track(r)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let r = self.c.rename(from, to);
        self.track(r)
    }

    fn chmod(&mut self, path: &str, mode: u32) -> Result<(), String> {
        let r = self.c.site(format!("CHMOD {mode:o} {path}"));
        self.track(r).map(|_| ())
    }

    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        let r = self.c.rm(path);
        self.track(r)
    }

    fn remove_dir(&mut self, path: &str) -> Result<(), String> {
        for e in self.list(path)? {
            let child = join_remote(path, &e.name);
            if e.dir && !e.link {
                self.remove_dir(&child)?;
            } else {
                self.remove_file(&child)?;
            }
        }
        let r = self.c.rmdir(path);
        self.track(r)
    }

    fn download(&mut self, remote: &str, local: &Path, progress: Progress) -> Result<(), String> {
        let mut dst = crate::os::fs::File::create(local).map_err(|e| format!("{}: {e}", local.display()))?;
        let mut why = None;
        let r = self.c.retr(remote, |src| {
            copy(src, &mut dst, progress).map_err(|e| {
                why = Some(e);
                suppaftp::FtpError::ConnectionError(std::io::Error::other("stopped"))
            })
        });
        if let Some(w) = why {
            return Err(w);
        }
        self.track(r)
    }

    fn upload(&mut self, local: &Path, remote: &str, progress: Progress) -> Result<(), String> {
        let mut src = crate::os::fs::File::open(local).map_err(|e| format!("{}: {e}", local.display()))?;
        let r = self.c.put_with_stream(remote);
        let mut stream = self.track(r)?;
        let copied = copy(&mut src, &mut stream, progress);
        let r = stream.finish();
        copied?;
        self.track(r)
    }

    fn read(&mut self, path: &str, limit: u64) -> Result<Vec<u8>, String> {
        let r = self.c.retr(path, |src| {
            let mut out = Vec::new();
            src.take(limit + 1).read_to_end(&mut out).map_err(suppaftp::FtpError::ConnectionError)?;
            Ok(out)
        });
        self.track(r)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let r = self.c.put_with_stream(path);
        let mut stream = self.track(r)?;
        let w = stream.write_all(data).map_err(|e| e.to_string());
        let r = stream.finish();
        w?;
        self.track(r)
    }

    fn closed(&self) -> bool {
        self.closed
    }
}

// ---------- text ----------

/// A file's bytes as text for the editor: only UTF-8 text that saving would give back byte for byte.
pub fn decode_text(data: &[u8], name: &str) -> Result<String, String> {
    if data.len() as u64 > TEXT_LIMIT {
        return Err(format!("{name} is too big to edit here (limit 5 MB). Download it instead."));
    }
    if data.contains(&0) {
        return Err(format!("{name} looks like a binary file. Download it instead."));
    }
    String::from_utf8(data.to_vec()).map_err(|_| format!("{name} is not UTF-8 text, so saving it here could damage it. Download it instead."))
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert_eq!(remote_path("/a/./b/../c/").unwrap(), "/a/c");
        assert_eq!(remote_path("/..").unwrap(), "/");
        assert!(remote_path("a/b").is_err());
        assert_eq!(remote_parent("/a/b").as_deref(), Some("/a"));
        assert_eq!(remote_parent("/a").as_deref(), Some("/"));
        assert_eq!(remote_parent("/"), None);
        assert_eq!(join_remote("/", "x"), "/x");
        assert_eq!(perm_string(Some(0o755), true, false), "drwxr-xr-x");
    }
}
