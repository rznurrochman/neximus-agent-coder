//! The Sites menu (legacy/server/sites.js: static and PHP sites with releases) and the Proxy menu
//! (legacy/server/proxy.js: native nginx or Nginx Proxy Manager), both on the nginx of the machine picked in the bar,
//! done by crate::views::firewall::netops (sites, proxy, nginx). Long work (installs, deploys, certificates) runs
//! as jobs the page polls at /api/sites/jobs/:id and /api/proxy/jobs/:id.
use super::linux::netops_ready;
use super::{blocking, body_of, no_store, ui, Fail, Res};
use crate::views::firewall::netops::json::J;
use crate::views::firewall::netops::nginx::{self as ng, Cert};
use crate::views::firewall::netops::proxy::{self as px, Job};
use crate::views::firewall::netops::sites as sx;
use axum::body::Body;
use axum::extract::{Path, Query};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

type Q = Query<HashMap<String, String>>;

pub fn routes() -> Router {
    Router::new()
        // ----- Sites -----
        .route("/api/linux/{host}/sites", get(sites_overview).post(site_create))
        .route("/api/linux/{host}/sites/list", get(sites_list))
        .route("/api/linux/{host}/sites/setup", post(sites_setup))
        .route("/api/linux/{host}/sites/install/{what}", post(sites_install))
        .route("/api/sites/jobs/{job}", get(job))
        .route("/api/linux/{host}/sites/{site}", put(site_save).delete(site_remove))
        .route("/api/linux/{host}/sites/{site}/enabled", post(site_enabled))
        .route("/api/linux/{host}/sites/{site}/maintenance", post(site_maintenance))
        .route("/api/linux/{host}/sites/{site}/deploy", post(site_deploy))
        .route("/api/linux/{host}/sites/{site}/upload", post(site_upload))
        .route("/api/linux/{host}/sites/{site}/rollback", post(site_rollback))
        .route("/api/linux/{host}/sites/{site}/deploy-key", post(site_deploy_key))
        .route("/api/linux/{host}/sites/{site}/database", post(site_database))
        .route("/api/linux/{host}/sites/{site}/database/reveal", post(site_db_reveal))
        .route("/api/linux/{host}/sites/{site}/database/sql", post(site_db_sql))
        .route("/api/linux/{host}/sites/{site}/log", get(site_log))
        // ----- Proxy -----
        .route("/api/linux/{host}/proxy", get(proxy_overview))
        .route("/api/linux/{host}/proxy/settings", put(proxy_settings))
        .route("/api/linux/{host}/proxy/detect", get(proxy_detect))
        .route("/api/linux/{host}/proxy/raw/check", post(raw_check))
        .route("/api/linux/{host}/proxy/npm/connect", post(npm_connect))
        .route("/api/linux/{host}/proxy/tunnel", get(tunnel_status))
        .route("/api/linux/{host}/proxy/tunnel/setup", post(tunnel_setup))
        .route("/api/linux/{host}/proxy/tunnel/token", put(tunnel_token))
        .route("/api/cloudflare/zones", get(cloudflare_zones))
        .route("/api/linux/{host}/proxy/items", get(proxy_items))
        .route("/api/linux/{host}/proxy/bulk", post(proxy_bulk))
        .route("/api/linux/{host}/proxy/setup", post(proxy_setup))
        .route("/api/linux/{host}/proxy/streams", post(proxy_streams))
        .route("/api/linux/{host}/proxy/install/{what}", post(proxy_install))
        .route("/api/linux/{host}/proxy/npm/deploy", post(npm_deploy))
        .route("/api/linux/{host}/proxy/npm/login", post(npm_login))
        .route("/api/linux/{host}/proxy/log", get(proxy_log))
        .route("/api/linux/{host}/proxy/certificates", post(cert_create))
        .route("/api/linux/{host}/proxy/certificates/{cert}/renew", post(cert_renew))
        .route("/api/linux/{host}/proxy/certificates/{cert}", axum::routing::delete(cert_delete))
        .route("/api/proxy/jobs/{job}", get(job))
        .route("/api/linux/{host}/proxy/{kind}", post(item_create))
        .route("/api/linux/{host}/proxy/{kind}/{item}", put(item_save).delete(item_remove))
        .route("/api/linux/{host}/proxy/{kind}/{item}/enabled", post(item_enabled))
}

// ---------- helpers ----------

/// Runs `f` on the machine's netops connection, off the async threads.
async fn on<T: Send + 'static>(id: String, f: impl FnOnce(&str) -> crate::views::firewall::netops::R<T> + Send + 'static) -> Res<T> {
    netops_ready(&id).await?;
    blocking(move || Ok(f(&id)?)).await
}

/// netops JSON (key order kept) to serde JSON and back.
fn val(j: &J) -> Value {
    serde_json::from_str(&j.stringify()).unwrap_or(Value::Null)
}

fn jv(v: &Value) -> J {
    J::parse(&v.to_string()).unwrap_or_else(J::obj)
}

fn ok(message: impl Into<String>) -> Json<Value> {
    Json(json!({ "ok": true, "message": message.into() }))
}

fn job_json(j: &Job) -> Value {
    let mut v = json!({
        "id": j.id, "host": j.host, "title": j.title, "command": j.command, "state": j.state, "output": j.output,
        "error": j.error, "startedAt": j.started_at, "endedAt": j.ended_at, "needsSudo": j.needs_sudo,
    });
    v["result"] = if j.result.is_empty() { Value::Null } else { json!({ "release": j.result }) };
    v
}

fn started(j: &Job) -> Json<Value> {
    Json(json!({ "job": job_json(j) }))
}

/// A job of either menu (they share the job list).
async fn job(Path(id): Path<String>) -> Result<Response, Fail> {
    let j = px::job(&id).ok_or_else(|| Fail::not_found("This job is gone."))?;
    Ok(no_store(job_json(&j)))
}

fn cert_json(c: &Cert) -> Value {
    json!({ "id": c.id, "provider": c.provider, "name": c.name, "domains": c.domains, "expires": c.expires, "managed": c.managed, "dns": c.dns })
}

/// The nginx part of an overview (legacy NginxEngine.overview).
fn server_json(o: &ng::Overview) -> Value {
    let stream_module = match o.stream_module.as_str() {
        "builtin" => json!(true),
        "dynamic" => json!("dynamic"),
        _ => json!(false),
    };
    let installs: serde_json::Map<String, Value> = ["nginx", "certbot", "cloudflare", "docker"].iter().map(|w| (w.to_string(), json!(o.install(w)))).collect();
    json!({
        "pkg": o.pkg,
        "nginx": {
            "installed": o.installed, "version": o.version, "running": o.running, "conf": o.conf, "includeDir": o.include_dir,
            "includeFile": o.include_file, "ready": o.ready, "http2On": o.http2_on, "ipv6": o.ipv6, "streamModule": stream_module,
            "streamsEnabled": o.streams_enabled, "otherStreamBlock": o.other_stream_block,
        },
        "certbot": { "installed": o.certbot, "version": o.certbot_version, "cloudflare": o.cloudflare, "renew": o.renew },
        "docker": { "installed": o.docker, "npm": o.npm, "npmPorts": o.npm_ports },
        "ports": o.ports,
        "installs": installs,
    })
}

fn fresh(q: &Q) -> bool {
    q.get("fresh").is_some_and(|f| !f.is_empty() && f != "0")
}

fn lines_of(q: &Q) -> u32 {
    q.get("lines").and_then(|l| l.parse::<u32>().ok()).unwrap_or(200)
}

// ---------- Sites ----------

async fn sites_overview(Path(id): Path<String>, q: Q) -> Result<Response, Fail> {
    let fresh = fresh(&q);
    let o = on(id, move |h| sx::overview(h, fresh)).await?;
    let p = &o.php;
    let php = json!({
        "distro": p.distro,
        "fpm": p.fpm.iter().map(|f| json!({ "version": f.version, "bin": f.bin, "poolDir": f.pool_dir, "service": f.service, "cli": f.cli })).collect::<Vec<_>>(),
        "nginxUser": p.nginx_user, "brotli": p.brotli, "composer": p.composer, "git": p.git, "unzip": p.unzip,
        "db": { "installed": p.db_installed, "version": p.db_version, "rootAccess": p.db_root },
    });
    let presets: serde_json::Map<String, Value> = sx::PRESETS.iter().map(|p| (p.key.to_string(), json!({ "label": p.label, "php": p.php, "webroot": p.webroot, "shared": p.shared }))).collect();
    let php_installs: serde_json::Map<String, Value> = o.php_installs.iter().map(|(v, c)| (v.clone(), json!(c))).collect();
    Ok(no_store(json!({
        "server": server_json(&o.server), "php": php, "presets": presets, "versions": sx::PHP_VERSIONS,
        "installs": { "php": php_installs, "composer": sx::COMPOSER_INSTALL, "db": o.db_install },
    })))
}

async fn sites_list(Path(id): Path<String>) -> Result<Response, Fail> {
    let (list, others, meta) = on(id, |h| {
        let list = sx::list(h)?;
        let all = ng::items(h)?;
        let others: Vec<Value> = all.iter().filter(|i| i.get("kind").as_str() != "site" && matches!(i.get("domains"), J::Arr(_))).map(|i| json!({ "kind": i.get("kind").text(), "id": i.get("id").text(), "domains": i.get("domains").strs() })).collect();
        let meta: Vec<(bool, bool)> = list.sites.iter().map(|(s, _)| (sx::has_db_password(h, &s.get("id").text()), sx::is_deploying(h, &s.get("id").text()))).collect();
        Ok((list, others, meta))
    })
    .await?;
    let sites: Vec<Value> = list
        .sites
        .iter()
        .zip(meta)
        .map(|((s, rt), (has_pw, deploying))| {
            let mut v = val(s);
            v["runtime"] = rt.as_ref().map(|r| json!({ "present": r.present, "current": r.current, "maintenance": r.maintenance, "releases": r.releases, "key": r.key, "sizeKb": r.size_kb })).unwrap_or(Value::Null);
            v["hasDbPassword"] = json!(has_pw);
            v["deploying"] = json!(deploying);
            v
        })
        .collect();
    Ok(no_store(json!({
        "sites": sites,
        "certificates": list.certificates.iter().map(cert_json).collect::<Vec<_>>(),
        "accessLists": list.access_lists.iter().map(|(i, n)| json!({ "id": i, "name": n })).collect::<Vec<_>>(),
        "others": others,
    })))
}

async fn sites_setup(Path(id): Path<String>) -> Res {
    Ok(ok(on(id, sx::setup).await?))
}

async fn sites_install(Path((id, what)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let version = body_of(b)["version"].as_str().unwrap_or("").to_string();
    let j = on(id, move |h| sx::install(h, &what, &version)).await?;
    Ok(started(&j))
}

async fn site_create(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let input = jv(&body_of(b));
    let (sid, message) = on(id, move |h| sx::save(h, None, &input)).await?;
    Ok(Json(json!({ "ok": true, "id": sid, "message": message })))
}

async fn site_save(Path((id, site)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let input = jv(&body_of(b));
    let (sid, message) = on(id, move |h| sx::save(h, Some(&site), &input)).await?;
    Ok(Json(json!({ "ok": true, "id": sid, "message": message })))
}

async fn site_remove(Path((id, site)): Path<(String, String)>, q: Q) -> Res {
    let files = q.get("files").map(String::as_str) == Some("1");
    let database = q.get("database").map(String::as_str) == Some("1");
    Ok(ok(on(id, move |h| sx::remove(h, &site, files, database)).await?))
}

async fn site_enabled(Path((id, site)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let on_ = body_of(b)["enabled"].as_bool().unwrap_or(false);
    Ok(ok(on(id, move |h| sx::set_enabled(h, &site, on_)).await?))
}

async fn site_maintenance(Path((id, site)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let on_ = body_of(b)["on"].as_bool().unwrap_or(false);
    Ok(ok(on(id, move |h| sx::maintenance(h, &site, on_)).await?))
}

async fn site_deploy(Path((id, site)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let ty = b["type"].as_str().unwrap_or("").to_string();
    let folder = b["folder"].as_str().unwrap_or("").to_string();
    let j = on(id, move |h| {
        let (s, _) = sx::find_site(h, &site)?;
        // the site's own source when the page names none
        let ty = if ["local", "git"].contains(&ty.as_str()) { ty } else { s.get("source").text() };
        let source = match ty.as_str() {
            "git" => sx::Source::Git,
            "upload" => return crate::views::firewall::netops::fail("Choose the archive to upload."),
            _ => sx::Source::Local(if folder.trim().is_empty() { s.get("localFolder").text() } else { folder }),
        };
        // a quick root command first, so a missing sudo password is asked for now and not inside the job
        ng::root(h, "true", Default::default())?;
        sx::deploy(h, &s, source)
    })
    .await?;
    Ok(started(&j))
}

/// The browser's archive (the request body), kept in a private temp file here, then deployed like an archive
/// picked in the desktop app (the deploy streams it to the server). The file goes when the job ends.
async fn site_upload(Path((id, site)): Path<(String, String)>, q: Q, body: Body) -> Res {
    let name = q.get("name").cloned().unwrap_or_default().to_lowercase();
    let zip = name.ends_with(".zip");
    let tar = [".tar.gz", ".tgz", ".tar", ".tar.xz", ".tar.bz2"].iter().any(|e| name.ends_with(e));
    if !zip && !tar {
        return Err(Fail::bad("Upload a .zip, .tar.gz, .tgz or .tar archive."));
    }
    netops_ready(&id).await?;
    let (id2, site2) = (id.clone(), site.clone());
    blocking(move || {
        sx::find_site(&id2, &site2)?;
        ng::root(&id2, "true", Default::default())?;
        Ok(())
    })
    .await?;
    let ext = if zip { "zip" } else { "tar.gz" };
    let file = std::env::temp_dir().join(format!("neximus-site-upload-{}.{ext}", crate::views::firewall::netops::random_hex(8)));
    write_body(&file, body).await?;
    let path = file.to_string_lossy().into_owned();
    let p2 = path.clone();
    let r = blocking(move || {
        let (s, _) = sx::find_site(&id, &site)?;
        Ok(sx::deploy(&id, &s, sx::Source::Upload(p2, zip))?)
    })
    .await;
    match r {
        Ok(j) => {
            let jid = j.id.clone();
            tokio::spawn(async move {
                while px::job(&jid).is_some_and(|j| j.state == "running") {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
                let _ = tokio::fs::remove_file(&path).await;
            });
            Ok(started(&j))
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&path).await;
            Err(e)
        }
    }
}

/// Streams a request body into a new file only this user can read.
pub async fn write_body(file: &std::path::Path, body: Body) -> Result<u64, Fail> {
    use axum::body::HttpBody;
    use tokio::io::AsyncWriteExt;
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut f = opts.open(file).await.map_err(|e| Fail::bad(format!("Could not keep the upload: {e}")))?;
    let mut body = body;
    let mut n = 0u64;
    // (no stream crate here: the body's frames are polled directly)
    while let Some(frame) = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await {
        let chunk = match frame {
            Ok(f) => match f.into_data() {
                Ok(d) => d,
                Err(_) => continue,
            },
            Err(e) => {
                drop(f);
                let _ = tokio::fs::remove_file(file).await;
                return Err(Fail::bad(format!("The upload stopped: {e}")));
            }
        };
        n += chunk.len() as u64;
        if let Err(e) = f.write_all(&chunk).await {
            drop(f);
            let _ = tokio::fs::remove_file(file).await;
            return Err(Fail::bad(format!("Could not keep the upload: {e}")));
        }
    }
    f.flush().await.map_err(|e| Fail::bad(e.to_string()))?;
    Ok(n)
}

async fn site_rollback(Path((id, site)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let release = body_of(b)["release"].as_str().unwrap_or("").to_string();
    let message = on(id, move |h| sx::rollback(h, &site, &release)).await?;
    let release = message.split("serves release ").nth(1).map(|r| r.trim_end_matches('.').to_string()).unwrap_or_default();
    Ok(Json(json!({ "ok": true, "release": release, "message": message })))
}

async fn site_deploy_key(Path((id, site)): Path<(String, String)>) -> Res {
    let key = on(id, move |h| sx::deploy_key(h, &site)).await?;
    Ok(Json(json!({ "key": key })))
}

async fn site_database(Path((id, site)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let (name, user) = (b["name"].as_str().unwrap_or("").to_string(), b["user"].as_str().unwrap_or("").to_string());
    let (message, db) = on(id, move |h| {
        let m = sx::create_database(h, &site, &name, &user)?;
        Ok((m, sx::find_site(h, &site)?.0.get("database").clone()))
    })
    .await?;
    Ok(Json(json!({ "ok": true, "database": db.get("name").text(), "user": db.get("user").text(), "message": message })))
}

async fn site_db_reveal(Path((id, site)): Path<(String, String)>) -> Result<Response, Fail> {
    let (db, password) = on(id, move |h| {
        let (s, _) = sx::find_site(h, &site)?;
        Ok((s.get("database").clone(), sx::reveal_db_password(h, &s.get("id").text())?))
    })
    .await?;
    Ok(no_store(json!({ "database": db.get("name").text(), "user": db.get("user").text(), "password": password })))
}

async fn site_db_sql(Path((id, site)): Path<(String, String)>) -> Res {
    let (id2, s) = (id.clone(), on(id, move |h| Ok(sx::find_site(h, &site)?.0)).await?);
    // the SQL connection is saved data: on the app's thread
    let message = ui(move || crate::views::sites::add_sql_connection(&id2, &s)).await?.map_err(Fail::bad)?;
    Ok(Json(json!({ "ok": true, "message": message })))
}

async fn site_log(Path((id, site)): Path<(String, String)>, q: Q) -> Result<Response, Fail> {
    let which = q.get("which").cloned().unwrap_or_else(|| "error".into());
    let lines = lines_of(&q);
    let text = on(id, move |h| {
        let (s, _) = sx::find_site(h, &site)?;
        sx::log(h, &s, &which, lines)
    })
    .await?;
    Ok(no_store(json!({ "text": text })))
}

// ---------- Proxy ----------

fn public_json(p: &px::Public) -> Value {
    json!({ "mode": p.mode, "target": p.target, "email": p.email, "hasCloudflareToken": p.has_cloudflare_token, "npmEmail": p.npm_email, "npmLoggedIn": p.npm_logged_in, "npmPorts": p.npm_ports })
}

async fn proxy_overview(Path(id): Path<String>, q: Q) -> Result<Response, Fail> {
    let fresh = fresh(&q);
    let o = on(id, move |h| px::overview(h, fresh)).await?;
    let npm = o.npm.as_ref().map(|n| if n.reachable { json!({ "reachable": true, "version": n.version }) } else { json!({ "reachable": false, "error": n.error }) });
    let target = o.target.as_ref().map(|t| val(&t.to_json())).unwrap_or(Value::Null);
    let engine = o.engine.as_ref().map(val).unwrap_or(Value::Null);
    Ok(no_store(json!({ "settings": public_json(&o.settings), "server": server_json(&o.server), "npm": npm, "commands": { "npmDeploy": o.npm_deploy }, "target": target, "engine": engine })))
}

/// Every engine on the server, who listens on 80/443, and the one the menu works on.
async fn proxy_detect(Path(id): Path<String>, q: Q) -> Result<Response, Fail> {
    let fresh = fresh(&q);
    let j = on(id, move |h| {
        let d = px::detected(h, fresh)?;
        Ok(d.to_json(px::chosen_id(h, &d).as_deref()))
    })
    .await?;
    Ok(no_store(val(&j)))
}

/// A dry run of a block's text with the engine's own test (nothing is reloaded).
async fn raw_check(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let raw = b["raw"].as_str().unwrap_or("").to_string();
    let file = b["file"].as_str().unwrap_or("").to_string();
    let index = b["blockIndex"].as_u64().or_else(|| b["blockIndex"].as_str().and_then(|s| s.parse().ok()));
    let (ok_, output) = on(id, move |h| {
        let at = if file.is_empty() { None } else { Some((file.as_str(), index.unwrap_or(0) as usize)) };
        px::raw_check(h, &raw, at)
    })
    .await?;
    Ok(Json(json!({ "ok": ok_, "output": output })))
}

/// Connects to a Nginx Proxy Manager the user installed (found by detection).
async fn npm_connect(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let (email, password, target) = (s("email"), s("password"), s("target"));
    match on(id, move |h| px::npm_connect(h, &email, &password, &target)).await? {
        Ok(email) => Ok(Json(json!({ "ok": true, "email": email }))),
        Err(message) => Ok(Json(json!({ "ok": false, "needNew": true, "message": message }))),
    }
}

async fn tunnel_status(Path(id): Path<String>) -> Result<Response, Fail> {
    let j = on(id, px::tunnel_status).await?;
    Ok(no_store(val(&j)))
}

async fn tunnel_setup(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let name = body_of(b)["name"].as_str().unwrap_or("").to_string();
    Ok(started(&on(id, move |h| px::tunnel_setup(h, &name)).await?))
}

async fn tunnel_token(Path(id): Path<String>, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let token = body_of(b)["token"].as_str().unwrap_or("").to_string();
    let j = on(id, move |h| px::tunnel_token(h, &token)).await?;
    Ok(no_store(val(&j)))
}

/// The Cloudflare zones of the saved token (the domain picker of the tunnel option).
async fn cloudflare_zones() -> Result<Response, Fail> {
    let zones = blocking(|| Ok(px::tunnel_zones()?)).await?;
    Ok(no_store(json!({ "zones": zones.iter().map(val).collect::<Vec<_>>() })))
}

async fn proxy_settings(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let s = |k: &str| b.get(k).filter(|v| !v.is_null()).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()));
    let input = px::SettingsInput {
        mode: s("mode"),
        target: s("target"),
        email: s("email"),
        cloudflare_token: s("cloudflareToken"),
        npm_ports: b.get("npmPorts").filter(|v| !v.is_null()).map(|v| match v {
            Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(","),
            other => other.as_str().unwrap_or("").to_string(),
        }),
        forget_npm: b["forgetNpm"].as_bool() == Some(true),
    };
    let p = on(id, move |h| px::update_settings(h, input)).await?;
    Ok(Json(public_json(&p)))
}

async fn proxy_items(Path(id): Path<String>) -> Result<Response, Fail> {
    let it = on(id, px::items).await?;
    Ok(no_store(json!({
        "mode": it.mode,
        "engine": it.engine,
        "target": it.target,
        "warnings": it.warnings,
        "hosts": it.hosts.iter().map(val).collect::<Vec<_>>(),
        "streams": it.streams.iter().map(val).collect::<Vec<_>>(),
        "accessLists": it.access_lists.iter().map(val).collect::<Vec<_>>(),
        "certificates": it.certificates.iter().map(cert_json).collect::<Vec<_>>(),
        "others": it.others.iter().map(|i| json!({ "kind": i.get("kind").text(), "id": i.get("id").text(), "domains": i.get("domains").strs(), "name": i.get("name").text() })).collect::<Vec<_>>(),
    })))
}

async fn proxy_setup(Path(id): Path<String>) -> Res {
    Ok(ok(on(id, px::setup).await?))
}

async fn proxy_streams(Path(id): Path<String>) -> Res {
    Ok(ok(on(id, px::enable_streams).await?))
}

async fn proxy_install(Path((id, what)): Path<(String, String)>) -> Res {
    Ok(started(&on(id, move |h| px::install(h, &what)).await?))
}

async fn npm_deploy(Path(id): Path<String>) -> Res {
    Ok(started(&on(id, px::deploy_npm).await?))
}

async fn npm_login(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let (email, password, new_email, new_password) = (s("email"), s("password"), s("newEmail"), s("newPassword"));
    match on(id, move |h| px::npm_login(h, &email, &password, &new_email, &new_password)).await? {
        Ok(email) => Ok(Json(json!({ "ok": true, "email": email }))),
        Err(message) => Ok(Json(json!({ "ok": false, "needNew": true, "message": message }))),
    }
}

async fn proxy_log(Path(id): Path<String>, q: Q) -> Result<Response, Fail> {
    let which = q.get("which").cloned().unwrap_or_else(|| "error".into());
    let lines = lines_of(&q);
    let text = on(id, move |h| px::log(h, &which, lines)).await?;
    Ok(no_store(json!({ "text": text })))
}

async fn cert_create(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let input = px::CertInput { kind: s("type"), domains: jv(&b["domains"]), email: s("email"), name: s("name"), cert: s("cert"), key: s("key") };
    match on(id, move |h| px::create_certificate(h, input)).await? {
        Ok(j) => Ok(started(&j)),
        Err(message) => Ok(ok(message)),
    }
}

async fn cert_renew(Path((id, cert)): Path<(String, String)>) -> Res {
    Ok(started(&on(id, move |h| px::renew_certificate(h, &cert)).await?))
}

async fn cert_delete(Path((id, cert)): Path<(String, String)>) -> Res {
    Ok(ok(on(id, move |h| px::delete_certificate(h, &cert)).await?))
}

async fn item_create(Path((id, kind)): Path<(String, String)>, b: Option<Json<Value>>) -> Res {
    let input = jv(&body_of(b));
    Ok(ok(on(id, move |h| px::save(h, &kind, None, &input)).await?))
}

async fn item_save(Path((id, kind, item)): Path<(String, String, String)>, b: Option<Json<Value>>) -> Res {
    let input = jv(&body_of(b));
    Ok(ok(on(id, move |h| px::save(h, &kind, Some(&item), &input)).await?))
}

async fn item_enabled(Path((id, kind, item)): Path<(String, String, String)>, b: Option<Json<Value>>) -> Res {
    let enabled = body_of(b)["enabled"].as_bool().unwrap_or(false);
    Ok(ok(on(id, move |h| px::set_enabled(h, &kind, &item, enabled)).await?))
}

/// `POST …/proxy/bulk {action: enable|disable|delete, ids: ["<kind>:<item id>"]}` -> `{results: [{id, ok, error,
/// detail}]}`: all of them in one transaction on nginx / OpenResty / Caddy (one test, one reload, or all put back),
/// one after the other on Nginx Proxy Manager and a Cloudflare Tunnel (px::bulk, with the checks of the single routes).
async fn proxy_bulk(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let op = px::BulkOp::of(b["action"].as_str().unwrap_or("")).ok_or_else(|| Fail::bad("Unknown action."))?;
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() || ids.len() > 500 {
        return Err(Fail::bad("Send 1 to 500 ids."));
    }
    let items: Vec<(String, String)> = ids.iter().map(|k| k.split_once(':').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default()).collect();
    let res = on(id, move |h| px::bulk(h, op, &items)).await?;
    let results: Vec<Value> = ids
        .iter()
        .zip(res)
        .map(|(k, r)| match r {
            Ok(d) => json!({ "id": k, "ok": true, "detail": d }),
            Err(e) => json!({ "id": k, "ok": false, "error": e }),
        })
        .collect();
    Ok(Json(json!({ "results": results })))
}

async fn item_remove(Path((id, kind, item)): Path<(String, String, String)>) -> Res {
    Ok(ok(on(id, move |h| px::remove(h, &kind, &item)).await?))
}
