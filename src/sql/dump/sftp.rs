//! An SSH server of the "servers" collection as a backup destination, over SFTP (ssh2, logged in the way the SQL
//! tunnels log in: src/sql/tunnel.rs). Folders are relative to the login's home unless they start with "/".
#[allow(unused_imports)]
use crate::os::NxPath;
use super::tunnel::{self, SshServer};
use super::{Res, SqlError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The saved server `id`, its password decrypted. Works on any thread (reads the store itself).
pub fn server(id: &str) -> Res<SshServer> {
    let doc = super::super::tasks::store_items("servers").into_iter().find(|s| s["id"].as_str() == Some(id)).ok_or_else(|| SqlError::bad("The SSH server of this destination no longer exists."))?;
    let enc = doc["passwordEnc"].as_str().unwrap_or("");
    let password = if enc.is_empty() { String::new() } else { crate::secrets::unprotect(enc).map_err(|_| SqlError::bad(format!("The saved password of {} could not be decrypted.", doc["name"].as_str().unwrap_or(""))))? };
    Ok(SshServer::from_json(&doc, password))
}

pub struct Remote {
    sftp: ssh2::Sftp,
    _sess: ssh2::Session,
    pub dir: PathBuf,
    pub name: String,
}

fn err(what: &str, e: ssh2::Error) -> SqlError {
    SqlError::new(502, format!("SFTP {what}: {e}"))
}

impl Remote {
    /// Logs in. trust: a host key fingerprint the user has just confirmed.
    pub fn open(server_id: &str, dir: &str, trust: Option<&str>) -> Res<Remote> {
        let s = server(server_id)?;
        let (sess, _) = tunnel::connect(&s, trust)?;
        let sftp = sess.sftp().map_err(|e| err("start", e))?;
        let dir = dir.trim();
        let dir = if dir.is_empty() || dir == "~" {
            sftp.realpath(Path::new(".")).map_err(|e| err("home folder", e))?
        } else if let Some(rest) = dir.strip_prefix("~/") {
            sftp.realpath(Path::new(".")).map_err(|e| err("home folder", e))?.join(rest)
        } else if dir.starts_with('/') {
            PathBuf::from(dir)
        } else {
            sftp.realpath(Path::new(".")).map_err(|e| err("home folder", e))?.join(dir)
        };
        Ok(Remote { sftp, _sess: sess, dir, name: s.name })
    }

    /// Makes the folder (and its parents) when it is missing.
    pub fn ensure_dir(&self, sub: Option<&str>) -> Res<PathBuf> {
        let target = match sub {
            Some(s) => self.dir.join(s),
            None => self.dir.clone(),
        };
        let mut at = PathBuf::from("/");
        for part in target.components().skip(1) {
            at.push(part);
            if self.sftp.stat(&at).is_err() {
                self.sftp.mkdir(&at, 0o755).map_err(|e| err(&format!("mkdir {}", at.display()), e))?;
            }
        }
        Ok(target)
    }

    pub fn put(&self, local: &Path, name: &str, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Res<String> {
        let target = self.dir.join(name);
        if let Some(parent) = Path::new(name).parent().filter(|p| !p.as_os_str().is_empty()) {
            self.ensure_dir(Some(&parent.to_string_lossy()))?;
        } else {
            self.ensure_dir(None)?;
        }
        let size = crate::os::fs::metadata(local).map(|m| m.len()).unwrap_or(0);
        let mut src = crate::os::fs::File::open(local).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", local.display())))?;
        let part = PathBuf::from(format!("{}.part", target.display()));
        let mut dst = self.sftp.create(&part).map_err(|e| err(&format!("create {}", part.display()), e))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut sent = 0u64;
        loop {
            if cancel.load(Ordering::SeqCst) {
                drop(dst);
                let _ = self.sftp.unlink(&part);
                return Err(SqlError::new(499, "Cancelled."));
            }
            let n = src.read(&mut buf).map_err(|e| SqlError::bad(e.to_string()))?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).map_err(|e| SqlError::new(502, format!("SFTP write to {}: {e}", target.display())))?;
            sent += n as u64;
            progress(sent, size);
        }
        drop(dst);
        let _ = self.sftp.unlink(&target);
        self.sftp.rename(&part, &target, None).map_err(|e| err(&format!("rename to {}", target.display()), e))?;
        Ok(target.to_string_lossy().into_owned())
    }

    pub fn get(&self, name: &str, local: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Res<u64> {
        let src_path = if name.starts_with('/') { PathBuf::from(name) } else { self.dir.join(name) };
        let size = self.sftp.stat(&src_path).ok().and_then(|s| s.size).unwrap_or(0);
        let mut src = self.sftp.open(&src_path).map_err(|e| err(&format!("open {}", src_path.display()), e))?;
        let mut dst = std::io::BufWriter::new(crate::os::fs::File::create(local).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", local.display())))?);
        let mut buf = vec![0u8; 256 * 1024];
        let mut got = 0u64;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Cancelled."));
            }
            let n = src.read(&mut buf).map_err(|e| SqlError::new(502, format!("SFTP read of {}: {e}", src_path.display())))?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).map_err(|e| SqlError::bad(e.to_string()))?;
            got += n as u64;
            progress(got, size);
        }
        dst.flush().map_err(|e| SqlError::bad(e.to_string()))?;
        Ok(got)
    }

    /// The entries of the folder (or of a sub-folder): name, size, is a folder.
    pub fn list(&self, sub: Option<&str>) -> Res<Vec<(String, u64, bool)>> {
        let at = match sub {
            Some(s) => self.dir.join(s),
            None => self.dir.clone(),
        };
        let entries = match self.sftp.readdir(&at) {
            Ok(e) => e,
            Err(_) if self.sftp.stat(&at).is_err() => return Ok(Vec::new()),
            Err(e) => return Err(err(&format!("list {}", at.display()), e)),
        };
        Ok(entries.into_iter().filter_map(|(p, st)| p.file_name().map(|n| (n.to_string_lossy().into_owned(), st.size.unwrap_or(0), st.nx_is_dir()))).collect())
    }

    /// Deletes a file, or a folder with the files in it.
    pub fn delete(&self, name: &str) -> Res<()> {
        let p = self.dir.join(name);
        let is_dir = self.sftp.stat(&p).map(|s| s.nx_is_dir()).unwrap_or(false);
        if is_dir {
            for (n, _, d) in self.list(Some(name))? {
                if d {
                    self.delete(&format!("{name}/{n}"))?;
                } else {
                    self.sftp.unlink(&p.join(&n)).map_err(|e| err("delete", e))?;
                }
            }
            self.sftp.rmdir(&p).map_err(|e| err("delete folder", e))
        } else {
            self.sftp.unlink(&p).map_err(|e| err(&format!("delete {}", p.display()), e))
        }
    }
}
