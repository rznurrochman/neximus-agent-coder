//! Docker and Podman on this machine, through the Docker menu's engine client (src/containers/engine.rs): dangling
//! images, images no container uses (opt-in) and the build cache, each with its size; deleted through the engine API
//! (image remove without force: an image a container uses is refused by the engine; builder prune).
use super::{Item, Section};
use crate::views::docker::containers::engine::{self, Container, Host, Image, LOCAL};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The engines looked at, in order.
pub const ENGINES: [&str; 2] = ["docker", "podman"];

/// The images that can go: the dangling ones (no tag, no container), and with `unused` the tagged ones no container
/// (running or stopped) uses. Pure: tested on its own.
pub fn plan(engine_key: &str, images: &[Image], containers: &[Container], unused: bool) -> Vec<Item> {
    let name = engine::engine(engine_key).name;
    let used: std::collections::HashSet<&str> = containers.iter().map(|c| c.image_id.as_str()).collect();
    let mut out = Vec::new();
    for i in images {
        if used.contains(i.id.as_str()) {
            continue;
        }
        let dangling = i.tags.is_empty();
        if !dangling && !unused {
            continue;
        }
        let short: String = i.id.trim_start_matches("sha256:").chars().take(12).collect();
        out.push(Item {
            id: format!("d:{engine_key}:img:{}", i.id),
            section: Some(Section::Docker),
            kind: if dangling { "dangling".into() } else { "unused".into() },
            path: i.id.clone(),
            label: if dangling { format!("<none> {short}") } else { i.tags.join(", ") },
            note: if dangling { format!("{name} · dangling image (no tag, no container)") } else { format!("{name} · image no container uses (pulled again when needed)") },
            size: i.size,
            files: 0,
            ..Default::default()
        });
    }
    out.sort_by(|a, b| b.size.cmp(&a.size));
    out
}

/// The build cache item (what a builder prune frees).
pub fn build_cache_item(engine_key: &str, reclaimable: u64) -> Item {
    Item {
        id: format!("d:{engine_key}:build"),
        section: Some(Section::Docker),
        kind: "build-cache".into(),
        path: "build cache".into(),
        label: format!("{} build cache", engine::engine(engine_key).name),
        note: "layers no build uses now; made again by the next build".into(),
        size: reclaimable,
        ..Default::default()
    }
}

/// The images and build cache of a connected engine.
pub fn scan_host(host: &Host, unused: bool) -> Result<Vec<Item>, String> {
    let key = host.engine.key;
    let images = host.images().map_err(|e| e.message)?;
    let containers = host.containers().map_err(|e| e.message)?;
    let mut items = plan(key, &images, &containers, unused);
    if let Ok(df) = host.disk_usage() {
        if df.has_build_cache && df.build_cache.reclaimable > 0 {
            items.push(build_cache_item(key, df.build_cache.reclaimable));
        }
    }
    Ok(items)
}

/// Deletes one item through the engine: what it freed.
pub fn delete(host: &Host, item: &Item) -> Result<u64, String> {
    let rest = item.id.strip_prefix("d:").ok_or("not a Docker item")?;
    let (_, what) = rest.split_once(':').ok_or("not a Docker item")?;
    if what == "build" {
        return host.prune_build_cache().map(|p| p.space).map_err(|e| e.message);
    }
    let id = what.strip_prefix("img:").ok_or("not a Docker item")?;
    // a tagged image: each of its tags (the engine refuses an image of several tags without force; the last tag
    // removed deletes it), never forced
    if item.kind == "unused" {
        for tag in item.label.split(", ").filter(|t| !t.is_empty()) {
            host.remove_image(tag, false).map_err(|e| e.message)?;
        }
        if !host.images().map_err(|e| e.message)?.iter().any(|i| i.id == id) {
            return Ok(item.size);
        }
    }
    host.remove_image(id, false).map(|_| item.size).map_err(|e| e.message)
}

fn hosts() -> &'static Mutex<HashMap<String, Arc<Host>>> {
    static H: std::sync::OnceLock<Mutex<HashMap<String, Arc<Host>>>> = std::sync::OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

/// What came of looking at one engine.
pub enum Reach {
    Host(Arc<Host>),
    /// the socket is root's: the sudo password is needed first
    NeedsSudo(String),
    Failed(String),
    /// not on this machine at all
    Absent,
}

/// This machine's engine (kept for the deletion that follows a scan). Never asks for anything.
pub fn connect_local(key: &str) -> Reach {
    let e = engine::engine(key);
    if let Some(h) = hosts().lock().unwrap_or_else(|p| p.into_inner()).get(key).cloned() {
        if h.ping().is_ok() {
            return Reach::Host(h);
        }
    }
    let var = if key == "docker" { "DOCKER_HOST" } else { "CONTAINER_HOST" };
    let configured = std::env::var(var).is_ok_and(|v| !v.trim().is_empty());
    match engine::connect(e, LOCAL, None, "", None) {
        Ok((h, _)) => {
            hosts().lock().unwrap_or_else(|p| p.into_inner()).insert(key.to_string(), h.clone());
            Reach::Host(h)
        }
        Err(engine::ConnectErr::NeedsSudo(m)) => Reach::NeedsSudo(m),
        Err(engine::ConnectErr::Failed(m)) if configured || crate::agents::which(e.cli).is_some() => Reach::Failed(m),
        Err(engine::ConnectErr::HostKey { host, .. }) => Reach::Failed(format!("{} on {host}: connect once from the {} menu to trust its host key.", e.name, e.name)),
        Err(_) => Reach::Absent,
    }
}

/// The engine kept by the last scan.
pub fn kept(key: &str) -> Option<Arc<Host>> {
    hosts().lock().unwrap_or_else(|p| p.into_inner()).get(key).cloned()
}

/// The engine an item belongs to ("docker" / "podman").
pub fn engine_of(item: &Item) -> Option<&str> {
    item.id.strip_prefix("d:")?.split(':').next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(id: &str, tags: &[&str], size: u64) -> Image {
        Image { id: id.into(), tags: tags.iter().map(|t| t.to_string()).collect(), size, created: 0 }
    }

    #[test]
    fn cleaner_docker_plan() {
        let images = vec![img("sha256:aaa", &[], 10), img("sha256:bbb", &["nginx:1"], 50), img("sha256:ccc", &["pg:16"], 70), img("sha256:ddd", &[], 5)];
        let containers = vec![Container { image_id: "sha256:ccc".into(), ..Default::default() }, Container { image_id: "sha256:ddd".into(), ..Default::default() }];
        let p = plan("docker", &images, &containers, false);
        assert_eq!(p.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["d:docker:img:sha256:aaa"]);
        assert_eq!(p[0].kind, "dangling");
        let p = plan("docker", &images, &containers, true);
        assert_eq!(p.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["d:docker:img:sha256:bbb", "d:docker:img:sha256:aaa"]);
        assert_eq!(p[0].label, "nginx:1");
        assert_eq!(engine_of(&p[0]), Some("docker"));
        assert_eq!(build_cache_item("podman", 9).id, "d:podman:build");
    }

    /// Against scripts/test/fake_docker.py on a socket of its own (never a real engine): the scan sees the two
    /// dangling images and the build cache, deleting them frees what the engine says; a used image is refused.
    #[test]
    fn cleaner_docker_fake_engine() {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/test/fake_docker.py");
        if std::process::Command::new("python3").arg("-c").arg("pass").status().map(|s| !s.success()).unwrap_or(true) {
            eprintln!("python3 is missing: the fake engine test is skipped");
            return;
        }
        let dir = std::path::PathBuf::from(format!("/tmp/nxcl-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("e.sock");
        let mut child = std::process::Command::new("python3").arg("-I").arg(script).arg(&sock).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let result = std::panic::catch_unwind(|| {
            let h = engine::connect_unix(&engine::DOCKER, &sock.to_string_lossy()).expect("fake engine");
            let items = scan_host(&h, false).unwrap();
            let dangling: Vec<&Item> = items.iter().filter(|i| i.kind == "dangling").collect();
            assert_eq!(dangling.len(), 2);
            let mb = 1024 * 1024;
            let mut sizes: Vec<u64> = dangling.iter().map(|i| i.size / mb).collect();
            sizes.sort();
            assert_eq!(sizes, vec![31, 92]);
            let cache = items.iter().find(|i| i.kind == "build-cache").expect("build cache");
            assert_eq!(cache.size, 380 * mb);
            // with "unused": the tagged images no container uses come too, the used ones never
            assert!(scan_host(&h, true).unwrap().iter().all(|i| i.kind != "unused"), "every tagged image has a container");
            let migrate = h.containers().unwrap().into_iter().find(|c| c.name == "migrate-once").unwrap();
            h.remove_container(&migrate.id, false, false).unwrap();
            let all = scan_host(&h, true).unwrap();
            let node = all.iter().find(|i| i.label == "node:22-slim").expect("node is unused now");
            assert_eq!(node.kind, "unused");
            assert!(!all.iter().any(|i| i.label.contains("postgres:16")), "used by shop-db-1");
            assert_eq!(delete(&h, node).unwrap(), node.size);
            assert!(!h.images().unwrap().iter().any(|i| i.tags.iter().any(|t| t == "node:22-slim")));
            for i in &dangling {
                assert_eq!(delete(&h, i).unwrap(), i.size);
            }
            assert_eq!(delete(&h, cache).unwrap(), 380 * mb);
            let after = scan_host(&h, false).unwrap();
            assert!(after.iter().all(|i| i.kind != "dangling" && i.kind != "build-cache"), "{after:?}");
            // an image a container uses: the engine refuses it (no force)
            let used = h.images().unwrap().into_iter().find(|i| i.tags.iter().any(|t| t == "postgres:16")).unwrap();
            let fake = Item { id: format!("d:docker:img:{}", used.id), size: used.size, ..Default::default() };
            assert!(delete(&h, &fake).is_err());
        });
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = result {
            std::panic::resume_unwind(e);
        }
    }
}
