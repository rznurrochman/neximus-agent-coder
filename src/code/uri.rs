//! `file://` URIs of paths, as language servers name documents.
use std::path::{Path, PathBuf};

pub fn from_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let mut out = String::from("file://");
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-._~/".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    use crate::os::posix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for p in ["/home/me/a b/c#d.rs", "/tmp/ünï/%x.ts", "/x/y:z/[1].py"] {
            let u = from_path(Path::new(p));
            assert!(u.starts_with("file:///"));
            assert!(!u[7..].contains(' ') && !u[7..].contains('#'));
            assert_eq!(to_path(&u).unwrap(), PathBuf::from(p));
        }
        assert_eq!(from_path(Path::new("/a b")), "file:///a%20b");
        assert_eq!(to_path("file:///C%3A/x").unwrap(), PathBuf::from("/C:/x"));
        assert_eq!(to_path("file://localhost/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert!(to_path("untitled:1").is_none());
        assert_eq!(to_path("file:///a%2").unwrap(), PathBuf::from("/a%2"));
    }
}
