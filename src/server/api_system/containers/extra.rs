//! Live stats of the running containers and the Compose projects of a connected engine (the phone app's Docker and
//! Podman menus).
//!
//! - `GET  /api/<key>/<host>/stats`: one reading per running container (CPU %, memory, network, disk, processes).
//! - `GET  /api/<key>/<host>/compose`: the projects, from the containers' Compose labels.
//! - `POST /api/<key>/<host>/compose/<project>/<action>`: start, stop, restart and down through the engine's API
//!   (they work on every host, without the files); up and pull run `docker compose` / `podman compose` in a terminal
//!   session of their own (its output is seen live, a sudo or ssh password prompt can be answered), as the host is
//!   reached: the local CLI pointed at its socket, through sudo, or over ssh in the project's folder.
//! - `GET  /api/<key>/<host>/compose/<project>/logs?tail=`: the last lines of every container, merged by time.
use super::*;

/// Containers read at the same time (each reading waits about a second: the engine samples the CPU twice).
const STATS_AT_ONCE: usize = 12;
/// The most log lines asked for per container.
const MAX_TAIL: usize = 1000;

const PROJECT: [&str; 2] = ["com.docker.compose.project", "io.podman.compose.project"];
const WORKING_DIR: &str = "com.docker.compose.project.working_dir";
const CONFIG_FILES: &str = "com.docker.compose.project.config_files";
const SERVICE: &str = "com.docker.compose.service";

pub(super) fn routes(key: &'static str) -> Router {
    let p = |rest: &str| format!("/api/{key}{rest}");
    Router::new()
        .route(&p("/{host}/stats"), get(move |Path(id): Path<String>| stats(key, id)))
        .route(&p("/{host}/compose"), get(move |Path(id): Path<String>| projects(key, id)))
        .route(&p("/{host}/compose/{project}/logs"), get(move |Path((id, project)): Path<(String, String)>, q: Q| project_logs(key, id, project, q)))
        .route(&p("/{host}/compose/{project}/{action}"), post(move |Path((id, project, action)): Path<(String, String, String)>| project_action(key, id, project, action)))
}

// ---------- stats ----------

async fn stats(key: &'static str, id: String) -> Res {
    let list = on(key, id, |h| {
        let running: Vec<Container> = h.containers()?.into_iter().filter(|c| c.state == "running").collect();
        let mut out = Vec::new();
        for group in running.chunks(STATS_AT_ONCE) {
            let read: Vec<Value> = std::thread::scope(|s| {
                let jobs: Vec<_> = group.iter().map(|c| s.spawn(move || h.stats(&c.id).ok().map(|v| reading(&c.id, &v)))).collect();
                jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
            });
            out.extend(read);
        }
        Ok(out)
    })
    .await?;
    Ok(Json(json!(list)))
}

/// One `docker stats` line from the engine's reading: CPU % as the CLI shows it (100 % = one core), the memory in use
/// without the page cache (as the CLI), the bytes received / sent and read / written since the container started.
fn reading(id: &str, v: &Value) -> Value {
    let n = |x: &Value| x.as_f64().unwrap_or(0.0);
    let (cpu, pre) = (&v["cpu_stats"], &v["precpu_stats"]);
    let cpu_delta = n(&cpu["cpu_usage"]["total_usage"]) - n(&pre["cpu_usage"]["total_usage"]);
    let sys_delta = n(&cpu["system_cpu_usage"]) - n(&pre["system_cpu_usage"]);
    let cpus = cpu["online_cpus"]
        .as_f64()
        .filter(|c| *c > 0.0)
        .or_else(|| cpu["cpu_usage"]["percpu_usage"].as_array().map(|a| a.len() as f64))
        .filter(|c| *c > 0.0)
        .unwrap_or(1.0);
    let cpu_pct = if cpu_delta > 0.0 && sys_delta > 0.0 { cpu_delta / sys_delta * cpus * 100.0 } else { 0.0 };
    let m = &v["memory_stats"];
    // cgroup v2 names the cache inactive_file, v1 total_inactive_file
    let cache = m["stats"]["inactive_file"].as_f64().or_else(|| m["stats"]["total_inactive_file"].as_f64()).unwrap_or(0.0);
    let used = (n(&m["usage"]) - cache).max(0.0);
    let (mut rx, mut tx) = (0.0, 0.0);
    if let Some(nets) = v["networks"].as_object() {
        for x in nets.values() {
            rx += n(&x["rx_bytes"]);
            tx += n(&x["tx_bytes"]);
        }
    }
    let (mut rd, mut wr) = (0.0, 0.0);
    for e in v["blkio_stats"]["io_service_bytes_recursive"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        match e["op"].as_str().unwrap_or("").to_ascii_lowercase().as_str() {
            "read" => rd += n(&e["value"]),
            "write" => wr += n(&e["value"]),
            _ => {}
        }
    }
    json!({
        "id": id, "cpu": (cpu_pct * 10.0).round() / 10.0, "cpus": cpus, "mem": used as u64, "memLimit": n(&m["limit"]) as u64,
        "netRx": rx as u64, "netTx": tx as u64, "blockRead": rd as u64, "blockWrite": wr as u64,
        "pids": v["pids_stats"]["current"].as_u64().unwrap_or(0),
    })
}

// ---------- projects ----------

fn label<'a>(c: &'a Value, k: &str) -> &'a str {
    c["Labels"][k].as_str().unwrap_or("")
}

fn project_of(c: &Value) -> &str {
    PROJECT.iter().map(|k| label(c, k)).find(|p| !p.is_empty()).unwrap_or("")
}

fn name_of(c: &Value) -> String {
    c["Names"].as_array().and_then(|a| a.first()).and_then(Value::as_str).unwrap_or("").trim_start_matches('/').to_string()
}

/// The Compose projects of a `/containers/json?all=1` list, by name: their folder and files (from the labels of
/// their first container that has them), services and containers.
fn projects_of(list: &[Value]) -> Vec<Value> {
    let mut by: std::collections::BTreeMap<String, Vec<&Value>> = Default::default();
    for c in list {
        let p = project_of(c);
        if !p.is_empty() {
            by.entry(p.to_string()).or_default().push(c);
        }
    }
    by.into_iter()
        .map(|(name, cs)| {
            let dir = cs.iter().map(|c| label(c, WORKING_DIR)).find(|d| !d.is_empty()).unwrap_or("");
            let files: Vec<&str> = cs.iter().map(|c| label(c, CONFIG_FILES)).find(|f| !f.is_empty()).unwrap_or("").split(',').map(str::trim).filter(|f| !f.is_empty()).collect();
            let mut services: std::collections::BTreeMap<&str, Vec<Value>> = Default::default();
            for c in &cs {
                services.entry(label(c, SERVICE)).or_default().push(json!({
                    "id": c["Id"], "name": name_of(c), "state": c["State"], "status": c["Status"], "image": c["Image"],
                }));
            }
            let running = cs.iter().filter(|c| c["State"].as_str() == Some("running")).count();
            json!({
                "name": name, "workingDir": dir, "configFiles": files, "running": running, "total": cs.len(),
                "services": services.into_iter().map(|(s, c)| json!({ "name": s, "containers": c })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn all_containers(h: &Host) -> ER<Vec<Value>> {
    Ok(h.get("/containers/json?all=1")?.as_array().cloned().unwrap_or_default())
}

async fn projects(key: &'static str, id: String) -> Res {
    let list = on(key, id, |h| all_containers(h)).await?;
    Ok(Json(json!(projects_of(&list))))
}

/// The containers of a project (its Compose labels), with its folder and files.
fn project(h: &Host, name: &str) -> Result<(Vec<Value>, Value), Fail> {
    let list = all_containers(h)?;
    let mine: Vec<Value> = list.into_iter().filter(|c| project_of(c) == name).collect();
    let info = projects_of(&mine).into_iter().next().ok_or_else(|| Fail::not_found(format!("No containers of the Compose project {name}.")))?;
    Ok((mine, info))
}

/// `%`-encodes a query value.
fn enc(v: &str) -> String {
    v.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `docker compose down` without the files: stops and removes the containers, then the project's networks (its
/// volumes stay, as `down` without -v).
fn down(h: &Host, name: &str, cs: &[Value]) -> Result<Vec<String>, Fail> {
    let mut errors = Vec::new();
    for c in cs {
        let cid = c["Id"].as_str().unwrap_or("");
        if let Err(e) = h.remove_container(cid, true, false) {
            errors.push(format!("{}: {}", name_of(c), Fail::from(e).message()));
        }
    }
    // (the engine ANDs label filters: one request per label)
    for k in PROJECT {
        let f = enc(&json!({ "label": [format!("{k}={name}")] }).to_string());
        let nets = h.get(&format!("/networks?filters={f}")).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
        for n in nets {
            let net = n["Name"].as_str().unwrap_or("");
            if !net.is_empty() {
                if let Err(e) = h.remove_network(net) {
                    errors.push(format!("network {net}: {}", Fail::from(e).message()));
                }
            }
        }
    }
    Ok(errors)
}

async fn project_action(key: &'static str, id: String, name: String, action: String) -> Result<Response, Fail> {
    match action.as_str() {
        "start" | "stop" | "restart" | "down" => {
            let errors = on(key, id, move |h| {
                let (cs, _) = match project(h, &name) {
                    Ok(x) => x,
                    Err(e) => return Ok(Err(e)),
                };
                if action == "down" {
                    return Ok(down(h, &name, &cs));
                }
                let mut errors = Vec::new();
                for c in &cs {
                    let running = c["State"].as_str() == Some("running");
                    // (start skips the running ones, stop the stopped ones: the engine answers 304 for them)
                    if (action == "start" && running) || (action == "stop" && !running) {
                        continue;
                    }
                    if let Err(e) = h.container_action(c["Id"].as_str().unwrap_or(""), &action) {
                        errors.push(format!("{}: {}", name_of(c), Fail::from(e).message()));
                    }
                }
                Ok(Ok(errors))
            })
            .await??;
            if errors.is_empty() {
                Ok(no_content())
            } else {
                Err(Fail::conflict(errors.join("\n")))
            }
        }
        "up" | "pull" => compose_session(key, id, name, action).await,
        _ => Err(Fail::not_found("Unknown action.")),
    }
}

/// The CLI arguments of `compose <action>` for a project: its name, files and folder from the labels.
fn compose_args(name: &str, info: &Value, action: &str) -> Result<Vec<String>, Fail> {
    let dir = info["workingDir"].as_str().unwrap_or("");
    let files: Vec<String> = info["configFiles"].as_array().map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default();
    if dir.is_empty() || files.is_empty() {
        return Err(Fail::conflict(format!("The containers of {name} do not say where its compose files are: run `compose {action}` in its folder on that machine.")));
    }
    let mut a: Vec<String> = vec!["compose".into(), "-p".into(), name.into()];
    for f in files {
        a.push("-f".into());
        a.push(f);
    }
    a.push("--project-directory".into());
    a.push(dir.into());
    match action {
        "up" => a.extend(["up".into(), "-d".into()]),
        _ => a.push(action.into()),
    }
    Ok(a)
}

/// Runs `compose up -d` / `compose pull` in a terminal session (listed with the container terminals).
async fn compose_session(key: &'static str, id: String, name: String, action: String) -> Result<Response, Fail> {
    let h = host(key, &id)?;
    let (h2, n2, a2) = (h.clone(), name.clone(), action.clone());
    let (cmd, dir, term) = blocking(move || {
        let (_, info) = project(&h2, &n2)?;
        let cmd = compose_args(&n2, &info, &a2)?;
        let dir = info["workingDir"].as_str().unwrap_or("").to_string();
        let term = spawn_cli(&h2, cmd.clone(), &dir)?;
        Ok((cmd, dir, term))
    })
    .await?;
    let s = Sess {
        id: crate::agents::uuid(),
        kind: Kind::Exec,
        host_id: id,
        container_id: String::new(),
        container_name: format!("compose: {name}"),
        command: format!("compose {}", if action == "up" { "up -d" } else { &action }),
        user: String::new(),
        cmd,
        cwd: dir,
        term,
        log_state: Arc::new(AtomicU8::new(0)),
        log_cancel: Arc::new(Mutex::new(None)),
        started_at: now_ms(),
        gen: Arc::new(Notify::new()),
    };
    let v = session_json(&s);
    reg(key).lock().sessions.push(s);
    Ok(created(v))
}

/// A CLI command (the arguments after docker / podman) in a terminal, as the host is reached. Locally it runs in
/// `dir` when that folder is on this machine.
pub(super) fn spawn_cli(h: &Host, cmd: Vec<String>, dir: &str) -> Result<Arc<Session>, Fail> {
    let (program, args, env) = h.cli_terminal(cmd, Some(dir));
    if crate::agents::which(&program).is_none() {
        return Err(Fail::bad(format!("{program} is not installed on this machine: it is needed to run compose.")));
    }
    let local_dir = matches!(h.reach, engine::Reach::Unix(_) | engine::Reach::Sudo(_) | engine::Reach::Tcp(..)) && !dir.is_empty() && std::path::Path::new(dir).is_dir();
    let cwd = if local_dir { dir.to_string() } else { home() };
    let term = Session::spawn(Launch { program, args, cwd, env, banner: String::new() }, 120, 32).map_err(Fail::bad)?;
    type_ssh_password(h, &term);
    Ok(term)
}

// ---------- logs ----------

/// Splits a non-follow log body: the engine's 8-byte frames unless the container has a TTY.
fn log_text(body: &[u8], multiplexed: bool) -> String {
    if !multiplexed {
        return String::from_utf8_lossy(body).into_owned();
    }
    let mut out = Vec::new();
    let mut r = body;
    while let Ok(Some((_, data))) = crate::views::docker::containers::http::read_frame(&mut r) {
        out.extend_from_slice(&data);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Lines `(timestamp, service, text)` merged by time (the engine's RFC 3339 times, all UTC, sort as text).
fn merge_logs(mut parts: Vec<(String, String)>) -> String {
    let mut lines: Vec<(String, String, String)> = Vec::new();
    for (svc, text) in parts.drain(..) {
        for l in text.lines() {
            let (ts, rest) = l.split_once(' ').unwrap_or(("", l));
            lines.push((ts.to_string(), svc.clone(), rest.trim_end_matches('\r').to_string()));
        }
    }
    lines.sort_by(|a, b| a.0.cmp(&b.0));
    let width = lines.iter().map(|l| l.1.chars().count()).max().unwrap_or(0);
    lines.into_iter().map(|(_, s, t)| format!("{s:<width$} | {t}")).collect::<Vec<_>>().join("\n")
}

async fn project_logs(key: &'static str, id: String, name: String, q: Q) -> Res {
    let tail = q.get("tail").and_then(|t| t.parse::<usize>().ok()).unwrap_or(200).clamp(1, MAX_TAIL);
    let text = on(key, id, move |h| {
        let (cs, _) = match project(h, &name) {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let mut parts = Vec::new();
        for c in &cs {
            let cid = c["Id"].as_str().unwrap_or("");
            let svc = Some(label(c, SERVICE)).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| name_of(c));
            let res = h.request("GET", &format!("/containers/{}/logs?stdout=1&stderr=1&timestamps=1&tail={tail}", engine::check_ref(cid, "Container")?), crate::views::docker::containers::http::Body::Empty, 30, false)?;
            let ct = res.header("Content-Type").unwrap_or("").to_string();
            let multiplexed = !ct.contains("raw-stream") || ct.contains("multiplexed");
            let body = res.bytes(8 << 20)?;
            parts.push((svc, log_text(&body, multiplexed)));
        }
        Ok(Ok(merge_logs(parts)))
    })
    .await??;
    Ok(Json(json!({ "text": text })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_as_docker_stats_shows_it() {
        let v = json!({
            "cpu_stats": { "cpu_usage": { "total_usage": 2_000_000_000u64 }, "system_cpu_usage": 20_000_000_000u64, "online_cpus": 4 },
            "precpu_stats": { "cpu_usage": { "total_usage": 1_000_000_000u64 }, "system_cpu_usage": 10_000_000_000u64 },
            "memory_stats": { "usage": 300, "limit": 1000, "stats": { "inactive_file": 100 } },
            "networks": { "eth0": { "rx_bytes": 10, "tx_bytes": 20 }, "eth1": { "rx_bytes": 1, "tx_bytes": 2 } },
            "blkio_stats": { "io_service_bytes_recursive": [{ "op": "Read", "value": 7 }, { "op": "write", "value": 9 }, { "op": "total", "value": 16 }] },
            "pids_stats": { "current": 5 },
        });
        let r = reading("abc", &v);
        assert_eq!(r["cpu"], json!(40.0));
        assert_eq!(r["mem"], json!(200));
        assert_eq!(r["memLimit"], json!(1000));
        assert_eq!((r["netRx"].as_u64(), r["netTx"].as_u64()), (Some(11), Some(22)));
        assert_eq!((r["blockRead"].as_u64(), r["blockWrite"].as_u64()), (Some(7), Some(9)));
        assert_eq!(r["pids"], json!(5));
        // a first reading (no earlier sample) is 0 %, not a division by zero
        assert_eq!(reading("x", &json!({}))["cpu"], json!(0.0));
    }

    #[test]
    fn projects_come_from_the_compose_labels() {
        let c = |id: &str, name: &str, svc: &str, state: &str, project: &str| {
            json!({ "Id": id, "Names": [format!("/{name}")], "State": state, "Status": "", "Image": "img",
                "Labels": { "com.docker.compose.project": project, "com.docker.compose.service": svc,
                    "com.docker.compose.project.working_dir": "/srv/app", "com.docker.compose.project.config_files": "/srv/app/compose.yml, /srv/app/compose.prod.yml" } })
        };
        let list = vec![c("1", "app-web-1", "web", "running", "app"), c("2", "app-db-1", "db", "exited", "app"), c("3", "lone", "", "running", ""), c("4", "b-x-1", "x", "running", "b")];
        let p = projects_of(&list);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0]["name"], "app");
        assert_eq!((p[0]["running"].as_u64(), p[0]["total"].as_u64()), (Some(1), Some(2)));
        assert_eq!(p[0]["configFiles"], json!(["/srv/app/compose.yml", "/srv/app/compose.prod.yml"]));
        assert_eq!(p[0]["services"][0]["name"], "db");
        let a = compose_args("app", &p[0], "up").ok().unwrap();
        assert_eq!(a.join(" "), "compose -p app -f /srv/app/compose.yml -f /srv/app/compose.prod.yml --project-directory /srv/app up -d");
        assert!(compose_args("app", &json!({ "workingDir": "", "configFiles": [] }), "pull").is_err());
    }

    #[test]
    fn logs_of_a_project_are_merged_by_time() {
        let mut framed = Vec::new();
        for (stream, text) in [(1u8, "2026-01-01T00:00:01Z up\n"), (2, "2026-01-01T00:00:03Z oops\n")] {
            framed.extend_from_slice(&[stream, 0, 0, 0]);
            framed.extend_from_slice(&(text.len() as u32).to_be_bytes());
            framed.extend_from_slice(text.as_bytes());
        }
        let web = log_text(&framed, true);
        let db = log_text(b"2026-01-01T00:00:02Z ready\n", false);
        assert_eq!(merge_logs(vec![("web".into(), web), ("db".into(), db)]), "web | up\ndb  | ready\nweb | oops");
    }
}
