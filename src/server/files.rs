//! The files of the web UI (web/): `/` is index.html, the rest by path, never outside the folder.
#[allow(unused_imports)]
use crate::os::NxPath;
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use std::path::{Component, Path, PathBuf};

pub fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// The file of `url_path` under `root`: None for a path that would leave it (.., absolute parts) or no file.
pub fn resolve(root: &Path, url_path: &str) -> Option<PathBuf> {
    let rel = url_path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let mut out = root.to_path_buf();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(p) => out.push(p),
            _ => return None,
        }
    }
    let out = if out.nx_is_dir() { out.join("index.html") } else { out };
    // (a link inside web/ that points outside is not followed)
    let real = out.canonicalize().ok()?;
    real.starts_with(root.canonicalize().ok()?).then_some(real).filter(|p| p.nx_is_file())
}

pub async fn serve(req: Request) -> Response {
    let path = percent_decode(req.uri().path());
    if path.starts_with("/api/") || path.starts_with("/ws/") {
        return (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({ "error": format!("No such call: {path}") }))).into_response();
    }
    let root = super::web_dir();
    let Some(file) = resolve(&root, &path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, content_type(&file)), (header::CACHE_CONTROL, "no-cache")], bytes).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside() {
        let root = std::env::temp_dir().join(format!("nx-web-files-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&root);
        crate::os::fs::create_dir_all(root.join("js")).unwrap();
        crate::os::fs::write(root.join("index.html"), "<p>").unwrap();
        crate::os::fs::write(root.join("js/app.js"), "x").unwrap();
        crate::os::fs::write(root.with_extension("secret"), "s").unwrap();
        crate::os::posix::fs::symlink(root.with_extension("secret"), root.join("link")).unwrap();
        assert!(resolve(&root, "/").unwrap().ends_with("index.html"));
        assert!(resolve(&root, "/js/app.js").is_some());
        assert!(resolve(&root, "/js").is_none(), "a folder without an index.html");
        assert!(resolve(&root, "/../etc/passwd").is_none());
        assert!(resolve(&root, &percent_decode("/%2e%2e/x")).is_none());
        assert!(resolve(&root, "/link").is_none(), "a link out of the folder");
        assert!(resolve(&root, "/nope.js").is_none());
        assert_eq!(content_type(Path::new("a.mjs")), "text/javascript; charset=utf-8");
        let _ = crate::os::fs::remove_dir_all(&root);
        let _ = crate::os::fs::remove_file(root.with_extension("secret"));
    }
}
