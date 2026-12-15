//! Getting the files of an agent's folder off the server, for the phone app (and anyone it sends a link to):
//!
//! - several items, or a folder, as one .zip made while it downloads (`files/measure` first tells its size and the
//!   heavy folders inside, node_modules, .git..., which can be left out);
//! - the changed files of the repository: a .zip of them, or a .patch for `git apply`;
//! - which of the paths shown in the CLI are files of the folder (`files/exists`), to offer them for download;
//! - temporary download links (`/dl/<token>`) for someone without Neximus: a page with a Download button (a chat
//!   app's link preview does not use up a once-only link) and the download itself. Kept in web-links.json (only the
//!   owner can read it), so a restart does not end them; listed and revoked from the app.
//!
//! What a link gives is resolved again in the agent's folder when it is used, with the same checks as every other
//! path here: nothing outside the folder, also through a symlink made later.
use super::zipstream::{compressible, ZipOut};
use super::*;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Request};
use axum::http::Method;
use axum::routing::delete;
use base64::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::task::{Context, Poll};

pub(super) fn routes() -> Router {
    Router::new()
        .route("/api/agents/{id}/files/measure", post(measure))
        .route("/api/agents/{id}/files/zip", post(zip_download))
        .route("/api/agents/{id}/files/exists", post(exists))
        .route("/api/agents/{id}/git/changes", post(git_changes))
        .route("/api/agents/{id}/links", post(link_create))
        .route("/api/links", get(link_list))
        .route("/api/links/{token}", delete(link_revoke))
        .route("/dl/{token}", get(link_page))
        .route("/dl/{token}/file", get(link_file))
}

/// The walk of `measure` stops after this many entries or this long (its answer then says "at least").
const MEASURE_ENTRIES: u64 = 500_000;
const MEASURE_TIME: Duration = Duration::from_secs(10);
/// Untracked files put into a patch one by one (each is a `git diff --no-index`).
const PATCH_UNTRACKED: usize = 2000;
/// A once-only link stays usable this long for the client that used it (a phone's browser hands the download to its
/// download manager, which asks again).
const ONCE_GRACE_MS: i64 = 10 * 60 * 1000;
const ONCE_GRACE_USES: u32 = 3;

// ---------- what is downloaded ----------

/// What a download gives: `file` (one file), `zip` (items of the folder), `git-zip` (the changed files of the
/// repository), `patch` (its changes as a patch).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Pack {
    kind: String,
    #[serde(default)]
    paths: Vec<String>,
    /// leave the heavy folders (node_modules, .git, target...) inside the chosen folders out
    #[serde(default)]
    skip_heavy: bool,
}

fn pack_of(b: &Value) -> Res<Pack> {
    let kind = match s_of(b, "kind") {
        k if k.is_empty() => "zip".to_string(),
        k => k,
    };
    if !matches!(kind.as_str(), "file" | "zip" | "git-zip" | "patch") {
        return Err(bad("Unknown kind of download."));
    }
    let paths: Vec<String> = b["paths"].as_array().map(|l| l.iter().filter_map(|p| p.as_str().map(String::from)).collect()).unwrap_or_default();
    if matches!(kind.as_str(), "file" | "zip") && paths.is_empty() {
        return Err(bad("Choose what to download."));
    }
    if kind == "file" && paths.len() != 1 {
        return Err(bad("One file at a time (several go as a .zip)."));
    }
    if paths.len() > 5000 {
        return Err(bad("Too many items at once: choose their folder instead."));
    }
    Ok(Pack { kind, paths, skip_heavy: b["skipHeavy"].as_bool().unwrap_or(false) })
}

/// An item of a .zip: where it is, and its name in the archive.
struct Item {
    abs: PathBuf,
    name: String,
}

/// The folder all the paths are in ("" for the agent's folder).
fn common_parent(rels: &[String]) -> String {
    let parents: Vec<Vec<&str>> = rels
        .iter()
        .map(|r| {
            let mut p: Vec<&str> = r.split('/').filter(|s| !s.is_empty()).collect();
            p.pop();
            p
        })
        .collect();
    let Some(first) = parents.first() else { return String::new() };
    let mut n = first.len();
    for p in &parents[1..] {
        n = n.min(p.len());
        for i in 0..n {
            if p[i] != first[i] {
                n = i;
                break;
            }
        }
    }
    first[..n].join("/")
}

/// The items of a .zip and its name: one item keeps its own name ("src" -> src.zip holding src/...); several are
/// named from the folder they are in.
fn plan_zip(root: &Path, paths: &[String]) -> Res<(Vec<Item>, String)> {
    let mut resolved = Vec::new();
    for p in paths {
        resolved.push(resolve_in(root, p, true)?);
    }
    let rels: Vec<String> = resolved.iter().map(|t| t.rel.clone()).collect();
    let parent = common_parent(&rels);
    let root_name = base_name(root);
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for t in resolved {
        let name = if t.rel.is_empty() {
            root_name.clone()
        } else if parent.is_empty() {
            t.rel.clone()
        } else {
            t.rel.strip_prefix(&format!("{parent}/")).unwrap_or(&t.rel).to_string()
        };
        if seen.insert(name.clone()) {
            items.push(Item { abs: t.abs, name });
        }
    }
    let stem = if items.len() == 1 {
        items[0].name.rsplit('/').next().unwrap_or("files").to_string()
    } else if parent.is_empty() {
        root_name
    } else {
        parent.rsplit('/').next().unwrap_or("files").to_string()
    };
    let stem = stem.trim_start_matches('.');
    let stem = if stem.is_empty() { "files" } else { stem };
    let zip_name = if items.len() == 1 && crate::os::fs::metadata(&items[0].abs).is_ok_and(|m| !m.nx_is_dir()) {
        // (one file asked for as a zip)
        format!("{}.zip", stem.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(stem))
    } else {
        format!("{stem}.zip")
    };
    Ok((items, zip_name))
}

fn mode_of(m: &crate::os::fs::Metadata) -> u32 {
    use crate::os::posix::fs::PermissionsExt;
    m.permissions().mode()
}

/// Writes items into the archive, folder trees included; what cannot be read (a file without permission, a link
/// that leaves the folder, a socket) is left out and listed in NEXIMUS-SKIPPED.txt at the end.
struct ZipWalk<'a, W: Write> {
    z: &'a mut ZipOut<W>,
    root: &'a Path,
    skip_heavy: bool,
    skipped: Vec<String>,
    heavy: Vec<String>,
}

impl<W: Write> ZipWalk<'_, W> {
    fn add(&mut self, abs: &Path, name: &str, top: bool) -> io::Result<()> {
        let meta = match crate::os::fs::symlink_metadata(abs) {
            Ok(m) => m,
            Err(e) => {
                self.skipped.push(format!("{name}: {e}"));
                return Ok(());
            }
        };
        let (path, meta) = if meta.file_type().is_symlink() {
            match crate::os::fs::canonicalize(abs) {
                Ok(real) if real.starts_with(self.root) => match crate::os::fs::metadata(&real) {
                    Ok(m) if m.is_file() => (real, m),
                    Ok(_) => {
                        self.skipped.push(format!("{name}: a link to a folder (left out)"));
                        return Ok(());
                    }
                    Err(e) => {
                        self.skipped.push(format!("{name}: {e}"));
                        return Ok(());
                    }
                },
                Ok(_) => {
                    self.skipped.push(format!("{name}: a link to a place outside the agent folder (left out)"));
                    return Ok(());
                }
                Err(_) => {
                    self.skipped.push(format!("{name}: a broken link"));
                    return Ok(());
                }
            }
        } else {
            (abs.to_path_buf(), meta)
        };
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        if meta.is_dir() {
            let base = name.rsplit('/').next().unwrap_or(name);
            if !top && self.skip_heavy && HEAVY_DIRS.contains(&base) {
                self.heavy.push(name.to_string());
                return Ok(());
            }
            self.z.add_dir(name, mode_of(&meta), mtime)?;
            let mut children: Vec<(String, PathBuf)> = match crate::os::fs::read_dir(&path) {
                Ok(rd) => rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect(),
                Err(e) => {
                    self.skipped.push(format!("{name}/: {e}"));
                    return Ok(());
                }
            };
            children.sort_by(|a, b| natural_cmp(&a.0, &b.0));
            for (child, p) in children {
                self.add(&p, &format!("{name}/{child}"), false)?;
            }
            return Ok(());
        }
        if !meta.is_file() {
            self.skipped.push(format!("{name}: not a regular file (a socket, a pipe or a device)"));
            return Ok(());
        }
        let mut f = match crate::os::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                self.skipped.push(format!("{name}: {e}"));
                return Ok(());
            }
        };
        self.z.add_file(name, mode_of(&meta), mtime, meta.len(), compressible(name), &mut f)?;
        Ok(())
    }
}

fn write_zip(out: &mut impl Write, root: &Path, items: Vec<Item>, skip_heavy: bool) -> io::Result<()> {
    let mut z = ZipOut::new(out);
    let mut walk = ZipWalk { z: &mut z, root, skip_heavy, skipped: Vec::new(), heavy: Vec::new() };
    for it in &items {
        walk.add(&it.abs, &it.name, true)?;
    }
    let (skipped, heavy) = (std::mem::take(&mut walk.skipped), std::mem::take(&mut walk.heavy));
    if !skipped.is_empty() || !heavy.is_empty() {
        let mut note = String::from("Neximus left these out of the archive.\n");
        if !heavy.is_empty() {
            note.push_str("\nHeavy folders (left out as chosen; download them on their own if needed):\n");
            for h in &heavy {
                note.push_str(&format!("  {h}/\n"));
            }
        }
        if !skipped.is_empty() {
            note.push_str("\nWhat could not be read:\n");
            for s in &skipped {
                note.push_str(&format!("  {s}\n"));
            }
        }
        z.add_bytes("NEXIMUS-SKIPPED.txt", note.as_bytes())?;
    }
    z.finish()?;
    Ok(())
}

// ---------- an answer that is written while it downloads ----------

/// The writer of a streamed answer: chunks of 256 KB to the network, a few ahead at most (a slow phone does not
/// pull the archive into memory). Fails (BrokenPipe) once the download is stopped, which stops the work.
struct ChanWriter {
    tx: tokio::sync::mpsc::Sender<Result<Bytes, io::Error>>,
    buf: Vec<u8>,
}

impl ChanWriter {
    fn send(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(256 * 1024)));
        self.tx.blocking_send(Ok(chunk)).map_err(|_| io::Error::new(ErrorKind::BrokenPipe, "the download was stopped"))
    }
}

impl Write for ChanWriter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 256 * 1024 {
            self.send()?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.send()
    }
}

struct Chunks(tokio::sync::mpsc::Receiver<Result<Bytes, io::Error>>);

impl futures_core::Stream for Chunks {
    type Item = Result<Bytes, io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// A download whose bytes `work` writes on a thread of its own. An error part-way breaks the download off (the
/// client sees an incomplete file, not a whole one).
fn streamed(name: &str, ctype: &str, work: impl FnOnce(&mut ChanWriter) -> io::Result<()> + Send + 'static) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, io::Error>>(8);
    std::thread::spawn(move || {
        let mut w = ChanWriter { tx: tx.clone(), buf: Vec::with_capacity(256 * 1024) };
        let r = work(&mut w).and_then(|_| w.flush());
        if let Err(e) = r {
            if e.kind() != ErrorKind::BrokenPipe {
                eprintln!("neximus: download: {e}");
                let _ = tx.blocking_send(Err(e));
            }
        }
    });
    (
        [(header::CONTENT_TYPE, ctype.to_string()), (header::CONTENT_DISPOSITION, disposition("attachment", name)), (header::CACHE_CONTROL, "no-store".to_string())],
        Body::from_stream(Chunks(rx)),
    )
        .into_response()
}

fn attachment(name: &str, ctype: &str, body: Body, size: Option<u64>) -> Response {
    let mut r = ([(header::CONTENT_TYPE, ctype.to_string()), (header::CONTENT_DISPOSITION, disposition("attachment", name)), (header::CACHE_CONTROL, "no-store".to_string())], body).into_response();
    if let Some(n) = size {
        if let Ok(v) = n.to_string().parse() {
            r.headers_mut().insert(header::CONTENT_LENGTH, v);
        }
    }
    r
}

// ---------- the changed files of the repository ----------

/// The top folder of the repository the agent's folder is in, and its name.
fn repo_top(t: &gitkit::Target) -> Res<(PathBuf, String)> {
    let r = gitkit::run0(t, &["rev-parse", "--show-toplevel"])?;
    let top = r.stdout.trim();
    if r.code != 0 || top.is_empty() {
        return Err(bad("The agent's folder is not in a git repository."));
    }
    let top = PathBuf::from(top);
    let name = base_name(&top);
    Ok((top, if name.is_empty() { "repository".into() } else { name }))
}

/// The changed and new files (`git status`, untracked ones one by one, ignored ones not), as paths in the
/// repository; and the deleted ones (they are only listed).
fn changed_files(t: &gitkit::Target, top: &Path) -> Res<(Vec<String>, Vec<String>)> {
    let r = gitkit::run0(t, &["status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames"])?;
    if r.code != 0 {
        return Err(bad(format!("{}{}", gitkit::last_lines(&r.stderr, 12), gitkit::hint(&r.stderr))));
    }
    let (mut changed, mut deleted) = (Vec::new(), Vec::new());
    for rec in r.stdout.split('\0') {
        if rec.len() < 4 {
            continue;
        }
        let path = &rec[3..];
        if path.split('/').any(|p| p == "..") || path.starts_with('/') {
            continue;
        }
        if crate::os::fs::symlink_metadata(top.join(path)).is_ok_and(|m| m.is_file() || m.file_type().is_symlink()) {
            changed.push(path.to_string());
        } else if !crate::os::fs::symlink_metadata(top.join(path)).is_ok_and(|m| m.is_dir()) {
            deleted.push(path.to_string());
        }
    }
    changed.sort();
    changed.dedup();
    deleted.sort();
    deleted.dedup();
    Ok((changed, deleted))
}

fn write_changes_zip(out: &mut impl Write, top: &Path, repo: &str, changed: Vec<String>, deleted: Vec<String>) -> io::Result<()> {
    let mut z = ZipOut::new(out);
    let mut walk = ZipWalk { z: &mut z, root: top, skip_heavy: false, skipped: Vec::new(), heavy: Vec::new() };
    for p in &changed {
        walk.add(&top.join(p), &format!("{repo}/{p}"), true)?;
    }
    let skipped = std::mem::take(&mut walk.skipped);
    if !deleted.is_empty() {
        let mut note = String::from("Deleted in the working copy (not in this archive):\n");
        for d in &deleted {
            note.push_str(&format!("  {d}\n"));
        }
        z.add_bytes(&format!("{repo}/NEXIMUS-DELETED.txt"), note.as_bytes())?;
    }
    if !skipped.is_empty() {
        let mut note = String::from("Neximus could not read these:\n");
        for s in &skipped {
            note.push_str(&format!("  {s}\n"));
        }
        z.add_bytes(&format!("{repo}/NEXIMUS-SKIPPED.txt"), note.as_bytes())?;
    }
    z.finish()?;
    Ok(())
}

/// Every change against the last commit (staged or not, binary files included), then the untracked files as new
/// files: what `git apply` (or `git am`-less review) needs in another copy of the repository.
fn make_patch(t: &gitkit::Target, top: &Path) -> Res<String> {
    let head = gitkit::run0(t, &["rev-parse", "--verify", "-q", "HEAD"])?.code == 0;
    let args: &[&str] = if head { &["diff", "HEAD", "--binary", "--no-color", "--no-ext-diff", "-M"] } else { &["diff", "--cached", "--binary", "--no-color", "--no-ext-diff"] };
    let r = gitkit::run(t, args, &gitkit::Opts { timeout: Some(Duration::from_secs(120)), ..Default::default() })?;
    if r.code != 0 {
        return Err(bad(format!("{}{}", gitkit::last_lines(&r.stderr, 12), gitkit::hint(&r.stderr))));
    }
    let mut text = r.stdout;
    let at_top = gitkit::Target { folder: top.to_string_lossy().into_owned(), run_as: t.run_as.clone() };
    let others = gitkit::run0(&at_top, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let untracked: Vec<&str> = others.stdout.split('\0').filter(|s| !s.is_empty()).collect();
    for p in untracked.iter().take(PATCH_UNTRACKED) {
        let d = gitkit::run0(&at_top, &["diff", "--no-index", "--binary", "--no-color", "--no-ext-diff", "--", "/dev/null", p])?;
        // (exit code 1: there are differences, as there always are against /dev/null)
        if d.code <= 1 {
            text.push_str(&d.stdout);
        }
    }
    if untracked.len() > PATCH_UNTRACKED {
        text.push_str(&format!("\n# Neximus: {} more untracked files were left out of this patch.\n", untracked.len() - PATCH_UNTRACKED));
    }
    if text.trim().is_empty() {
        return Err(bad("There are no changes to put in a patch."));
    }
    Ok(text)
}

// ---------- serving a download ----------

/// What a download is called and how big it is (None: made while it downloads), checked now: an error here is a
/// clear answer instead of a broken download.
async fn describe(id: String, pack: &Pack) -> Res<(String, Option<u64>)> {
    match pack.kind.as_str() {
        "file" => {
            let (_, name, size) = a_file(id, pack.paths[0].clone()).await?;
            Ok((name, Some(size)))
        }
        "zip" => {
            let (folder, _) = agent_of(id).await?;
            let paths = pack.paths.clone();
            let (_, name) = blocking(move || plan_zip(&real_root(&folder)?, &paths)).await?;
            Ok((name, None))
        }
        kind => {
            let t = git_target(id).await?;
            let (_, repo) = blocking(move || repo_top(&t)).await?;
            Ok((if kind == "patch" { format!("{repo}-changes.patch") } else { format!("{repo}-changes.zip") }, None))
        }
    }
}

async fn serve_pack(id: String, pack: Pack) -> Res<Response> {
    match pack.kind.as_str() {
        "file" => {
            let (abs, name, size) = a_file(id, pack.paths[0].clone()).await?;
            let body = file_body(&abs).await?;
            Ok(attachment(&name, "application/octet-stream", body, Some(size)))
        }
        "zip" => {
            let (folder, _) = agent_of(id).await?;
            let paths = pack.paths.clone();
            let (root, items, name) = blocking(move || {
                let root = real_root(&folder)?;
                let (items, name) = plan_zip(&root, &paths)?;
                Ok((root, items, name))
            })
            .await?;
            let skip = pack.skip_heavy;
            Ok(streamed(&name, "application/zip", move |w| write_zip(w, &root, items, skip)))
        }
        "git-zip" => {
            let t = git_target(id).await?;
            let (top, repo, changed, deleted) = blocking(move || {
                let (top, repo) = repo_top(&t)?;
                let (changed, deleted) = changed_files(&t, &top)?;
                if changed.is_empty() && deleted.is_empty() {
                    return Err(bad("Nothing changed since the last commit."));
                }
                Ok((top, repo, changed, deleted))
            })
            .await?;
            let name = format!("{repo}-changes.zip");
            Ok(streamed(&name, "application/zip", move |w| write_changes_zip(w, &top, &repo, changed, deleted)))
        }
        _ => {
            let t = git_target(id).await?;
            let (text, repo) = blocking(move || {
                let (top, repo) = repo_top(&t)?;
                Ok((make_patch(&t, &top)?, repo))
            })
            .await?;
            let size = text.len() as u64;
            Ok(attachment(&format!("{repo}-changes.patch"), "text/x-diff; charset=utf-8", Body::from(text), Some(size)))
        }
    }
}

// ---------- the calls of the app ----------

/// How much a .zip of these items holds: files, folders, bytes; the heavy folders inside (not counted: the app
/// offers to leave them out). Stops after 10 s or 500 000 entries (`cut`).
async fn measure(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Response> {
    let pack = pack_of(&b)?;
    let (folder, _) = agent_of(id).await?;
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let (items, name) = plan_zip(&root, &pack.paths)?;
        let (mut files, mut dirs, mut bytes) = (0u64, 0u64, 0u64);
        let mut heavy: Vec<String> = Vec::new();
        let start = Instant::now();
        let mut cut = false;
        let mut stack: Vec<(PathBuf, String, bool)> = items.into_iter().rev().map(|it| (it.abs, it.name, true)).collect();
        while let Some((abs, name, top)) = stack.pop() {
            if files + dirs >= MEASURE_ENTRIES || start.elapsed() > MEASURE_TIME {
                cut = true;
                break;
            }
            let Ok(meta) = crate::os::fs::symlink_metadata(&abs) else { continue };
            if meta.file_type().is_symlink() {
                if let Ok(m) = crate::os::fs::metadata(&abs) {
                    if m.is_file() {
                        files += 1;
                        bytes += m.len();
                    }
                }
                continue;
            }
            if meta.is_dir() {
                let base = name.rsplit('/').next().unwrap_or(&name).to_string();
                if !top && HEAVY_DIRS.contains(&base.as_str()) {
                    if heavy.len() < 100 {
                        heavy.push(name);
                    }
                    continue;
                }
                dirs += 1;
                if let Ok(rd) = crate::os::fs::read_dir(&abs) {
                    for e in rd.flatten() {
                        stack.push((e.path(), format!("{name}/{}", e.file_name().to_string_lossy()), false));
                    }
                }
            } else if meta.is_file() {
                files += 1;
                bytes += meta.len();
            }
        }
        Ok(json!({ "name": name, "files": files, "dirs": dirs, "bytes": bytes, "heavy": heavy, "cut": cut }))
    })
    .await?;
    Ok(no_store(v))
}

/// Items of the folder as one .zip, made while it downloads. Body: { paths, skipHeavy }.
async fn zip_download(UrlPath(id): UrlPath<String>, Json(mut b): Json<Value>) -> Res<Response> {
    b["kind"] = json!("zip");
    serve_pack(id, pack_of(&b)?).await
}

/// The changed files of the repository: { kind: "git-zip" | "patch" }.
async fn git_changes(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Response> {
    let pack = pack_of(&b)?;
    if !matches!(pack.kind.as_str(), "git-zip" | "patch") {
        return Err(bad("Ask for git-zip or patch."));
    }
    serve_pack(id, pack).await
}

/// Which of these paths (as a CLI prints them: relative to the agent's folder, absolute inside it, with a line
/// number, quoted, `@path`) are files or folders of the agent's folder: { found: { "<as given>": { path, dir,
/// size } } }.
async fn exists(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Response> {
    let asked: Vec<String> = b["paths"].as_array().map(|l| l.iter().filter_map(|p| p.as_str().map(String::from)).filter(|p| !p.is_empty() && p.len() <= 1024).take(300).collect()).unwrap_or_default();
    let (folder, _) = agent_of(id).await?;
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let given = folder.trim_end_matches('/').to_string();
        let real = root.to_string_lossy().trim_end_matches('/').to_string();
        let mut found = serde_json::Map::new();
        for raw in asked {
            let Some(rel) = cli_path(&raw, &given, &real) else { continue };
            let Ok(t) = resolve_in(&root, &rel, true) else { continue };
            if t.rel.is_empty() {
                continue;
            }
            let Ok(m) = crate::os::fs::metadata(&t.abs) else { continue };
            found.insert(raw, json!({ "path": t.rel, "dir": m.nx_is_dir(), "size": if m.nx_is_dir() { Value::Null } else { json!(m.len()) } }));
        }
        Ok(json!({ "found": found }))
    })
    .await?;
    Ok(no_store(v))
}

/// A path as a CLI prints it, made relative to the agent's folder (`given`: as the agent lists it, `real`: with
/// symlinks resolved); None for one outside it or that is no path.
fn cli_path(raw: &str, given: &str, real: &str) -> Option<String> {
    let mut p = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'));
    p = p.strip_prefix("file://").unwrap_or(p);
    p = p.strip_prefix('@').unwrap_or(p);
    // a line (and column) number: src/main.rs:12 or :12:5
    let mut s = p.to_string();
    for _ in 0..2 {
        if let Some((head, tail)) = s.rsplit_once(':') {
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                s = head.to_string();
            }
        }
    }
    let s = s.trim_end_matches(['.', ':']);
    if s.is_empty() || s.starts_with('~') || s.contains("://") {
        return None;
    }
    if s.starts_with('/') {
        for base in [given, real] {
            if base.is_empty() {
                continue;
            }
            if let Some(rest) = s.strip_prefix(base).and_then(|r| r.strip_prefix('/')) {
                return (!rest.is_empty()).then(|| rest.to_string());
            }
        }
        return None;
    }
    Some(s.strip_prefix("./").unwrap_or(s).to_string())
}

// ---------- temporary links ----------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct Link {
    token: String,
    agent_id: String,
    /// the agent's name when the link was made (the page shows it)
    agent: String,
    /// the download's file name
    name: String,
    pack: Pack,
    #[serde(default)]
    size: Option<u64>,
    created: i64,
    expires: i64,
    /// a once-only link: true
    #[serde(default)]
    once: bool,
    #[serde(default)]
    downloads: u32,
    /// a once-only link that was used: when, by whom, and how many more asks of that client are accepted
    #[serde(default)]
    spent_at: Option<i64>,
    #[serde(default)]
    spent_by: String,
    #[serde(default)]
    grace_left: u32,
}

impl Link {
    fn alive(&self, now: i64) -> bool {
        self.expires > now && self.spent_at.is_none_or(|at| now - at < ONCE_GRACE_MS && self.grace_left > 0)
    }

    /// Whether `client` may use it now (an unused one: anyone; a spent once-only one: the client that used it,
    /// a little while).
    fn usable_by(&self, client: &str, now: i64) -> bool {
        self.alive(now) && (self.spent_at.is_none() || self.spent_by == client)
    }

    fn json(&self) -> Value {
        json!({
            "token": self.token, "path": format!("/dl/{}", self.token), "agentId": self.agent_id, "agent": self.agent, "name": self.name,
            "kind": self.pack.kind, "paths": self.pack.paths, "size": self.size, "created": self.created, "expires": self.expires,
            "once": self.once, "used": self.spent_at.is_some(), "downloads": self.downloads,
        })
    }
}

fn links_file() -> PathBuf {
    crate::store::data_dir().join("web-links.json")
}

fn links() -> &'static Mutex<Vec<Link>> {
    static L: OnceLock<Mutex<Vec<Link>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(crate::os::fs::read_to_string(links_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()))
}

fn save_links(list: &[Link]) {
    if let Err(e) = crate::server::auth::write_private(&links_file(), &serde_json::to_string_pretty(list).unwrap_or_else(|_| "[]".into())) {
        eprintln!("neximus: download links: {e}");
    }
}

/// Drops the links that ended; true when some did (then the file is written).
fn prune(list: &mut Vec<Link>, now: i64) -> bool {
    let n = list.len();
    list.retain(|l| l.alive(now));
    list.len() != n
}

fn now_ms() -> i64 {
    crate::term::session::now_ms()
}

/// A new link. Body: { kind, paths, skipHeavy, ttl (seconds: 5 min to 30 days, default a day), once }.
async fn link_create(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Json<Value>> {
    let pack = pack_of(&b)?;
    let (name, size) = describe(id.clone(), &pack).await?;
    let agent_id = id.clone();
    let agent = on_ui(move || super::super::require_agent(&agent_id).map(|a| a.name())).await??;
    let ttl = b["ttl"].as_i64().unwrap_or(86_400).clamp(300, 30 * 86_400);
    let now = now_ms();
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crate::views::settings::local::crypto::random(24));
    let link = Link {
        token,
        agent_id: id,
        agent,
        name,
        pack,
        size,
        created: now,
        expires: now + ttl * 1000,
        once: b["once"].as_bool().unwrap_or(false),
        downloads: 0,
        spent_at: None,
        spent_by: String::new(),
        grace_left: 0,
    };
    let v = link.json();
    let mut list = links().lock();
    prune(&mut list, now);
    list.push(link);
    save_links(&list);
    Ok(Json(v))
}

/// The links still good, newest first (`agent`: only that agent's).
async fn link_list(Query(q): Query<HashMap<String, String>>) -> Response {
    let agent = param(&q, "agent");
    let now = now_ms();
    let mut list = links().lock();
    if prune(&mut list, now) {
        save_links(&list);
    }
    let mut out: Vec<&Link> = list.iter().filter(|l| agent.is_empty() || l.agent_id == agent).collect();
    out.sort_by(|a, b| b.created.cmp(&a.created));
    no_store(json!({ "links": out.iter().map(|l| l.json()).collect::<Vec<_>>() }))
}

async fn link_revoke(UrlPath(token): UrlPath<String>) -> Res<Json<Value>> {
    let mut list = links().lock();
    let n = list.len();
    list.retain(|l| l.token != token);
    if list.len() == n {
        return Err(fail(StatusCode::NOT_FOUND, "That link is not there (any more)."));
    }
    save_links(&list);
    Ok(Json(json!({ "ok": true })))
}

fn client_of(req: &Request) -> String {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    crate::server::client_addr(req.headers(), peer)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn human_bytes(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", units[i]) }
}

/// The page of a link (and of one that ended): no script, its own styles only, not indexed, no referrer.
fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>{t}</title><style>
:root{{--bg:#f4f5f7;--card:#fff;--text:#16181d;--muted:#5d6472;--accent:#3b5bdb;--on-accent:#fff;--line:#e1e4ea}}
@media (prefers-color-scheme:dark){{:root{{--bg:#0f1115;--card:#181b22;--text:#e8eaf0;--muted:#9aa1b0;--accent:#7c95ff;--on-accent:#0b0d12;--line:#2a2f3a}}}}
*{{box-sizing:border-box}}body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;padding:16px;background:var(--bg);color:var(--text);font:16px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif}}
main{{width:100%;max-width:440px;background:var(--card);border:1px solid var(--line);border-radius:14px;padding:24px}}
h1{{font-size:19px;margin:0 0 6px;word-break:break-all}}p{{margin:6px 0;color:var(--muted);font-size:14px}}
a.btn{{display:block;margin-top:18px;text-align:center;padding:12px;border-radius:10px;background:var(--accent);color:var(--on-accent);text-decoration:none;font-weight:600}}
small{{display:block;margin-top:16px;color:var(--muted);font-size:12px}}
</style></head><body><main>{b}<small>Shared from Neximus</small></main></body></html>"#,
        t = esc(title),
        b = body
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::HeaderName::from_static("x-robots-tag"), "noindex, nofollow"),
            (header::HeaderName::from_static("referrer-policy"), "no-referrer"),
            (header::HeaderName::from_static("content-security-policy"), "default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; frame-ancestors 'none'"),
        ],
        html,
    )
        .into_response()
}

fn gone() -> Response {
    page(StatusCode::NOT_FOUND, "Link not available", "<h1>This link is not available</h1><p>It has expired, was already used, or was revoked. Ask the sender for a new one.</p>")
}

/// The page of a link: what it gives and a Download button. Looking at it does not use the link up.
async fn link_page(UrlPath(token): UrlPath<String>, req: Request) -> Response {
    let client = client_of(&req);
    let now = now_ms();
    let link = {
        let list = links().lock();
        list.iter().find(|l| l.token == token && l.usable_by(&client, now)).cloned()
    };
    let Some(l) = link else { return gone() };
    let what = match l.pack.kind.as_str() {
        "file" => l.size.map(human_bytes).unwrap_or_default(),
        "zip" if l.pack.paths.len() == 1 => "a .zip archive of a folder".to_string(),
        "zip" => format!("a .zip archive of {} items", l.pack.paths.len()),
        "git-zip" => "a .zip archive of the changed files".to_string(),
        _ => "a patch of the changes (git apply)".to_string(),
    };
    let left = (l.expires - now).max(0) / 1000;
    // (rounded: a 7-day link made a minute ago still reads "7 days")
    let until = if left >= 2 * 86_400 - 1800 {
        format!("{} days", (left + 43_200) / 86_400)
    } else if left >= 2 * 3600 - 60 {
        format!("{} hours", (left + 1800) / 3600)
    } else {
        format!("{} minutes", ((left + 30) / 60).max(1))
    };
    let once = if l.once { " It can be downloaded once." } else { "" };
    let body = format!(
        "<h1>{name}</h1><p>{what}</p><p>From the agent “{agent}”. Available for {until} more.{once}</p><a class=\"btn\" href=\"{tok}/file\" rel=\"nofollow\">Download</a>",
        name = esc(&l.name),
        what = esc(&what),
        agent = esc(&l.agent),
        tok = esc(&l.token)
    );
    page(StatusCode::OK, &l.name, &body)
}

/// The download of a link; a once-only link is used up by it (its client may ask again for a few minutes). A
/// HEAD (a download manager checking first) uses nothing.
async fn link_file(UrlPath(token): UrlPath<String>, req: Request) -> Response {
    let client = client_of(&req);
    let head = req.method() == Method::HEAD;
    let now = now_ms();
    let link = {
        let mut list = links().lock();
        let Some(l) = list.iter_mut().find(|l| l.token == token && l.usable_by(&client, now)) else {
            return gone();
        };
        if !head {
            l.downloads += 1;
            if l.once {
                if l.spent_at.is_none() {
                    l.spent_at = Some(now);
                    l.spent_by = client.clone();
                    l.grace_left = ONCE_GRACE_USES;
                } else {
                    l.grace_left = l.grace_left.saturating_sub(1);
                }
            }
        }
        let l = l.clone();
        if !head {
            save_links(&list);
        }
        l
    };
    match serve_pack(link.agent_id.clone(), link.pack.clone()).await {
        Ok(r) => r,
        Err(e) => page(e.status, "Download failed", &format!("<h1>The download is not available</h1><p>{}</p>", esc(&e.msg))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_parent_of_paths() {
        assert_eq!(common_parent(&["src/a.rs".into(), "src/lib/b.rs".into()]), "src");
        assert_eq!(common_parent(&["src/a.rs".into(), "docs/b.md".into()]), "");
        assert_eq!(common_parent(&["src".into()]), "");
        assert_eq!(common_parent(&["a/b/c".into(), "a/b/d".into()]), "a/b");
    }

    #[test]
    fn paths_as_a_cli_prints_them() {
        let (g, r) = ("/home/u/proj", "/data/proj");
        assert_eq!(cli_path("src/main.rs:12:5", g, r).as_deref(), Some("src/main.rs"));
        assert_eq!(cli_path("@src/app.ts", g, r).as_deref(), Some("src/app.ts"));
        assert_eq!(cli_path("`./dist/app.apk`", g, r).as_deref(), Some("dist/app.apk"));
        assert_eq!(cli_path("/home/u/proj/README.md", g, r).as_deref(), Some("README.md"));
        assert_eq!(cli_path("/data/proj/x/y.txt.", g, r).as_deref(), Some("x/y.txt"));
        assert_eq!(cli_path("/etc/passwd", g, r), None);
        assert_eq!(cli_path("~/notes.txt", g, r), None);
        assert_eq!(cli_path("https://example.com/a.js", g, r), None);
    }

    #[test]
    fn once_links_serve_their_first_client_a_little_while() {
        let now = 1_000_000;
        let mut l = Link {
            token: "t".into(),
            agent_id: "a".into(),
            agent: "A".into(),
            name: "f".into(),
            pack: Pack { kind: "file".into(), paths: vec!["f".into()], skip_heavy: false },
            size: None,
            created: now,
            expires: now + 3_600_000,
            once: true,
            downloads: 0,
            spent_at: None,
            spent_by: String::new(),
            grace_left: 0,
        };
        assert!(l.usable_by("1.2.3.4", now));
        l.spent_at = Some(now);
        l.spent_by = "1.2.3.4".into();
        l.grace_left = ONCE_GRACE_USES;
        assert!(l.usable_by("1.2.3.4", now + 1000));
        assert!(!l.usable_by("5.6.7.8", now + 1000));
        assert!(!l.usable_by("1.2.3.4", now + ONCE_GRACE_MS + 1));
        l.grace_left = 0;
        assert!(!l.alive(now + 1000));
        let mut list = vec![l];
        assert!(prune(&mut list, now + 1000));
        assert!(list.is_empty());
    }

    #[test]
    fn zip_of_a_folder_has_its_tree_and_leaves_heavy_folders_out() {
        let dir = std::env::temp_dir().join(format!("nx-zip-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("proj/src")).unwrap();
        std::fs::create_dir_all(dir.join("proj/node_modules/x")).unwrap();
        std::fs::write(dir.join("proj/src/a.txt"), "a").unwrap();
        std::fs::write(dir.join("proj/node_modules/x/b.txt"), "b").unwrap();
        crate::os::posix::fs::symlink("/etc/hostname", dir.join("proj/out-link")).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();
        let (items, name) = plan_zip(&root, &["proj".into()]).ok().unwrap();
        assert_eq!(name, "proj.zip");
        let mut out = Vec::new();
        write_zip(&mut out, &root, items, true).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("proj/src/a.txt"));
        assert!(!text.contains("node_modules/x/b.txt"));
        assert!(text.contains("NEXIMUS-SKIPPED.txt"));
        let (items, name) = plan_zip(&root, &["proj/src/a.txt".into(), "proj/node_modules".into()]).ok().unwrap();
        assert_eq!(name, "proj.zip");
        assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["src/a.txt", "node_modules"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
