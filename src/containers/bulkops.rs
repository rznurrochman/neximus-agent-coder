//! The bulk actions of the Docker and Podman menus (src/views/bulk.rs is the shared component): the lists
//! `<key>.c` (containers), `.i` (images), `.v` (volumes), `.n` (networks) and `.p` (System prune, its ids being
//! the kinds of things it prunes). Each id is acted on with the same engine call as its row's own button.
use super::engine::{self, Host, Pruned};
use super::http::R;
use super::menu::{self, format_bytes, short_id, volume_label, with};
use crate::views::bulk::{self, on, Action, List, Opts, Worker};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// The bulk key of a tab of a menu: "docker.c".
pub fn lkey(key: &str, tab: char) -> String {
    format!("{key}.{tab}")
}

/// The worker of a run: the connection is taken on the UI thread, each id runs `f` in the run's thread.
fn worker(key: &'static str, f: impl Fn(&Host, &str, &Opts) -> R<String> + Send + 'static) -> Result<Worker, String> {
    let host = with(key, |m| m.host()).flatten().ok_or_else(|| format!("Not connected to {}. Click Connect first.", engine::engine(key).name))?;
    Ok(Box::new(move |id: &str, o: &Opts| f(&host, id, o).map_err(|e| e.message)))
}

fn live(state: &str) -> bool {
    matches!(state, "running" | "paused" | "restarting")
}

fn names(list: &[String]) -> String {
    let mut s = list.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > 3 {
        s.push_str(&format!(" +{}", list.len() - 3));
    }
    s
}

fn after(key: &'static str, usage: bool) -> impl Fn(&bulk::Summary) + 'static {
    move |_| {
        menu::refresh(key);
        if usage {
            menu::load_usage(key, true);
        }
    }
}

/// Registers the lists of one menu (once, when it is built).
pub fn register(key: &'static str) {
    let cont = move |id: &str| with(key, |m| m.find_container(id).cloned()).flatten();
    // ----- containers -----
    let start = Action::new("start", "Start")
        .verb("Starting")
        .applies(move |id, _| match cont(id) {
            None => Err("gone".into()),
            Some(c) if c.state == "running" => Err("already running".into()),
            Some(c) if c.state == "paused" => Err("paused: use Unpause".into()),
            _ => Ok(()),
        })
        .run(move |_| worker(key, |h, id, _| h.container_action(id, "start").map(|_| String::new())));
    let stop = Action::new("stop", "Stop")
        .verb("Stopping")
        .applies(move |id, _| match cont(id) {
            Some(c) if live(&c.state) => Ok(()),
            Some(_) => Err("not running".into()),
            None => Err("gone".into()),
        })
        .run(move |_| worker(key, |h, id, _| h.container_action(id, "stop").map(|_| String::new())));
    let restart = Action::new("restart", "Restart")
        .verb("Restarting")
        .applies(move |id, _| match cont(id) {
            Some(c) if c.state == "paused" => Err("paused: use Unpause".into()),
            Some(_) => Ok(()),
            None => Err("gone".into()),
        })
        .run(move |_| worker(key, |h, id, _| h.container_action(id, "restart").map(|_| String::new())));
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Deleted containers cannot be brought back; their images and named volumes stay.")
        .option("force", "Force: stop running containers first (-f)", false, "Without it, running containers are skipped")
        .option("volumes", "Also delete their anonymous volumes (-v)", false, "Named volumes always stay")
        .applies(move |id, o| match cont(id) {
            None => Err("gone".into()),
            Some(c) if live(&c.state) && !on(o, "force") => Err("running: tick Force to stop and delete it".into()),
            _ => Ok(()),
        })
        .warn(move |id, o| cont(id).filter(|c| live(&c.state) && on(o, "force")).map(|_| "running: it is stopped first".to_string()))
        .detail(move |id, _| cont(id).map(|c| c.image))
        .notes(move |ids, _| {
            let mut out = Vec::new();
            let projects: std::collections::BTreeSet<String> = ids.iter().filter_map(|i| cont(i)).map(|c| c.project).filter(|p| !p.is_empty()).collect();
            if !projects.is_empty() {
                out.push(format!("Part of compose project{} {}: compose up makes them again.", if projects.len() > 1 { "s" } else { "" }, projects.into_iter().collect::<Vec<_>>().join(", ")));
            }
            out
        })
        .run(move |o| {
            let (force, volumes) = (on(o, "force"), on(o, "volumes"));
            worker(key, move |h, id, _| h.remove_container(id, force, volumes).map(|_| String::new()))
        });
    bulk::register(&lkey(key, 'c'), List::new("container", "containers").action(start).action(stop).action(restart).action(delete).redraw(move || menu::render_containers(key)).done(after(key, true)));

    // ----- images -----
    let image = move |id: &str| with(key, |m| m.images.iter().find(|i| i.id == id).cloned()).flatten();
    let users = move |id: &str| with(key, |m| m.containers.iter().filter(|c| c.image_id == id).map(|c| (c.name.clone(), live(&c.state))).collect::<Vec<_>>()).unwrap_or_default();
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Deleted images can be pulled again.")
        .option("force", "Force: also images used by stopped containers or with several tags", false, "docker rmi -f")
        .applies(move |id, _| {
            if image(id).is_none() {
                return Err("gone".into());
            }
            let running: Vec<String> = users(id).into_iter().filter(|u| u.1).map(|u| u.0).collect();
            if running.is_empty() {
                Ok(())
            } else {
                Err(format!("used by running {}", names(&running)))
            }
        })
        .warn(move |id, o| {
            let mut w = Vec::new();
            let stopped: Vec<String> = users(id).into_iter().map(|u| u.0).collect();
            if !stopped.is_empty() {
                w.push(format!("used by stopped {}{}", names(&stopped), if on(o, "force") { "" } else { ": needs Force" }));
            }
            if let Some(i) = image(id).filter(|i| i.tags.len() > 1) {
                w.push(format!("{} tags ({}){}", i.tags.len(), names(&i.tags), if on(o, "force") { "" } else { ": needs Force" }));
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(move |id, _| image(id).map(|i| format_bytes(i.size)))
        .run(move |o| {
            let force = on(o, "force");
            worker(key, move |h, id, _| h.remove_image(id, force).map(|_| String::new()))
        });
    // "Delete unused": every image no container uses, or only the untagged ones; they are unused, so forced
    let unused = Action::new("delete-unused", "Delete unused")
        .danger()
        .hidden()
        .verb("Deleting")
        .subtitle("Images no container uses (as docker image prune -a). They can be pulled again.")
        .option("dangling", "Only dangling (untagged) images", false, "As docker image prune without -a")
        .applies(move |id, o| match image(id) {
            None => Err(String::new()),
            Some(_) if !users(id).is_empty() => Err(String::new()),
            Some(i) if on(o, "dangling") && !i.tags.is_empty() => Err(String::new()),
            _ => Ok(()),
        })
        .detail(move |id, _| image(id).map(|i| format_bytes(i.size)))
        .run(move |_| worker(key, |h, id, _| h.remove_image(id, true).map(|_| String::new())));
    bulk::register(&lkey(key, 'i'), List::new("image", "images").action(delete).action(unused).redraw(move || menu::render_images(key)).done(after(key, true)));

    // ----- volumes -----
    let vusers = move |name: &str| with(key, |m| m.volume_users().remove(name).unwrap_or_default().into_iter().map(|u| u.0.name).collect::<Vec<_>>()).unwrap_or_default();
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The data in them is gone for good.")
        .applies(move |name, _| {
            if with(key, |m| m.find_volume(name).is_none()).unwrap_or(true) {
                return Err("gone".into());
            }
            let mut u = vusers(name);
            u.dedup();
            if u.is_empty() {
                Ok(())
            } else {
                Err(format!("in use by {}: delete the container first", names(&u)))
            }
        })
        .detail(move |name, _| with(key, |m| m.usage.data.as_ref().and_then(|d| d.volume_sizes.get(name).copied())).flatten().filter(|s| *s >= 0).map(|s| format_bytes(s as u64)))
        .run(move |_| worker(key, |h, name, _| h.remove_volume(name, false).map(|_| String::new())));
    bulk::register(&lkey(key, 'v'), List::new("volume", "volumes").action(delete).redraw(move || menu::render_volumes(key)).done(after(key, true)));

    // ----- networks -----
    let net = move |id: &str| with(key, |m| m.networks.iter().find(|n| n.id == id).cloned()).flatten();
    let attached = move |name: &str| with(key, |m| m.containers.iter().filter(|c| c.networks.iter().any(|n| n == name)).map(|c| (c.name.clone(), live(&c.state))).collect::<Vec<_>>()).unwrap_or_default();
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .applies(move |id, _| match net(id) {
            None => Err("gone".into()),
            Some(n) if n.builtin => Err("built-in network: never deleted".into()),
            Some(n) => {
                let running: Vec<String> = attached(&n.name).into_iter().filter(|a| a.1).map(|a| a.0).collect();
                if running.is_empty() {
                    Ok(())
                } else {
                    Err(format!("used by running {}", names(&running)))
                }
            }
        })
        .warn(move |id, _| {
            let n = net(id)?;
            let stopped: Vec<String> = attached(&n.name).into_iter().map(|a| a.0).collect();
            (!stopped.is_empty()).then(|| format!("attached to stopped {}: it will not start without it", names(&stopped)))
        })
        .detail(move |id, _| net(id).map(|n| n.driver))
        .run(move |_| worker(key, |h, id, _| h.remove_network(id).map(|_| String::new())));
    bulk::register(&lkey(key, 'n'), List::new("network", "networks").action(delete).redraw(move || menu::render_networks(key)).done(after(key, false)));
}

/// The ids of a tab with their labels, all of them (also those the filter hides).
fn rows_of(key: &'static str, tab: char) -> Vec<String> {
    with(key, |m| match tab {
        'c' => m.containers.iter().map(|c| c.id.clone()).collect(),
        'i' => m.images.iter().map(|i| i.id.clone()).collect(),
        'v' => m.volumes.iter().map(|v| v.name.clone()).collect(),
        _ => m.networks.iter().map(|n| n.id.clone()).collect(),
    })
    .unwrap_or_default()
}

fn connected(key: &'static str) -> bool {
    let ok = with(key, |m| m.connected()).unwrap_or(false);
    if !ok {
        menu::toast_error(&format!("Not connected to {}. Click Connect first.", engine::engine(key).name));
    }
    ok
}

/// "Delete unused" of a tab: stopped containers, images no container uses, unused volumes, unused networks.
pub fn unused(key: &'static str, tab: char) {
    if !connected(key) {
        return;
    }
    let ids: Vec<String> = with(key, |m| {
        let users = m.volume_users();
        match tab {
            'c' => m.containers.iter().filter(|c| !live(&c.state)).map(|c| c.id.clone()).collect(),
            'i' => m.images.iter().filter(|i| !m.containers.iter().any(|c| c.image_id == i.id)).map(|i| i.id.clone()).collect(),
            'v' => m.volumes.iter().filter(|v| !users.contains_key(&v.name)).map(|v| v.name.clone()).collect(),
            _ => m.networks.iter().filter(|n| !n.builtin && !m.containers.iter().any(|c| c.networks.contains(&n.name))).map(|n| n.id.clone()).collect(),
        }
    })
    .unwrap_or_default();
    if ids.is_empty() {
        let what = match tab {
            'c' => "No stopped containers.",
            'i' => "Every image is used by a container.",
            'v' => "Every volume is used by a container.",
            _ => "Every network is built in or in use.",
        };
        return menu::toast(what);
    }
    bulk::open(&lkey(key, tab), if tab == 'i' { "delete-unused" } else { "delete" }, ids, None);
}

/// "Delete all" of a tab, confirmed by typing the engine's command name.
pub fn all(key: &'static str, tab: char) {
    if !connected(key) {
        return;
    }
    let ids = rows_of(key, tab);
    if ids.is_empty() {
        return menu::toast("Nothing to delete.");
    }
    bulk::open(&lkey(key, tab), "delete", ids, Some(engine::engine(key).cli));
}

/// A row's own Delete: the same dialog for one id (a running container has Force ticked, as the old button did).
pub fn delete_one(key: &'static str, tab: char, id: &str) {
    let force = tab == 'c' && with(key, |m| m.find_container(id).map(|c| live(&c.state))).flatten().unwrap_or(false);
    bulk::open_with(&lkey(key, tab), "delete", vec![id.to_string()], None, &[("force", force)]);
}

// ----- System prune -----

/// The kinds System prune frees, in the order they run (containers first: their images and volumes become unused).
pub const PRUNE: [(&str, &str); 5] = [("containers", "Stopped containers"), ("images", "Unused images"), ("volumes", "Unused volumes"), ("networks", "Unused networks"), ("build-cache", "Build cache")];

fn prune_one(h: &Host, what: &str, o: &Opts) -> R<Pruned> {
    match what {
        "containers" => h.prune_containers(),
        "images" => h.prune_images(on(o, "images-all")),
        "volumes" => h.prune_volumes(),
        "networks" => h.prune_networks(),
        "build-cache" => h.prune_build_cache(),
        _ => super::http::fail(404, "Unknown kind."),
    }
}

/// What a prune frees, as the summary says it.
pub fn pruned_text(what: &str, p: &Pruned) -> String {
    if what == "networks" {
        format!("{} deleted", p.count)
    } else {
        format!("{} deleted, {} freed", p.count, format_bytes(p.space))
    }
}

/// "System prune": measures first (`system df`), then the dialog shows what each kind would free.
pub fn prune(key: &'static str) {
    if !connected(key) {
        return;
    }
    let fresh = with(key, |m| m.usage.host == m.host_id && m.usage.data.is_some() && m.usage.at.is_some_and(|t| t.elapsed().as_secs() < 30)).unwrap_or(false);
    if fresh {
        open_prune(key);
        return;
    }
    menu::toast("Measuring disk usage…");
    menu::load_usage_then(key, move || open_prune(key));
}

fn open_prune(key: &'static str) {
    let Some((d, no_cache, counts)) = with(key, |m| {
        let users = m.volume_users();
        let counts = (
            m.containers.iter().filter(|c| !live(&c.state)).count(),
            m.images.iter().filter(|i| !m.containers.iter().any(|c| c.image_id == i.id)).count(),
            m.images.iter().filter(|i| i.tags.is_empty() && !m.containers.iter().any(|c| c.image_id == i.id)).count(),
            m.volumes.iter().filter(|v| !users.contains_key(&v.name)).count(),
            m.networks.iter().filter(|n| !n.builtin && !m.containers.iter().any(|c| c.networks.contains(&n.name))).count(),
        );
        (m.usage.data.clone(), m.host().map(|h| h.no_build_cache.load(Ordering::Relaxed)).unwrap_or(true), counts)
    }) else {
        return;
    };
    let d = d.unwrap_or_default();
    let cache = d.has_build_cache && !no_cache;
    let kinds: Vec<(&str, &str)> = PRUNE.iter().copied().filter(|k| k.0 != "build-cache" || cache).collect();
    let total = Arc::new(AtomicU64::new(0));
    let t2 = total.clone();
    let du = d.clone();
    let mut a = Action::new("prune", "Prune")
        .hidden()
        .verb("Pruning")
        .subtitle("Frees disk space. What is deleted cannot be brought back (images can be pulled again).")
        .applies(|what, o| if on(o, what) { Ok(()) } else { Err(String::new()) })
        .detail(move |what, o| {
            let (n, size) = match what {
                "containers" => (counts.0, du.containers.reclaimable),
                "images" if on(o, "images-all") => (counts.1, du.images.reclaimable),
                "images" => (counts.2, du.dangling),
                "volumes" => (counts.3, du.volumes.reclaimable),
                "networks" => return Some(format!("{} to delete", counts.4)),
                _ => return Some(format!("{} reclaimable", format_bytes(du.build_cache.reclaimable))),
            };
            Some(format!("{n} · about {}", format_bytes(size)))
        })
        .warn(|what, _| (what == "volumes").then(|| "the data in unused volumes is gone for good".to_string()))
        .run(move |_| {
            let t = t2.clone();
            worker(key, move |h, what, o| {
                let p = prune_one(h, what, o)?;
                t.fetch_add(p.space, Ordering::Relaxed);
                Ok(pruned_text(what, &p))
            })
        });
    for (k, label) in &kinds {
        // as `docker system prune`: volumes only when asked for
        a = a.option(k, label, *k != "volumes", "");
    }
    a = a.option("images-all", "Images: every unused one, not only dangling (-a)", false, "");
    let done_total = total.clone();
    bulk::register(
        &lkey(key, 'p'),
        List::new("kind", "kinds").action(a).done(move |s| {
            if s.ok() > 0 {
                menu::toast(&format!("System prune freed {} in all", format_bytes(done_total.swap(0, Ordering::Relaxed))));
            }
            menu::refresh(key);
            menu::load_usage(key, true);
        }),
    );
    let ids: Vec<String> = kinds.iter().map(|k| k.0.to_string()).collect();
    bulk::update(&lkey(key, 'p'), kinds.iter().map(|k| (k.0.to_string(), k.1.to_string())).collect(), ids.clone());
    bulk::open(&lkey(key, 'p'), "prune", ids, None);
}

/// Labels of the rows of a tab (for the dialogs): a container's name, an image's first tag, a volume's label, a
/// network's name.
pub fn label_rows(key: &'static str, tab: char) -> Vec<(String, String)> {
    with(key, |m| match tab {
        'c' => m.containers.iter().map(|c| (c.id.clone(), c.name.clone())).collect(),
        'i' => m.images.iter().map(|i| (i.id.clone(), i.tags.first().cloned().unwrap_or_else(|| format!("{} (untagged)", short_id(&i.id))))).collect(),
        'v' => m.volumes.iter().map(|v| (v.name.clone(), volume_label(v))).collect(),
        _ => m.networks.iter().map(|n| (n.id.clone(), n.name.clone())).collect(),
    })
    .unwrap_or_default()
}
