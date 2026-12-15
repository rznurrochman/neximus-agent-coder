//! The Sites menu's server side (legacy/server/sites-config.js and sites.js): static and PHP websites on the same
//! native nginx as the Proxy menu. A site's nginx file carries the site as JSON (kind "site"), so its domains are
//! taken for Proxy hosts and the other way round, and certificates and access lists are shared. On the server a
//! site is:
//!
//!   /etc/nginx/neximus/http/site-<id>.conf      its server block(s), with the site on the meta line
//!   /var/www/<name>/                            .neximus-site (marker with the id), releases/<time>/, current ->,
//!                                               shared/ (kept across releases), logs/, run/php-fpm.sock, .maintenance
//!   <php pool dir>/neximus-<name>.conf           its PHP-FPM pool (PHP presets), running as the system user nx-<name>
//!
//! Deploys make a new release folder and switch the "current" link atomically; rollback switches it back. Neximus
//! only ever changes what carries its marker. The database password of each site is kept encrypted in the meta
//! table ("sites:<host id>").
#[allow(unused_imports)]
use crate::os::NxPath;
use super::host::{self, Opts};
use super::json::J;
use super::nginx::{self as ng, Cert};
use super::proxy::{start_job, Job, JobLog};
use super::{b64, err, fail, last_lines, shq, Fail, Out, R};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const SITES_BASE: &str = "/var/www";
pub const PHP_VERSIONS: &[&str] = &["8.1", "8.2", "8.3", "8.4", "8.5"];
pub const DEFAULT_EXCLUDE: &str = ".git\nnode_modules\n.env";

pub fn maintenance_dir() -> String {
    format!("{}/sites", ng::ROOT)
}

pub fn maintenance_page_path() -> String {
    format!("{}/maintenance.html", maintenance_dir())
}

/// From PHP 8.5 on, OPcache is part of PHP itself: there is no separate opcache package to install.
fn opcache_built_in(version: &str) -> bool {
    let (a, b) = version.split_once('.').unwrap_or((version, "0"));
    a.parse::<u32>().unwrap_or(0) * 100 + b.parse::<u32>().unwrap_or(0) >= 805
}

pub struct Preset {
    pub key: &'static str,
    pub label: &'static str,
    pub php: bool,
    pub webroot: &'static str,
    pub shared: &'static [&'static str],
}

pub const PRESETS: &[Preset] = &[
    Preset { key: "static", label: "Static site", php: false, webroot: "", shared: &[] },
    Preset { key: "spa", label: "Single-page app (React, Vue, ...)", php: false, webroot: "", shared: &[] },
    Preset { key: "php", label: "Plain PHP", php: true, webroot: "", shared: &[] },
    Preset { key: "laravel", label: "Laravel", php: true, webroot: "public", shared: &["storage/", ".env"] },
    Preset { key: "wordpress", label: "WordPress", php: true, webroot: "", shared: &["wp-content/uploads/", "wp-config.php"] },
];

pub fn preset(key: &str) -> &'static Preset {
    PRESETS.iter().find(|p| p.key == key).unwrap_or(&PRESETS[0])
}

fn re(p: &str) -> regex::Regex {
    regex::Regex::new(p).unwrap()
}

fn s(v: &J) -> String {
    ng::s(v)
}

/// `bool` of sites-config.js: undefined, null and "" give the fallback.
fn flag(v: &J, fallback: bool) -> bool {
    if matches!(v, J::Str(t) if t.is_empty()) {
        return fallback;
    }
    ng::flag(v, fallback)
}

// ---------- values ----------

/// The site's short name: its folder in /var/www and its system user (nx-<name>, at most 32 characters).
pub fn site_name(value: &str) -> R<String> {
    let n = value.trim().to_lowercase();
    if !re(r"^[a-z0-9][a-z0-9-]{0,27}$").is_match(&n) || n.ends_with('-') {
        return fail(format!("\"{}\" is not a valid site name: lowercase letters, digits and dashes, at most 28 characters.", value.trim()));
    }
    Ok(n)
}

pub fn site_user(name: &str) -> String {
    format!("nx-{name}")
}

pub fn base_of(name: &str) -> String {
    format!("{SITES_BASE}/{name}")
}

fn pool_name(name: &str) -> String {
    format!("neximus-{name}")
}

fn socket_of(name: &str) -> String {
    format!("{}/run/php-fpm.sock", base_of(name))
}

/// A path inside the site: relative, no "..", no odd characters.
pub fn rel_path(value: &J, what: &str, allow_empty: bool) -> R<String> {
    let raw = s(value);
    let mut p = raw.replace('\\', "/");
    p = re(r"^\./+").replace(&p, "").into_owned();
    p = re(r"^/+").replace(&p, "").into_owned();
    p = re(r"/+$").replace(&p, "").into_owned();
    if p.is_empty() {
        if allow_empty {
            return Ok(String::new());
        }
        return fail(format!("The {what} is required."));
    }
    if p.len() > 200 || !re(r"^[A-Za-z0-9._@+-][A-Za-z0-9._@+/-]*$").is_match(&p) || p.split('/').any(|x| x == ".." || x == ".") {
        return fail(format!("\"{raw}\" is not a valid {what} (a relative path without spaces or \"..\")."));
    }
    Ok(p)
}

/// A shared entry: "storage/" is a folder, ".env" a file.
pub fn shared_list(value: &J) -> R<Vec<String>> {
    let raw: Vec<String> = match value {
        J::Arr(a) => a.iter().map(s).collect(),
        other => re(r"[\n,]+").split(&s(other)).map(String::from).collect(),
    };
    let mut out: Vec<String> = Vec::new();
    for entry in raw.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        let is_dir = entry.ends_with('/');
        let p = rel_path(&J::s(entry), "shared path", false)?;
        let v = if is_dir { format!("{p}/") } else { p };
        if !out.contains(&v) {
            out.push(v);
        }
    }
    if out.len() > 30 {
        return fail("At most 30 shared paths.");
    }
    Ok(out)
}

/// php.ini sizes such as 64M or 1G
fn ini_size(value: &J, what: &str, fallback: &str) -> R<String> {
    let v = if value.truthy() { s(value) } else { fallback.to_string() }.to_uppercase();
    if !re(r"^\d{1,5}[KMG]?$").is_match(&v) {
        return fail(format!("{what} must be a size such as 64M or 1G."));
    }
    Ok(v)
}

fn int_in(value: &J, what: &str, min: i64, max: i64, fallback: i64) -> R<i64> {
    let n = match value {
        J::Null => Some(fallback as f64),
        J::Str(t) if t.is_empty() => Some(fallback as f64),
        J::Num(n) => Some(*n),
        other => ng::number(&other.text()),
    };
    match n {
        Some(n) if n.fract() == 0.0 && n >= min as f64 && n <= max as f64 => Ok(n as i64),
        _ => fail(format!("{what} must be a whole number from {min} to {max}.")),
    }
}

/// A git remote: https://host/owner/repo(.git) or git@host:owner/repo(.git) or ssh://...
pub fn git_repo(value: &J) -> R<String> {
    let r = s(value);
    if r.is_empty() {
        return Ok(r);
    }
    if r.chars().count() > 300 || r.contains(|c: char| c.is_whitespace() || "\"'`\\$;|&<>".contains(c)) {
        return fail(format!("\"{r}\" is not a valid git repository URL."));
    }
    if !re(r"^(https?://[^/]+/.+|ssh://[^/]+/.+|[A-Za-z0-9._-]+@[A-Za-z0-9.-]+:.+)$").is_match(&r) {
        return fail(format!("\"{r}\" is not a git URL (https://github.com/me/app.git or git@github.com:me/app.git)."));
    }
    Ok(r)
}

pub fn git_branch(value: &J) -> R<String> {
    let b = if s(value).is_empty() { "main".to_string() } else { s(value) };
    if b.len() > 100 || !re(r"^[A-Za-z0-9._/-]+$").is_match(&b) || b.starts_with('-') || b.contains("..") {
        return fail(format!("\"{b}\" is not a valid branch name."));
    }
    Ok(b)
}

/// Shell commands the user types (build steps): run on the server as the site's own user, never as root.
fn commands(value: &J, what: &str) -> R<String> {
    let t = value.text().replace("\r\n", "\n").replace('\r', "\n").trim().to_string();
    if t.chars().count() > 4000 {
        return fail(format!("The {what} are too long (4000 characters at most)."));
    }
    if t.contains('\0') {
        return fail(format!("The {what} contain a NUL character."));
    }
    Ok(t)
}

pub fn db_name(value: &str, what: &str) -> R<String> {
    let n = value.trim().to_lowercase();
    if !re(r"^[a-z][a-z0-9_]{0,31}$").is_match(&n) {
        return fail(format!("\"{}\" is not a valid {what}: a letter first, then letters, digits or _, at most 32 characters.", value.trim()));
    }
    Ok(n)
}

// ---------- the site ----------

pub fn normalize_site(input: &J, existing_id: Option<String>) -> R<J> {
    let key = s(input.get("preset"));
    let preset_key = if PRESETS.iter().any(|p| p.key == key) { key } else { "static".to_string() };
    let p = preset(&preset_key);
    let ssl = ng::ssl_fields(input)?;
    let access = s(input.get("accessList"));
    if !access.is_empty() && !re(r"^[A-Za-z0-9]{1,40}$").is_match(&access) {
        return fail("Unknown access list.");
    }
    let php = if p.php {
        let v = s(input.get("phpVersion"));
        let version = if PHP_VERSIONS.contains(&v.as_str()) {
            v
        } else if input.get("phpVersion").truthy() {
            return fail(format!("PHP {v} is not offered: pick one of {}.", PHP_VERSIONS.join(", ")));
        } else {
            "8.3".into()
        };
        J::obj()
            .with("version", J::Str(version))
            .with("uploadMax", J::Str(ini_size(input.get("uploadMax"), "Upload size", "64M")?))
            .with("postMax", J::Str(ini_size(input.get("postMax"), "POST size", "64M")?))
            .with("memoryLimit", J::Str(ini_size(input.get("memoryLimit"), "Memory limit", "256M")?))
            .with("maxExecutionTime", J::n(int_in(input.get("maxExecutionTime"), "Max execution time", 1, 3600, 60)? as f64))
            .with("displayErrors", J::Bool(flag(input.get("displayErrors"), false)))
            .with("openBasedir", J::Bool(flag(input.get("openBasedir"), false)))
    } else {
        J::Null
    };
    let src = s(input.get("source"));
    let source = if ["local", "git", "upload"].contains(&src.as_str()) { src } else { "local".into() };
    let webroot_in = if input.get("webroot").is_null() { J::s(p.webroot) } else { input.get("webroot").clone() };
    let local_folder = s(input.get("localFolder"));
    if local_folder.chars().count() > 1000 || local_folder.contains('\0') {
        return fail("The local folder is not valid.");
    }
    let is = |k: &str| preset_key == k;
    let default_exclude = J::Str(DEFAULT_EXCLUDE.into());
    let database = match input.get("database") {
        d @ J::Obj(_) => J::obj().with("name", J::Str(db_name(&d.get("name").text(), "database name")?)).with("user", J::Str(db_name(&d.get("user").text(), "database user")?)),
        _ => J::Null,
    };
    let mut site = J::obj()
        .with("id", J::Str(existing_id.unwrap_or_else(ng::new_id)))
        .with("kind", J::s("site"))
        .with("name", J::Str(site_name(&input.get("name").text())?))
        .with("domains", ng::domains(input.get("domains"), 50)?.into())
        .with("enabled", J::Bool(flag(input.get("enabled"), true)))
        .with("preset", J::Str(preset_key.clone()))
        .with("webroot", J::Str(rel_path(&webroot_in, "web root folder", true)?));
    for (k, v) in ssl {
        site.set(k, v);
    }
    let site = site
        .with("accessList", J::Str(access))
        .with("gzip", J::Bool(flag(input.get("gzip"), true)))
        .with("brotli", J::Bool(flag(input.get("brotli"), false)))
        .with("cacheAssets", J::Bool(flag(input.get("cacheAssets"), true)))
        .with("spaFallback", J::Bool(if is("spa") { true } else { flag(input.get("spaFallback"), false) }))
        .with("errorPage404", J::Str(rel_path(input.get("errorPage404"), "error page", true)?))
        .with("errorPage50x", J::Str(rel_path(input.get("errorPage50x"), "error page", true)?))
        .with("denyXmlrpc", J::Bool(if is("wordpress") { flag(input.get("denyXmlrpc"), true) } else { false }))
        .with("maintenanceOnDeploy", J::Bool(flag(input.get("maintenanceOnDeploy"), p.php)))
        .with("keep", J::n(int_in(input.get("keep"), "Releases to keep", 1, 30, 5)? as f64))
        .with("shared", if input.get("shared").is_null() { p.shared.iter().map(|x| x.to_string()).collect::<Vec<_>>().into() } else { shared_list(input.get("shared"))?.into() })
        .with("snippet", J::Str(ng::snippet(input.get("snippet"))?))
        .with("php", php)
        .with("source", J::Str(source.clone()))
        .with("localFolder", J::Str(local_folder))
        .with("buildDir", J::Str(rel_path(input.get("buildDir"), "build folder", true)?))
        .with("exclude", J::Str(commands(if input.get("exclude").is_null() { &default_exclude } else { input.get("exclude") }, "exclude patterns")?))
        .with("repo", J::Str(git_repo(input.get("repo"))?))
        .with("branch", J::Str(git_branch(input.get("branch"))?))
        .with("buildCommands", J::Str(commands(input.get("buildCommands"), "build commands")?))
        .with("composer", J::Bool(if p.php { flag(input.get("composer"), !is("php")) } else { false }))
        .with("migrate", J::Bool(if is("laravel") { flag(input.get("migrate"), true) } else { false }))
        .with("optimize", J::Bool(if is("laravel") { flag(input.get("optimize"), true) } else { false }))
        .with("afterCommands", J::Str(commands(input.get("afterCommands"), "commands after deploy")?))
        .with("database", database);
    if source == "git" && site.get("repo").as_str().is_empty() {
        return fail("Type the git repository to deploy from (or pick another source).");
    }
    Ok(site)
}

// ---------- nginx ----------

const ASSETS: &str = "css|js|mjs|map|woff2?|ttf|otf|eot|svg|png|jpe?g|gif|webp|avif|ico|mp4|webm|mp3|pdf";

fn maintenance_check(site: &J) -> Vec<String> {
    vec![format!("if (-f {}/.maintenance) {{", base_of(site.get("name").as_str())), "    return 503;".into(), "}".into()]
}

fn php_location(site: &J) -> Vec<String> {
    let mut out = vec!["location ~ \\.php$ {".to_string()];
    out.extend(maintenance_check(site).into_iter().map(|l| format!("    {l}")));
    out.extend([
        "    try_files $uri =404;".to_string(),
        "    fastcgi_split_path_info ^(.+\\.php)(/.+)$;".into(),
        format!("    fastcgi_pass unix:{};", socket_of(site.get("name").as_str())),
        "    fastcgi_index index.php;".into(),
        "    include fastcgi_params;".into(),
        // $realpath_root: the release "current" points to now, so PHP's opcache never serves an old release
        "    fastcgi_param SCRIPT_FILENAME $realpath_root$fastcgi_script_name;".into(),
        "    fastcgi_param DOCUMENT_ROOT $realpath_root;".into(),
        format!("    fastcgi_read_timeout {}s;", { let m = site.get("php").get("maxExecutionTime"); if m.is_null() { "60".to_string() } else { m.text() } }),
        "}".into(),
    ]);
    out
}

fn site_body(site: &J, ctx: &ng::Ctx) -> R<Vec<String>> {
    let mut lines = Vec::new();
    let name = site.get("name").as_str();
    let base = base_of(name);
    let webroot = site.get("webroot").as_str();
    let pre = site.get("preset").as_str();
    let has_php = !site.get("php").is_null();
    lines.push(format!("root {base}/current{};", if webroot.is_empty() { String::new() } else { format!("/{webroot}") }));
    lines.push(format!("index {}index.html index.htm;", if preset(pre).php { "index.php " } else { "" }));
    lines.push("charset utf-8;".into());
    if has_php {
        lines.push(format!("client_max_body_size {};", site.get("php").get("postMax").text()));
    }
    let al = site.get("accessList").as_str();
    if !al.is_empty() {
        let Some(list) = (ctx.access)(al) else { return fail(format!("The access list of {name} is missing. Pick another one, or none.")) };
        lines.push(format!("include {}/access/access-{}.conf;", ng::ROOT, list.get("id").text()));
    }
    if site.get("gzip").is_true() {
        lines.extend(["gzip on;", "gzip_vary on;", "gzip_proxied any;", "gzip_comp_level 5;", "gzip_min_length 256;", "gzip_types text/plain text/css text/xml application/json application/javascript application/xml application/rss+xml image/svg+xml font/ttf font/otf;"].map(String::from));
    }
    if site.get("brotli").is_true() {
        if !ctx.brotli {
            return fail("This nginx has no brotli module: switch brotli off (gzip still works).");
        }
        lines.extend(["brotli on;", "brotli_comp_level 5;", "brotli_types text/plain text/css text/xml application/json application/javascript application/xml image/svg+xml;"].map(String::from));
    }
    lines.extend(["error_page 503 @neximus_maintenance;".to_string(), "location @neximus_maintenance {".into(), format!("    root {};", maintenance_dir()), "    rewrite ^ /maintenance.html break;".into(), "}".into()]);
    let e404 = site.get("errorPage404").as_str();
    if !e404.is_empty() {
        lines.push(format!("error_page 404 /{e404};"));
    }
    let e50 = site.get("errorPage50x").as_str();
    if !e50.is_empty() {
        lines.push(format!("error_page 500 502 504 /{e50};"));
    }
    // hidden files (.env, .git) are never served; Let's Encrypt's folder is handled by acme.conf
    lines.extend(["location ~ /\\.(?!well-known/) {", "    deny all;", "    return 404;", "}"].map(String::from));
    if pre == "wordpress" {
        lines.extend(["location ~* /(?:uploads|files)/.*\\.php$ {", "    deny all;", "}"].map(String::from));
        if site.get("denyXmlrpc").is_true() {
            lines.extend(["location = /xmlrpc.php {", "    deny all;", "}"].map(String::from));
        }
    }
    let spa_fb = site.get("spaFallback").is_true();
    if site.get("cacheAssets").is_true() {
        let tf = if pre == "spa" || spa_fb { "=404" } else if has_php && pre != "php" { "/index.php?$query_string" } else { "=404" };
        lines.extend([format!("location ~* \\.(?:{ASSETS})$ {{"), "    expires 30d;".into(), "    add_header Cache-Control \"public, max-age=2592000\";".into(), "    access_log off;".into(), format!("    try_files $uri {tf};"), "}".into()]);
    }
    let fallback = if pre == "laravel" {
        "/index.php?$query_string"
    } else if pre == "wordpress" {
        "/index.php?$args"
    } else if pre == "spa" || (spa_fb && !has_php) {
        "/index.html"
    } else if spa_fb && has_php {
        "/index.php?$query_string"
    } else {
        "=404"
    };
    lines.push("location / {".into());
    lines.extend(maintenance_check(site).into_iter().map(|l| format!("    {l}")));
    lines.push(format!("    try_files $uri $uri/ {fallback};"));
    lines.push("}".into());
    if has_php {
        lines.extend(php_location(site));
    }
    let sn = site.get("snippet").as_str();
    if !sn.is_empty() {
        lines.push(sn.to_string());
    }
    Ok(lines)
}

pub fn site_config(site: &J, ctx: &ng::Ctx) -> R<String> {
    let base = base_of(site.get("name").as_str());
    let name = format!("server_name {};", site.get("domains").strs().join(" "));
    let logs = vec![format!("access_log {base}/logs/access.log;"), format!("error_log {base}/logs/error.log warn;")];
    let acme = format!("include {}/snippets/acme.conf;", ng::ROOT);
    let ssl = !site.get("certificate").as_str().is_empty();
    let mut blocks = Vec::new();
    let mut first = ng::listens(site, ctx, false);
    first.push(name.clone());
    first.extend(logs.clone());
    first.push(acme.clone());
    if ssl && site.get("forceSsl").is_true() {
        first.extend(["location / {".to_string(), "    return 301 https://$host$request_uri;".into(), "}".into()]);
    } else {
        first.extend(site_body(site, ctx)?);
    }
    blocks.push(ng::server_block(&first));
    if ssl {
        let mut second = ng::listens(site, ctx, true);
        second.push(name);
        second.extend(logs);
        second.extend(ng::ssl_lines(site, ctx)?);
        second.push(acme);
        second.extend(site_body(site, ctx)?);
        blocks.push(ng::server_block(&second));
    }
    Ok(format!("{}\n{}\n{}", ng::MARK.replace("the Proxy menu", "the Sites menu"), ng::meta_line(site), blocks.join("\n")))
}

pub fn maintenance_page() -> String {
    "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\" /><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" /><meta name=\"robots\" content=\"noindex\" />\n<title>Back soon</title>\n<style>html,body{height:100%;margin:0}body{display:grid;place-items:center;background:#07101f;color:#e6edfa;font:16px/1.5 system-ui,sans-serif;text-align:center;padding:16px}h1{font-size:24px;margin:0 0 8px;color:#6ea2ff}p{margin:0;color:#a3b2cc}</style>\n</head><body><main><h1>Back in a moment</h1><p>This site is being updated. Please try again in a minute.</p></main></body></html>\n".into()
}

// ---------- PHP-FPM ----------

pub fn pool_config(site: &J, nginx_user: &str) -> R<String> {
    let p = site.get("php");
    if p.is_null() {
        return fail("This site does not use PHP.");
    }
    if !re(r"^[a-z_][a-z0-9_-]{0,31}$").is_match(nginx_user) {
        return fail(format!("\"{nginx_user}\" is not a valid user for nginx."));
    }
    let name = site.get("name").as_str();
    let base = base_of(name);
    let mark = ng::MARK.strip_prefix("# ").unwrap_or(ng::MARK).replace("the Proxy menu", "the Sites menu");
    let mut lines = vec![
        format!("; {mark}"),
        format!("; site {name} ({})", site.get("id").text()),
        format!("[{}]", pool_name(name)),
        format!("user = {}", site_user(name)),
        format!("group = {}", site_user(name)),
        format!("listen = {}", socket_of(name)),
        format!("listen.owner = {nginx_user}"),
        format!("listen.group = {nginx_user}"),
        "listen.mode = 0660".into(),
        "pm = ondemand".into(),
        "pm.max_children = 10".into(),
        "pm.process_idle_timeout = 30s".into(),
        "pm.max_requests = 500".into(),
        "chdir = /".into(),
        "catch_workers_output = yes".into(),
        format!("php_admin_value[upload_max_filesize] = {}", p.get("uploadMax").text()),
        format!("php_admin_value[post_max_size] = {}", p.get("postMax").text()),
        format!("php_admin_value[memory_limit] = {}", p.get("memoryLimit").text()),
        format!("php_admin_value[max_execution_time] = {}", p.get("maxExecutionTime").text()),
        format!("php_admin_flag[display_errors] = {}", if p.get("displayErrors").is_true() { "on" } else { "off" }),
        "php_admin_flag[log_errors] = on".into(),
        format!("php_admin_value[error_log] = {base}/logs/php-error.log"),
        format!("php_admin_value[session.save_path] = {base}/shared/.sessions"),
        format!("php_admin_value[upload_tmp_dir] = {base}/tmp"),
        format!("php_admin_value[sys_temp_dir] = {base}/tmp"),
    ];
    if p.get("openBasedir").is_true() {
        lines.push(format!("php_admin_value[open_basedir] = {base}/:/tmp/:/usr/share/php/:/dev/urandom"));
    }
    lines.push("env[PATH] = /usr/local/bin:/usr/bin:/bin".into());
    lines.push(format!("env[TMPDIR] = {base}/tmp"));
    Ok(format!("{}\n", lines.join("\n")))
}

const EXT: &[&str] = &["cli", "mysql", "mbstring", "xml", "curl", "zip", "gd", "intl", "bcmath", "opcache"];

/// What it takes to install PHP-FPM `version` (with the usual extensions) with each package manager.
pub fn php_install_command(pkg: &str, version: &str, distro: &str) -> R<String> {
    if !PHP_VERSIONS.contains(&version) {
        return fail(format!("PHP {version} is not offered."));
    }
    let nodot = version.replacen('.', "", 1);
    let with_opcache = |list: &[&str]| -> Vec<String> { list.iter().filter(|e| !(opcache_built_in(version) && **e == "opcache")).map(|e| e.to_string()).collect() };
    match pkg {
        "apt-get" => {
            let mut l = vec!["fpm"];
            l.extend(EXT);
            let pkgs = with_opcache(&l).iter().map(|e| format!("php{version}-{e}")).collect::<Vec<_>>().join(" ");
            let repo = if distro == "ubuntu" {
                "DEBIAN_FRONTEND=noninteractive apt-get install -y software-properties-common && add-apt-repository -y ppa:ondrej/php".to_string()
            } else {
                "DEBIAN_FRONTEND=noninteractive apt-get install -y ca-certificates curl lsb-release && curl -fsSLo /usr/share/keyrings/deb.sury.org-php.gpg https://packages.sury.org/php/apt.gpg && echo \"deb [signed-by=/usr/share/keyrings/deb.sury.org-php.gpg] https://packages.sury.org/php/ $(lsb_release -sc) main\" > /etc/apt/sources.list.d/sury-php.list".to_string()
            };
            Ok(format!("apt-get update && {{ apt-cache show php{version}-fpm >/dev/null 2>&1 || {{ {repo} && apt-get update; }}; }} && DEBIAN_FRONTEND=noninteractive apt-get install -y {pkgs} && systemctl enable --now php{version}-fpm"))
        }
        "dnf" | "yum" => {
            let pkgs = with_opcache(&["fpm", "cli", "mysqlnd", "mbstring", "xml", "gd", "intl", "zip", "bcmath", "opcache"]).iter().map(|e| format!("php{nodot}-php-{e}")).collect::<Vec<_>>().join(" ");
            let release = if distro == "fedora" { "https://rpms.remirepo.net/fedora/remi-release-$(rpm -E %fedora).rpm" } else { "https://rpms.remirepo.net/enterprise/remi-release-$(rpm -E %rhel).rpm" };
            let epel = if distro == "fedora" { String::new() } else { format!("{pkg} install -y epel-release; ") };
            Ok(format!("{epel}rpm -q remi-release >/dev/null 2>&1 || {pkg} install -y {release}; {pkg} install -y {pkgs} && systemctl enable --now php{nodot}-php-fpm"))
        }
        "apk" => {
            let pkgs = with_opcache(&["fpm", "mysqli", "pdo_mysql", "mbstring", "xml", "curl", "zip", "gd", "intl", "bcmath", "opcache", "phar", "openssl", "tokenizer", "ctype", "fileinfo", "dom", "session"]).iter().map(|e| format!("php{nodot}-{e}")).collect::<Vec<_>>().join(" ");
            Ok(format!("apk add php{nodot} {pkgs} && rc-update add php-fpm{nodot} default && rc-service php-fpm{nodot} start"))
        }
        "pacman" => Ok("pacman -Sy --noconfirm php php-fpm php-gd php-intl && systemctl enable --now php-fpm".into()),
        "zypper" => Ok("zypper --non-interactive install php8 php8-fpm php8-mysql php8-mbstring php8-gd php8-intl php8-zip php8-curl && systemctl enable --now php-fpm".into()),
        _ => fail(format!("Neximus does not know how to install PHP with {}. Install PHP-FPM by hand.", if pkg.is_empty() { "this package manager" } else { pkg })),
    }
}

pub const COMPOSER_INSTALL: &str = "command -v php >/dev/null 2>&1 || { echo \"Install PHP first: composer needs it.\" >&2; exit 1; }; cd /tmp && curl -fsSLo composer-setup.php https://getcomposer.org/installer && php composer-setup.php --quiet --install-dir=/usr/local/bin --filename=composer && rm -f composer-setup.php && composer --version";

pub fn db_install(pkg: &str) -> &'static str {
    match pkg {
        "apt-get" => "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y mariadb-server && systemctl enable --now mariadb",
        "dnf" => "dnf install -y mariadb-server && systemctl enable --now mariadb",
        "yum" => "yum install -y mariadb-server && systemctl enable --now mariadb",
        "apk" => "apk add mariadb mariadb-client && /etc/init.d/mariadb setup && rc-update add mariadb default && rc-service mariadb start",
        "pacman" => "pacman -Sy --noconfirm mariadb && mariadb-install-db --user=mysql --basedir=/usr --datadir=/var/lib/mysql && systemctl enable --now mariadb",
        "zypper" => "zypper --non-interactive install mariadb && systemctl enable --now mariadb",
        _ => "",
    }
}

// ---------- releases ----------

/// Release folders are named by their UTC time, so sorting them by name sorts them by age.
pub fn release_name(ms: i64) -> String {
    let (y, m, d, h, mi, s) = super::utc_parts(ms);
    format!("{y:04}{m:02}{d:02}-{h:02}{mi:02}{s:02}")
}

pub fn is_release(r: &str) -> bool {
    re(r"^\d{8}-\d{6}(-\d+)?$").is_match(r)
}

/// The release a rollback goes back to: the newest one older than the live one.
pub fn previous_release(releases: &[String], current: &str) -> Option<String> {
    let mut sorted: Vec<&String> = releases.iter().filter(|r| is_release(r)).collect();
    sorted.sort();
    let i = sorted.iter().position(|r| *r == current)?;
    (i > 0).then(|| sorted[i - 1].clone())
}

/// The release's UTC time as local text ("" for the placeholder release).
pub fn release_time(r: &str) -> String {
    let Some(m) = re(r"^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})").captures(r) else { return String::new() };
    if r.starts_with("00000000") {
        return String::new();
    }
    let n = |i: usize| m[i].parse::<i64>().unwrap_or(0);
    let ms = (super::days_from_civil(n(1), n(2), n(3)) * 86400 + n(4) * 3600 + n(5) * 60 + n(6)) * 1000;
    super::local_time(ms)
}

// ---------- the scripts (run on the server as root) ----------

const SCRIPT_PATH: &str = "export PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH\"";

/// The parts the deploy, switch and prune scripts share. owner: the site user (None in tests: no chown / su).
fn prelude(site: &J, owner: Option<&str>) -> Vec<String> {
    let base = base_of(site.get("name").as_str());
    vec![
        "set -u".into(),
        SCRIPT_PATH.into(),
        format!("B={}", shq(&base)),
        format!("NX_ID={}", shq(&site.get("id").text())),
        "[ -f \"$B/.neximus-site\" ] && [ \"$(cat \"$B/.neximus-site\")\" = \"$NX_ID\" ] || { echo \"$B is not this Neximus site (no matching .neximus-site marker).\" >&2; exit 2; }".into(),
        match owner {
            Some(o) => format!("NX_U={}", shq(o)),
            None => "NX_U=\"\"".into(),
        },
        // runs a command as the site user in a folder (as the current user when there is none, in tests)
        "as_site() { nx_d=$1; shift; if [ -n \"$NX_U\" ]; then su -s /bin/sh \"$NX_U\" -c \"cd \\\"$nx_d\\\" && $*\"; else ( cd \"$nx_d\" && sh -c \"$*\" ); fi; }".into(),
        "own() { [ -n \"$NX_U\" ] && chown -R \"$NX_U:$NX_U\" \"$@\"; true; }".into(),
    ]
}

/// The user's command lines as one shell command that stops at the first failing line. They are kept as written (a
/// "# comment" line, an if ... fi over several lines, a line ending in "\"): joined with " && " those were syntax errors.
fn command_lines(text: &str) -> String {
    format!("{{ set -e\n{}\n}} 2>&1", text.trim_end())
}

/// Prepares /var/www/<name>: the marker, folders and the system user. Idempotent.
pub fn ensure_site_script(site: &J, nginx_user: &str) -> String {
    let name = site.get("name").as_str();
    let mut lines: Vec<String> = vec![
        "set -u".into(),
        SCRIPT_PATH.into(),
        format!("B={}", shq(&base_of(name))),
        format!("U={}", shq(&site_user(name))),
        format!("NX_ID={}", shq(&site.get("id").text())),
        "if [ -e \"$B\" ] && ! { [ -f \"$B/.neximus-site\" ] && [ \"$(cat \"$B/.neximus-site\")\" = \"$NX_ID\" ]; }; then".into(),
        "  if [ -d \"$B\" ] && [ -z \"$(ls -A \"$B\" 2>/dev/null)\" ]; then :; else echo \"$B already exists and was not made by Neximus for this site. Pick another site name.\" >&2; exit 3; fi".into(),
        "fi".into(),
        "if id \"$U\" >/dev/null 2>&1; then".into(),
        "  case \"$(getent passwd \"$U\" | cut -d: -f5)\" in \"neximus site $NX_ID\"*) ;; *) echo \"The user $U exists and was not made by Neximus for this site. Pick another site name.\" >&2; exit 3;; esac".into(),
        "else".into(),
        "  NOLOGIN=$(command -v nologin || echo /bin/false)".into(),
        "  if command -v useradd >/dev/null 2>&1; then useradd --system --home-dir \"$B\" --no-create-home --shell \"$NOLOGIN\" --comment \"neximus site $NX_ID\" \"$U\"".into(),
        "  else adduser -S -D -H -h \"$B\" -s \"$NOLOGIN\" -g \"neximus site $NX_ID\" \"$U\" && addgroup -S \"$U\" 2>/dev/null; addgroup \"$U\" \"$U\" 2>/dev/null; true; fi || { echo \"Could not create the user $U.\" >&2; exit 4; }".into(),
        "fi".into(),
        "mkdir -p \"$B/releases\" \"$B/shared/.sessions\" \"$B/logs\" \"$B/run\" \"$B/tmp\" \"$B/.ssh\" || exit 4".into(),
        "printf %s \"$NX_ID\" > \"$B/.neximus-site\"".into(),
        "chmod 755 \"$B\" \"$B/releases\" \"$B/run\"".into(),
        "chown \"$U:$U\" \"$B/releases\" \"$B/shared\" \"$B/shared/.sessions\" \"$B/logs\" \"$B/tmp\" \"$B/.ssh\"".into(),
        "chmod 700 \"$B/.ssh\" \"$B/shared/.sessions\" \"$B/tmp\"".into(),
        // nginx writes the logs, PHP-FPM (as the site user) writes php-error.log
        "touch \"$B/logs/access.log\" \"$B/logs/error.log\" \"$B/logs/php-error.log\" && chown \"$U:$U\" \"$B/logs/php-error.log\"".into(),
    ];
    if !nginx_user.is_empty() {
        lines.push(format!("id {} >/dev/null 2>&1 && chown {} \"$B/logs/access.log\" \"$B/logs/error.log\" 2>/dev/null", shq(nginx_user), shq(nginx_user)));
    }
    // the first site has nothing to show yet
    lines.push("[ -e \"$B/current\" ] || { mkdir -p \"$B/releases/00000000-000000\" && printf \"<!doctype html><title>%s</title><p>Nothing deployed yet.</p>\\n\" \"$U\" > \"$B/releases/00000000-000000/index.html\" && ln -sfn \"$B/releases/00000000-000000\" \"$B/current\"; }".into());
    lines.push("echo NXOK".into());
    lines.join("\n")
}

fn reload_service(svc: &str) -> String {
    let q = shq(svc);
    format!("{{ systemctl reload {q} 2>/dev/null || rc-service {q} reload 2>/dev/null || systemctl restart {q} 2>/dev/null || rc-service {q} restart 2>/dev/null; }} >/dev/null && echo \"reloaded {svc}\" || echo \"warning: could not reload {svc}\" >&2")
}

fn prune_script_lines(keep: i64) -> String {
    [
        format!("NX_KEEP={}", if keep >= 1 { keep } else { 5 }.max(1)),
        "NX_CUR=$(basename \"$(readlink \"$B/current\" 2>/dev/null)\" 2>/dev/null)".into(),
        "ls -1 \"$B/releases\" | grep -E \"^[0-9]{8}-[0-9]{6}(-[0-9]+)?$\" | sort -r | tail -n +$((NX_KEEP + 1)) | while IFS= read -r nx_r; do".into(),
        "  [ \"$nx_r\" = \"$NX_CUR\" ] && continue".into(),
        "  rm -rf -- \"$B/releases/$nx_r\" && echo \"removed old release $nx_r\"".into(),
        "done".into(),
        "true".into(),
    ]
    .join("\n")
}

/// The deploy itself, after the new release folder was filled: shared paths, ownership, composer, build commands,
/// Laravel steps (with the maintenance page during migrations), the atomic switch of "current", the PHP-FPM reload
/// and the prune. On a failure before the switch the new release is deleted and the live one keeps serving.
pub fn finish_deploy_script(site: &J, release: &str, owner: Option<&str>, fpm_service: &str, php_cli: &str) -> R<String> {
    if !is_release(release) {
        return fail("Bad release name.");
    }
    let mut lines = prelude(site, owner);
    lines.extend([
        format!("R=\"$B/releases/{release}\""),
        "[ -d \"$R\" ] || { echo \"No release $R\" >&2; exit 2; }".into(),
        "NX_SWITCHED=0".into(),
        "NX_MAINT=0".into(),
        "nx_fail() { echo \"Deploy failed: $1\" >&2; [ \"$NX_MAINT\" = 1 ] && rm -f \"$B/.maintenance\"; [ \"$NX_SWITCHED\" = 0 ] && rm -rf \"$R\"; exit 1; }".into(),
        "mkdir -p \"$B/shared\"".into(),
    ]);
    for entry in site.get("shared").strs() {
        let is_dir = entry.ends_with('/');
        let p = entry.strip_suffix('/').unwrap_or(&entry);
        lines.push(format!("P={}", shq(p)));
        lines.push(if is_dir {
            "if [ ! -e \"$B/shared/$P\" ]; then mkdir -p \"$(dirname \"$B/shared/$P\")\"; if [ -d \"$R/$P\" ]; then cp -a \"$R/$P\" \"$B/shared/$P\"; else mkdir -p \"$B/shared/$P\"; fi; fi".into()
        } else {
            "if [ ! -e \"$B/shared/$P\" ] && [ -f \"$R/$P\" ] && [ ! -L \"$R/$P\" ]; then mkdir -p \"$(dirname \"$B/shared/$P\")\"; cp -a \"$R/$P\" \"$B/shared/$P\"; fi".into()
        });
        lines.push("rm -rf \"${R:?}/$P\"; mkdir -p \"$(dirname \"$R/$P\")\"; ln -sfn \"$B/shared/$P\" \"$R/$P\"".into());
        lines.push(format!("echo \"shared: $P{}\"", if is_dir { "/" } else { "" }));
    }
    lines.push("own \"$R\" \"$B/shared\"".into());
    lines.push("chmod -R u+rwX,go+rX \"$R\" 2>/dev/null; true".into());
    if site.get("composer").is_true() {
        lines.push(format!("if [ -f \"$R/composer.json\" ]; then echo \"$ composer install\"; command -v composer >/dev/null 2>&1 || nx_fail \"composer is not installed (Setup tab)\"; as_site \"$R\" {} || nx_fail \"composer install\"; fi", shq(&format!("{php_cli} \"$(command -v composer)\" install --no-dev --no-interaction --prefer-dist --optimize-autoloader 2>&1"))));
    }
    let build = site.get("buildCommands").as_str();
    if !build.is_empty() {
        lines.push("echo \"$ build commands\"".into());
        lines.push(format!("as_site \"$R\" {} || nx_fail \"the build commands\"", shq(&command_lines(build))));
    }
    let after = site.get("afterCommands").as_str();
    let maint = site.get("maintenanceOnDeploy").is_true();
    if site.get("preset").as_str() == "laravel" {
        let migrate = site.get("migrate").is_true();
        if maint && migrate {
            lines.push("touch \"$B/.maintenance\" && NX_MAINT=1 && echo \"maintenance page on\"".into());
        }
        if migrate {
            lines.push(format!("if [ -f \"$R/artisan\" ]; then echo \"$ php artisan migrate --force\"; as_site \"$R\" {} || nx_fail \"php artisan migrate\"; fi", shq(&format!("{php_cli} artisan migrate --force 2>&1"))));
        }
        if site.get("optimize").is_true() {
            lines.push(format!("if [ -f \"$R/artisan\" ]; then echo \"$ php artisan optimize\"; as_site \"$R\" {} || nx_fail \"php artisan config/route/view:cache\"; fi", shq(&format!("{php_cli} artisan config:cache 2>&1 && {php_cli} artisan route:cache 2>&1 && {php_cli} artisan view:cache 2>&1"))));
        }
    } else if maint && (!build.is_empty() || !after.is_empty()) {
        lines.push("touch \"$B/.maintenance\" && NX_MAINT=1 && echo \"maintenance page on\"".into());
    }
    // atomic: a new link next to "current", then renamed over it
    lines.push(format!("ln -sfn \"releases/{release}\" \"$B/.current.new\" && {{ mv -Tf \"$B/.current.new\" \"$B/current\" 2>/dev/null || {{ rm -f \"$B/current\" && mv -f \"$B/.current.new\" \"$B/current\"; }}; }} || nx_fail \"switching current\""));
    lines.push("NX_SWITCHED=1".into());
    lines.push(format!("echo \"current -> releases/{release}\""));
    if !after.is_empty() {
        lines.push("echo \"$ commands after deploy\"".into());
        lines.push(format!("as_site \"$B/current\" {} || echo \"warning: the commands after deploy failed (the new release is live)\" >&2", shq(&command_lines(after))));
    }
    if !fpm_service.is_empty() {
        lines.push(reload_service(fpm_service));
    }
    lines.push("[ \"$NX_MAINT\" = 1 ] && rm -f \"$B/.maintenance\" && echo \"maintenance page off\"".into());
    lines.push(prune_script_lines(site.get("keep").as_i64()));
    lines.push("echo NXOK".into());
    Ok(lines.join("\n"))
}

/// Points "current" at an existing release (rollback) and reloads PHP-FPM.
pub fn switch_script(site: &J, release: &str, owner: Option<&str>, fpm_service: &str) -> R<String> {
    if !is_release(release) {
        return fail("Bad release name.");
    }
    let mut lines = prelude(site, owner);
    lines.push(format!("[ -d \"$B/releases/{release}\" ] || {{ echo \"Release {release} is not on the server (any more).\" >&2; exit 2; }}"));
    lines.push(format!("ln -sfn \"releases/{release}\" \"$B/.current.new\" && {{ mv -Tf \"$B/.current.new\" \"$B/current\" 2>/dev/null || {{ rm -f \"$B/current\" && mv -f \"$B/.current.new\" \"$B/current\"; }}; }} || exit 1"));
    lines.push(format!("echo \"current -> releases/{release}\""));
    if !fpm_service.is_empty() {
        lines.push(reload_service(fpm_service));
    }
    lines.push("echo NXOK".into());
    Ok(lines.join("\n"))
}

/// Fills the new release from what was uploaded (tar from this PC, or the user's zip / tar archive).
pub fn unpack_script(site: &J, release: &str, upload: &str, owner: Option<&str>, zip: bool, strip: bool) -> R<String> {
    if !is_release(release) {
        return fail("Bad release name.");
    }
    if !re(r"^/tmp/neximus-upload\.[A-Za-z0-9]{6,}$").is_match(upload) {
        return fail("Bad upload.");
    }
    let extract = if zip {
        "if command -v unzip >/dev/null 2>&1; then unzip -q -o \"$U\" -d \"$R\"; elif command -v bsdtar >/dev/null 2>&1; then bsdtar -xf \"$U\" -C \"$R\"; elif command -v python3 >/dev/null 2>&1; then python3 -m zipfile -e \"$U\" \"$R\"; else echo \"Install unzip on the server to deploy a .zip.\" >&2; false; fi"
    } else {
        "tar -xf \"$U\" -C \"$R\" --no-same-owner"
    };
    let mut lines = prelude(site, owner);
    lines.extend([
        format!("R=\"$B/releases/{release}\""),
        format!("U={}", shq(upload)),
        "trap 'rm -f \"$U\"' EXIT".into(),
        "[ -e \"$R\" ] && { echo \"Release $R exists.\" >&2; exit 2; }".into(),
        "mkdir -p \"$R\" || exit 2".into(),
        format!("{{ {extract}; }} || {{ rm -rf \"$R\"; echo \"Unpacking failed.\" >&2; exit 1; }}"),
    ]);
    // an archive with one top folder (my-site/...) is unpacked from inside it
    if strip {
        lines.push("nx_n=$(ls -A \"$R\" | wc -l); nx_f=$(ls -A \"$R\" | head -n1); if [ \"$nx_n\" = 1 ] && [ -d \"$R/$nx_f\" ]; then mv \"$R/$nx_f\" \"$R.nxtop\" && rmdir \"$R\" && mv \"$R.nxtop\" \"$R\" && echo \"unpacked from its top folder $nx_f\"; fi".into());
    }
    lines.push("echo \"unpacked into $R\"".into());
    lines.push("echo NXOK".into());
    Ok(lines.join("\n"))
}

/// Clones the repository into the new release as the site user, with the site's deploy key.
pub fn git_script(site: &J, release: &str, owner: Option<&str>) -> R<String> {
    if !is_release(release) {
        return fail("Bad release name.");
    }
    let repo = site.get("repo").as_str();
    if repo.is_empty() {
        return fail("No repository set for this site.");
    }
    let base = base_of(site.get("name").as_str());
    let branch = site.get("branch").as_str();
    let ssh = format!("ssh -i {base}/.ssh/deploy_key -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile={base}/.ssh/known_hosts");
    let mut lines = prelude(site, owner);
    lines.extend([
        format!("R=\"$B/releases/{release}\""),
        "command -v git >/dev/null 2>&1 || { echo \"git is not installed on the server.\" >&2; exit 1; }".into(),
        "[ -e \"$R\" ] && { echo \"Release $R exists.\" >&2; exit 2; }".into(),
        "mkdir -p \"$R\" && own \"$R\"".into(),
        format!("echo \"$ git clone --depth 1 --branch {branch} {repo}\""),
        format!("as_site \"$B\" {} || {{ rm -rf \"$R\"; echo \"git clone failed: is the deploy key added to the repository, and the branch right?\" >&2; exit 1; }}", shq(&format!("GIT_SSH_COMMAND={} git clone --quiet --depth 1 --branch {} {} {} 2>&1", shq(&ssh), shq(branch), shq(repo), shq(&format!("releases/{release}"))))),
        format!("as_site \"$R\" {}", shq("git log -1 --format=\"commit %h %s (%an, %ar)\" 2>/dev/null")),
        "rm -rf \"$R/.git\"".into(),
        "echo NXOK".into(),
    ]);
    Ok(lines.join("\n"))
}

/// The site's deploy key: made once, as the site user; prints the public key.
pub fn deploy_key_script(site: &J, owner: Option<&str>) -> String {
    let mut lines = prelude(site, owner);
    lines.extend([
        "K=\"$B/.ssh/deploy_key\"".to_string(),
        "command -v ssh-keygen >/dev/null 2>&1 || { echo \"ssh-keygen is not installed on the server (openssh-client).\" >&2; exit 1; }".into(),
        format!("[ -f \"$K\" ] || as_site \"$B/.ssh\" {} || exit 1", shq(&format!("ssh-keygen -q -t ed25519 -N \"\" -C {} -f deploy_key", shq(&format!("neximus-{}", site.get("name").as_str()))))),
        "echo \"NXKEY $(cat \"$K.pub\")\"".into(),
    ]);
    lines.join("\n")
}

/// Releases, the live one, the maintenance flag and the deploy key of each site, in one call.
pub fn status_script(sites: &[J]) -> String {
    let mut lines = vec!["set -u".to_string()];
    for site in sites {
        let b = base_of(site.get("name").as_str());
        lines.extend([
            format!("echo \"@@SITE {}\"", site.get("id").text()),
            format!("if [ -f {} ]; then echo \"present=1\"; fi", shq(&format!("{b}/.neximus-site"))),
            format!("echo \"current=$(basename \"$(readlink {} 2>/dev/null)\" 2>/dev/null)\"", shq(&format!("{b}/current"))),
            format!("[ -f {} ] && echo \"maintenance=1\"", shq(&format!("{b}/.maintenance"))),
            format!("ls -1 {} 2>/dev/null | grep -E '^[0-9]{{8}}-[0-9]{{6}}(-[0-9]+)?$' | sed 's/^/release=/'", shq(&format!("{b}/releases"))),
            format!("[ -f {} ] && echo \"key=$(cat {})\"", shq(&format!("{b}/.ssh/deploy_key.pub")), shq(&format!("{b}/.ssh/deploy_key.pub"))),
            format!("echo \"size=$(du -sk {} 2>/dev/null | cut -f1)\"", shq(&b)),
        ]);
    }
    lines.push("true".into());
    lines.join("\n")
}

#[derive(Debug, Clone, Default)]
pub struct Runtime {
    pub present: bool,
    pub current: String,
    pub maintenance: bool,
    pub releases: Vec<String>,
    pub key: String,
    pub size_kb: Option<i64>,
}

pub fn parse_status(text: &str) -> HashMap<String, Runtime> {
    let mut out: HashMap<String, Runtime> = HashMap::new();
    let mut cur: Option<String> = None;
    let head = re(r"^@@SITE ([a-z0-9]+)$");
    for line in text.split('\n') {
        if let Some(m) = head.captures(line.trim()) {
            cur = Some(m[1].to_string());
            out.insert(m[1].to_string(), Runtime::default());
            continue;
        }
        let Some(id) = &cur else { continue };
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let r = out.get_mut(id).unwrap();
        match k {
            "present" => r.present = true,
            "current" => r.current = if is_release(v) || v == "00000000-000000" { v.to_string() } else { String::new() },
            "maintenance" => r.maintenance = true,
            "release" => r.releases.push(v.to_string()),
            "key" => r.key = v.trim().to_string(),
            "size" => r.size_kb = v.trim().parse().ok().filter(|n| *n != 0),
            _ => {}
        }
    }
    for r in out.values_mut() {
        r.releases.sort();
        r.releases.reverse();
    }
    out
}

/// What the PHP / database / composer side of a server looks like (run as root).
fn php_overview_script() -> String {
    format!(
        r#"
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
[ -f /etc/os-release ] && echo "distro=$(. /etc/os-release; echo "$ID")"
for v in {}; do
  n=$(echo $v | tr -d .)
  if [ -x /usr/sbin/php-fpm$v ]; then echo "fpm=$v|/usr/sbin/php-fpm$v|/etc/php/$v/fpm/pool.d|php$v-fpm|/usr/bin/php$v"; fi
  if [ -x /opt/remi/php$n/root/usr/sbin/php-fpm ]; then echo "fpm=$v|/opt/remi/php$n/root/usr/sbin/php-fpm|/etc/opt/remi/php$n/php-fpm.d|php$n-php-fpm|/opt/remi/php$n/root/usr/bin/php"; fi
  if [ -x /usr/sbin/php-fpm$n ]; then echo "fpm=$v|/usr/sbin/php-fpm$n|/etc/php$n/php-fpm.d|php-fpm$n|/usr/bin/php$n"; fi
done
for b in /usr/sbin/php-fpm /usr/bin/php-fpm; do
  if [ -x "$b" ]; then
    v=$("$b" -v 2>/dev/null | head -n1 | sed -n 's/^PHP \([0-9]*\.[0-9]*\).*/\1/p')
    d=/etc/php-fpm.d; [ -d /etc/php/php-fpm.d ] && d=/etc/php/php-fpm.d; [ -d /etc/php8/fpm/php-fpm.d ] && d=/etc/php8/fpm/php-fpm.d
    [ -n "$v" ] && echo "fpm=$v|$b|$d|php-fpm|$(command -v php || echo php)"
    break
  fi
done
nx_conf=/etc/nginx/nginx.conf
[ -f "$nx_conf" ] && echo "nginxuser=$(sed -n 's/^[[:space:]]*user[[:space:]]\{{1,\}}\([^[:space:];]*\).*/\1/p' "$nx_conf" | head -n1)"
for u in www-data nginx http; do id "$u" >/dev/null 2>&1 && {{ echo "nginxuserfallback=$u"; break; }}; done
command -v nginx >/dev/null 2>&1 && {{ nginx -V 2>&1 | grep -qi brotli && echo brotli=1; ls /usr/lib/nginx/modules/*brotli* /usr/lib64/nginx/modules/*brotli* /usr/share/nginx/modules/*brotli* >/dev/null 2>&1 && echo brotli=1; }}
command -v composer >/dev/null 2>&1 && echo "composer=$(composer --version 2>/dev/null | head -n1)"
command -v git >/dev/null 2>&1 && echo git=1
command -v unzip >/dev/null 2>&1 && echo unzip=1
if command -v mariadb >/dev/null 2>&1 || command -v mysql >/dev/null 2>&1; then
  M=$(command -v mariadb || command -v mysql)
  echo "db=$("$M" --version 2>/dev/null | head -n1)"
  "$M" -N -e 'SELECT 1' >/dev/null 2>&1 && echo dbroot=1
fi
true
"#,
        PHP_VERSIONS.join(" ")
    )
}

#[derive(Debug, Clone, Default)]
pub struct Fpm {
    pub version: String,
    pub bin: String,
    pub pool_dir: String,
    pub service: String,
    pub cli: String,
}

#[derive(Debug, Clone, Default)]
pub struct Php {
    pub distro: String,
    pub fpm: Vec<Fpm>,
    pub nginx_user: String,
    pub brotli: bool,
    pub composer: String,
    pub git: bool,
    pub unzip: bool,
    pub db_installed: bool,
    pub db_version: String,
    pub db_root: bool,
}

pub fn parse_php_overview(text: &str) -> Php {
    let mut fpm: Vec<Fpm> = Vec::new();
    let mut k: HashMap<String, String> = HashMap::new();
    for line in text.split('\n') {
        let l = line.trim();
        let Some((key, v)) = l.split_once('=') else { continue };
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        if key == "fpm" {
            let p: Vec<&str> = v.split('|').collect();
            let g = |i: usize| p.get(i).copied().unwrap_or("").to_string();
            if PHP_VERSIONS.contains(&g(0).as_str()) && !fpm.iter().any(|f| f.version == g(0)) {
                fpm.push(Fpm { version: g(0), bin: g(1), pool_dir: g(2), service: g(3), cli: if g(4).is_empty() { "php".into() } else { g(4) } });
            }
        } else {
            k.insert(key.to_string(), v.to_string());
        }
    }
    fpm.sort_by_key(|f| f.version.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>());
    let g = |key: &str| k.get(key).cloned().unwrap_or_default();
    let nu = g("nginxuser");
    let nginx_user = if re(r"^[a-z_][a-z0-9_-]{0,31}$").is_match(&nu) { nu } else if !g("nginxuserfallback").is_empty() { g("nginxuserfallback") } else { "www-data".into() };
    Php { distro: g("distro"), fpm, nginx_user, brotli: g("brotli") == "1", composer: g("composer"), git: g("git") == "1", unzip: g("unzip") == "1", db_installed: !g("db").is_empty(), db_version: g("db"), db_root: g("dbroot") == "1" }
}

/// Pool file for the site's PHP version, tested with that PHP-FPM, and rolled back when the test fails. Removes the
/// site's pools of other versions (a version change).
pub fn pool_script(site: &J, text: &str, fpms: &[Fpm]) -> R<String> {
    let version = site.get("php").get("version").text();
    let Some(target) = fpms.iter().find(|f| f.version == version) else {
        return fail(format!("PHP {version} (FPM) is not installed on this server. Install it in the Setup tab, or pick another version."));
    };
    let name = site.get("name").as_str();
    let file = format!("{}/{}.conf", target.pool_dir, pool_name(name));
    let mut lines = vec![
        "set -u".to_string(),
        SCRIPT_PATH.into(),
        format!("F={}", shq(&file)),
        "nx_B=$(mktemp) || exit 2".into(),
        "trap 'rm -f \"$nx_B\"' EXIT".into(),
        "if [ -f \"$F\" ]; then grep -q \"neximus-managed\" \"$F\" || { echo \"$F exists and was not written by Neximus.\" >&2; exit 3; }; cp -a \"$F\" \"$nx_B\"; nx_had=1; else nx_had=0; fi".into(),
        format!("mkdir -p {} && printf %s {} | base64 -d > \"$F.nxnew\" && chmod 644 \"$F.nxnew\" && mv -f \"$F.nxnew\" \"$F\" || exit 2", shq(&target.pool_dir), shq(&b64(text))),
        format!("if ! nx_out=$({} -t 2>&1); then if [ \"$nx_had\" = 1 ]; then cp -a \"$nx_B\" \"$F\"; else rm -f \"$F\"; fi; echo NXFAIL; printf \"%s\\n\" \"$nx_out\"; exit 3; fi", shq(&target.bin)),
        reload_service(&target.service),
    ];
    for f in fpms.iter().filter(|f| f.version != target.version) {
        let other = format!("{}/{}.conf", f.pool_dir, pool_name(name));
        lines.push(format!("if [ -f {} ] && grep -q \"neximus-managed\" {}; then rm -f {} && {}; fi", shq(&other), shq(&other), shq(&other), reload_service(&f.service)));
    }
    lines.push("echo NXOK".into());
    Ok(lines.join("\n"))
}

/// Removes a site from the server: its pools; with `files`, /var/www/<name> (only with our marker) and its user.
pub fn remove_site_script(site: &J, fpms: &[Fpm], files: bool) -> String {
    let name = site.get("name").as_str();
    let mut lines = vec!["set -u".to_string(), SCRIPT_PATH.into(), format!("B={}", shq(&base_of(name))), format!("U={}", shq(&site_user(name))), format!("NX_ID={}", shq(&site.get("id").text()))];
    for f in fpms {
        let file = format!("{}/{}.conf", f.pool_dir, pool_name(name));
        lines.push(format!("if [ -f {} ] && grep -q \"neximus-managed\" {}; then rm -f {} && {}; fi", shq(&file), shq(&file), shq(&file), reload_service(&f.service)));
    }
    if files {
        lines.extend([
            "if [ -d \"$B\" ]; then".to_string(),
            "  if [ -f \"$B/.neximus-site\" ] && [ \"$(cat \"$B/.neximus-site\")\" = \"$NX_ID\" ]; then rm -rf -- \"$B\" && echo \"removed $B\"; else echo \"$B was kept: it has no matching Neximus marker.\" >&2; fi".into(),
            "fi".into(),
            "if id \"$U\" >/dev/null 2>&1; then".into(),
            "  case \"$(getent passwd \"$U\" | cut -d: -f5)\" in \"neximus site $NX_ID\"*) (userdel \"$U\" 2>/dev/null || deluser \"$U\" 2>/dev/null) && echo \"removed user $U\";; *) echo \"user $U was kept: Neximus did not make it.\" >&2;; esac".into(),
            "fi".into(),
        ]);
    }
    lines.push("echo NXOK".into());
    lines.join("\n")
}

fn sql_quote(p: &str) -> String {
    p.replace('\\', "\\\\").replace('\'', "\\'")
}

/// SQL for a site's database and user; the password goes over stdin (never on a command line).
pub fn create_db_sql(db: &str, user: &str, password: &str) -> String {
    let pw = sql_quote(password);
    format!("CREATE DATABASE IF NOT EXISTS `{db}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;\nCREATE USER IF NOT EXISTS '{user}'@'localhost' IDENTIFIED BY '{pw}';\nALTER USER '{user}'@'localhost' IDENTIFIED BY '{pw}';\nGRANT ALL PRIVILEGES ON `{db}`.* TO '{user}'@'localhost';\nFLUSH PRIVILEGES;\n")
}

pub fn drop_db_sql(db: &str, user: &str) -> String {
    format!("DROP DATABASE IF EXISTS `{db}`;\nDROP USER IF EXISTS '{user}'@'localhost';\nFLUSH PRIVILEGES;\n")
}

pub fn site_log_path(site: &J, which: &str) -> R<String> {
    let b = base_of(site.get("name").as_str());
    Ok(match which {
        "access" => format!("{b}/logs/access.log"),
        "error" => format!("{b}/logs/error.log"),
        "php" => format!("{b}/logs/php-error.log"),
        "deploy" => format!("{b}/logs/deploy.log"),
        _ => return fail("Unknown log."),
    })
}

// ---------- the manager ----------

fn php_cache() -> &'static Mutex<HashMap<String, (Instant, Php)>> {
    static P: OnceLock<Mutex<HashMap<String, (Instant, Php)>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn busy() -> &'static Mutex<HashSet<String>> {
    static B: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn is_deploying(host: &str, site: &str) -> bool {
    busy().lock().contains(&format!("{host}:{site}"))
}

fn root(id: &str, script: &str, opts: Opts) -> R<Out> {
    let mut o = opts;
    if o.timeout.is_none() {
        o.timeout = Some(Duration::from_secs(120));
    }
    ng::root(id, script, o)
}

fn root_ok(id: &str, script: &str, opts: Opts) -> R<Out> {
    let res = root(id, script, opts)?;
    if res.code != 0 || (script.contains("echo NXOK") && !res.stdout.contains("NXOK")) {
        let why = if res.stdout.contains("NXFAIL") { res.stdout.split("NXFAIL").last().unwrap_or("").to_string() } else if !res.stderr.trim().is_empty() { res.stderr.clone() } else { res.stdout.clone() };
        let t = last_lines(&why, 10);
        return Err(Fail::Output(if t.is_empty() { format!("Failed (exit code {}).", res.code) } else { t }, format!("{}{}", res.stdout, res.stderr)));
    }
    Ok(res)
}

pub fn php_overview(id: &str, fresh: bool) -> R<Php> {
    if !fresh {
        if let Some((at, p)) = php_cache().lock().get(id) {
            if at.elapsed() < Duration::from_secs(30) {
                return Ok(p.clone());
            }
        }
    }
    let res = root(id, &php_overview_script(), Opts::default().secs(60))?;
    let p = parse_php_overview(&res.stdout);
    php_cache().lock().insert(id.to_string(), (Instant::now(), p.clone()));
    Ok(p)
}

fn forget(id: &str) {
    php_cache().lock().remove(id);
    ng::forget(id);
}

#[derive(Debug, Clone, Default)]
pub struct SitesOverview {
    pub server: ng::Overview,
    pub php: Php,
    pub php_installs: Vec<(String, String)>,
    pub db_install: String,
}

pub fn overview(id: &str, fresh: bool) -> R<SitesOverview> {
    let server = ng::overview(id, fresh)?;
    let php = php_overview(id, fresh)?;
    let php_installs = PHP_VERSIONS.iter().map(|v| (v.to_string(), php_install_command(&server.pkg, v, &php.distro).unwrap_or_default())).collect();
    let db_install = db_install(&server.pkg).to_string();
    Ok(SitesOverview { server, php, php_installs, db_install })
}

fn ready(id: &str) -> R<ng::Overview> {
    let o = ng::overview(id, false)?;
    if !o.installed {
        return fail("nginx is not installed on this server. Install it in the Setup tab.");
    }
    if !o.ready {
        return fail("Neximus is not set up in nginx on this server yet. Click \"Set up\" in the Setup tab (the same setup as the Proxy menu).");
    }
    Ok(o)
}

pub fn setup(id: &str) -> R<String> {
    let res = ng::setup(id)?;
    forget(id);
    Ok(res.message)
}

fn meta(id: &str) -> J {
    super::get_meta(&format!("sites:{id}"))
}

fn save_meta(id: &str, site_id: &str, patch: Option<J>) {
    let mut all = meta(id);
    match patch {
        None => {
            all.remove(site_id);
        }
        Some(p) => {
            let next = all.get(site_id).merge(&p);
            all.set(site_id, next);
        }
    }
    super::set_meta(&format!("sites:{id}"), &all);
}

pub fn has_db_password(id: &str, site_id: &str) -> bool {
    meta(id).get(site_id).get("dbPasswordEnc").truthy()
}

pub fn reveal_db_password(id: &str, site_id: &str) -> R<String> {
    let enc = meta(id).get(site_id).get("dbPasswordEnc").text();
    if enc.is_empty() {
        return fail("Neximus has no password for this site's database.");
    }
    crate::secrets::unprotect(&enc).map_err(|_| err(super::bar::UNDECRYPTABLE))
}

#[derive(Debug, Clone, Default)]
pub struct List {
    pub sites: Vec<(J, Option<Runtime>)>,
    pub certificates: Vec<Cert>,
    pub access_lists: Vec<(String, String)>,
}

pub fn list(id: &str) -> R<List> {
    ready(id)?;
    let all = ng::items(id)?;
    let sites: Vec<J> = all.iter().filter(|i| i.get("kind").as_str() == "site").cloned().collect();
    let status = if sites.is_empty() { HashMap::new() } else { parse_status(&root(id, &status_script(&sites), Opts::default().secs(60))?.stdout) };
    let certificates = ng::certificates(id).unwrap_or_default();
    Ok(List {
        sites: sites.into_iter().map(|s| {
            let rt = status.get(s.get("id").as_str()).cloned();
            (s, rt)
        }).collect(),
        certificates,
        access_lists: all.iter().filter(|i| i.get("kind").as_str() == "access").map(|a| (a.get("id").text(), a.get("name").text())).collect(),
    })
}

pub fn find_site(id: &str, site_id: &str) -> R<(J, Vec<J>)> {
    let all = ng::items(id)?;
    let wanted = ng::item_id(site_id)?;
    let Some(mut site) = all.iter().find(|i| i.get("kind").as_str() == "site" && i.get("id").text() == wanted).cloned() else { return fail("This site is gone. Refresh.") };
    site.remove("file");
    Ok((site, all))
}

fn nginx_text(id: &str, site: &J, all: &[J]) -> R<String> {
    let o = ng::overview(id, false)?;
    let php = php_overview(id, false)?;
    let cert = site.get("certificate").text();
    if !cert.is_empty() && !ng::certificates(id)?.iter().any(|c| c.id == cert) {
        return fail("That certificate is not on the server (any more). Pick another one.");
    }
    let lists: Vec<J> = all.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect();
    let access = |a: &str| lists.iter().find(|l| l.get("id").as_str() == a).cloned();
    site_config(site, &ng::Ctx { cert: &ng::cert_paths, access: &access, http2_on: o.http2_on, ipv6: o.ipv6, brotli: php.brotli })
}

/// Creates (existing None) or saves a site; returns (id, message).
pub fn save(id: &str, existing: Option<&str>, input: &J) -> R<(String, String)> {
    ready(id)?;
    let all = ng::items(id)?;
    let previous = match existing {
        Some(e) => {
            let wanted = ng::item_id(e)?;
            Some(all.iter().find(|i| i.get("kind").as_str() == "site" && i.get("id").text() == wanted).cloned().ok_or_else(|| err("This site is gone. Refresh."))?)
        }
        None => None,
    };
    let mut inp = input.clone();
    inp.set("database", previous.as_ref().map(|p| p.get("database").clone()).unwrap_or(J::Null));
    let site = normalize_site(&inp, previous.as_ref().map(|p| p.get("id").text()))?;
    let name = site.get("name").text();
    if let Some(p) = &previous {
        if p.get("name").text() != name {
            return fail("The site name cannot change: it is the site's folder and system user. Make a new site instead.");
        }
    } else if all.iter().any(|i| i.get("kind").as_str() == "site" && i.get("name").text() == name) {
        return fail(format!("There already is a site named {name}."));
    }
    let sid = site.get("id").text();
    ng::check_domains(&all, &site.get("domains").strs(), "site", &sid)?;
    let php = php_overview(id, false)?;
    if !site.get("php").is_null() {
        let v = site.get("php").get("version").text();
        if !php.fpm.iter().any(|f| f.version == v) {
            let installed = if php.fpm.is_empty() { String::new() } else { format!(" Installed: {}.", php.fpm.iter().map(|f| f.version.as_str()).collect::<Vec<_>>().join(", ")) };
            return fail(format!("PHP {v} (FPM) is not installed on this server.{installed} Install it in the Setup tab, or pick another version."));
        }
    }
    let text = nginx_text(id, &site, &all)?;
    root_ok(id, &ensure_site_script(&site, &php.nginx_user), Opts::default())?;
    if !site.get("php").is_null() {
        root_ok(id, &pool_script(&site, &pool_config(&site, &php.nginx_user)?, &php.fpm)?, Opts::default().secs(60))?;
    } else if previous.as_ref().is_some_and(|p| !p.get("php").is_null()) {
        root_ok(id, &remove_site_script(&site, &php.fpm, false), Opts::default())?;
    }
    let res = ng::save_item(id, &site, &text, vec![ng::Write::text(maintenance_page_path(), maintenance_page())], vec![])?;
    Ok((sid, format!("{} {name}: {}", if previous.is_some() { "Saved" } else { "Created" }, res.message)))
}

pub fn set_enabled(id: &str, site_id: &str, enabled: bool) -> R<String> {
    let (site, _) = find_site(id, site_id)?;
    let mut input = site.clone();
    input.set("phpVersion", site.get("php").get("version").clone());
    if let J::Obj(m) = site.get("php") {
        for (k, v) in m {
            input.set(k, v.clone());
        }
    }
    input.set("enabled", J::Bool(enabled));
    Ok(save(id, Some(&site.get("id").text()), &input)?.1)
}

pub fn remove(id: &str, site_id: &str, files: bool, database: bool) -> R<String> {
    ready(id)?;
    let (site, _) = find_site(id, site_id)?;
    let sid = site.get("id").text();
    if is_deploying(id, &sid) {
        return fail("A deploy of this site is running. Wait for it to finish.");
    }
    let mut steps = Vec::new();
    let db = site.get("database");
    if database && !db.is_null() {
        let (n, u) = (db.get("name").text(), db.get("user").text());
        root_ok(id, &format!("M=$(command -v mariadb || command -v mysql) || {{ echo \"No mysql client on the server.\" >&2; exit 1; }}\nprintf %s {} | base64 -d | \"$M\" && echo NXOK", shq(&b64(&drop_db_sql(&db_name(&n, "database name")?, &db_name(&u, "database user")?)))), Opts::default())?;
        steps.push(format!("dropped database {n}"));
    }
    let php = php_overview(id, false)?;
    root_ok(id, &remove_site_script(&site, &php.fpm, files), Opts::default())?;
    ng::remove_item(id, &site, vec![])?;
    save_meta(id, &sid, None);
    Ok(format!("Deleted {}{}{}.", site.get("name").text(), if files { ", its files and user" } else { " (its files in /var/www were kept)" }, if steps.is_empty() { String::new() } else { format!("; {}", steps.join(", ")) }))
}

pub fn maintenance(id: &str, site_id: &str, on: bool) -> R<String> {
    let (site, _) = find_site(id, site_id)?;
    let b = base_of(site.get("name").as_str());
    root_ok(id, &[format!("B={}", shq(&b)), format!("[ \"$(cat \"$B/.neximus-site\" 2>/dev/null)\" = {} ] || {{ echo \"$B is not this site.\" >&2; exit 2; }}", shq(&site.get("id").text())), if on { "touch \"$B/.maintenance\"".into() } else { "rm -f \"$B/.maintenance\"".into() }, "echo NXOK".into()].join("\n"), Opts::default())?;
    let name = site.get("name").text();
    Ok(if on { format!("{name} shows the maintenance page (HTTP 503).") } else { format!("{name} is back online.") })
}

fn php_of(site: &J, php: &Php) -> (String, String) {
    if site.get("php").is_null() {
        return (String::new(), "php".into());
    }
    let v = site.get("php").get("version").text();
    php.fpm.iter().find(|f| f.version == v).map(|f| (f.service.clone(), if f.cli.is_empty() { "php".into() } else { f.cli.clone() })).unwrap_or((String::new(), "php".into()))
}

fn format_size(n: u64) -> String {
    if n >= 1_048_576 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

/// Where a deploy takes its files from.
#[derive(Clone)]
pub enum Source {
    Local(String),
    Git,
    /// a local archive file, and whether it is a zip
    Upload(String, bool),
}

/// The files of a folder for a deploy, without the excluded patterns (legacy publish-nodes.js collect / globMatcher).
fn glob_matcher(patterns: &str) -> Option<regex::Regex> {
    let list: Vec<String> = patterns.lines().flat_map(|l| l.split(',').map(|p| p.trim().to_string()).collect::<Vec<_>>()).filter(|p| !p.is_empty()).collect();
    if list.is_empty() {
        return None;
    }
    let parts: Vec<String> = list
        .iter()
        .map(|pattern| {
            let anchored = pattern.starts_with('/');
            let p = pattern.trim_start_matches('/').trim_end_matches('/');
            let token = re(r"\*\*/?|\*|\?");
            let mut body = String::new();
            let mut last = 0;
            for m in token.find_iter(p) {
                body.push_str(&regex::escape(&p[last..m.start()]));
                body.push_str(match m.as_str() {
                    "**" | "**/" => ".*",
                    "*" => "[^/]*",
                    _ => "[^/]",
                });
                last = m.end();
            }
            body.push_str(&regex::escape(&p[last..]));
            if anchored || p.contains('/') { format!("^{body}(?:/.*)?$") } else { format!("(?:^|/){body}(?:/.*)?$") }
        })
        .collect();
    regex::Regex::new(&format!("(?i){}", parts.join("|"))).ok()
}

struct Entry {
    rel: String,
    full: std::path::PathBuf,
    dir: bool,
    size: u64,
    mtime: u64,
    exec: bool,
}

fn collect(root: &std::path::Path, exclude: &str) -> std::io::Result<Vec<Entry>> {
    let skip = glob_matcher(exclude);
    let mut out = Vec::new();
    fn walk(dir: &std::path::Path, rel: &str, skip: &Option<regex::Regex>, out: &mut Vec<Entry>) -> std::io::Result<()> {
        let mut entries: Vec<_> = crate::os::fs::read_dir(dir)?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for d in entries {
            let name = d.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if skip.as_ref().is_some_and(|s| s.is_match(&r)) {
                continue;
            }
            let ft = d.file_type()?;
            let meta = d.metadata()?;
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            if ft.nx_is_dir() {
                out.push(Entry { rel: r.clone(), full: d.path(), dir: true, size: 0, mtime, exec: false });
                walk(&d.path(), &r, skip, out)?;
            } else if ft.nx_is_file() {
                let exec = re(r"(?i)\.(sh|bash|py|pl)$").is_match(&name);
                out.push(Entry { rel: r, full: d.path(), dir: false, size: meta.len(), mtime, exec });
            }
        }
        Ok(())
    }
    walk(root, "", &skip, &mut out)?;
    Ok(out)
}

fn tar_header(name: &str, size: u64, mode: u32, mtime: u64, kind: u8) -> Vec<u8> {
    fn block(name: &[u8], size: u64, mode: u32, mtime: u64, kind: u8) -> [u8; 512] {
        let mut h = [0u8; 512];
        h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
        let oct = |v: u64, w: usize| format!("{v:0>width$o}\0", width = w - 1);
        h[100..108].copy_from_slice(oct(mode as u64, 8).as_bytes());
        h[108..116].copy_from_slice(oct(0, 8).as_bytes());
        h[116..124].copy_from_slice(oct(0, 8).as_bytes());
        h[124..136].copy_from_slice(oct(size, 12).as_bytes());
        h[136..148].copy_from_slice(oct(mtime, 12).as_bytes());
        h[148..156].copy_from_slice(b"        ");
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        h
    }
    let mut out = Vec::new();
    let long = name.len() > 100;
    let big = size > 0o77777777777;
    if long || big {
        let rec = |k: &str, v: &str| {
            let body = format!(" {k}={v}\n");
            let mut n = body.len() + 1;
            loop {
                let t = format!("{n}{body}");
                if t.len() == n {
                    return t;
                }
                n = t.len();
            }
        };
        let mut pax = String::new();
        if long {
            pax.push_str(&rec("path", name));
        }
        if big {
            pax.push_str(&rec("size", &size.to_string()));
        }
        out.extend_from_slice(&block(b"PaxHeader", pax.len() as u64, 0o644, mtime, b'x'));
        out.extend_from_slice(pax.as_bytes());
        out.extend(std::iter::repeat_n(0u8, (512 - pax.len() % 512) % 512));
    }
    out.extend_from_slice(&block(name.as_bytes(), if big { 0 } else { size }, mode, mtime, kind));
    out
}

/// A reader of the tar (gzipped when this machine has gzip) of `entries`; `sent` counts the file bytes read.
fn tar_reader(entries: Vec<Entry>, sent: std::sync::Arc<std::sync::atomic::AtomicU64>) -> R<Box<dyn Read + Send>> {
    let (mut w, r) = crate::os::posix::net::UnixStream::pair().map_err(|e| err(e.to_string()))?;
    std::thread::spawn(move || {
        use std::io::Write;
        for e in entries {
            if e.dir {
                if w.write_all(&tar_header(&format!("{}/", e.rel), 0, 0o755, e.mtime, b'5')).is_err() {
                    return;
                }
                continue;
            }
            let Ok(mut f) = crate::os::fs::File::open(&e.full) else { return };
            if w.write_all(&tar_header(&e.rel, e.size, if e.exec { 0o755 } else { 0o644 }, e.mtime, b'0')).is_err() {
                return;
            }
            let mut left = e.size;
            let mut buf = vec![0u8; 65536];
            while left > 0 {
                let n = match f.read(&mut buf[..(left.min(65536)) as usize]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if w.write_all(&buf[..n]).is_err() {
                    return;
                }
                left -= n as u64;
                sent.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            }
            if left > 0 {
                return; // the file changed while it was read: the tar stays incomplete and unpacking fails
            }
            let pad = ((512 - e.size % 512) % 512) as usize;
            if w.write_all(&vec![0u8; pad]).is_err() {
                return;
            }
        }
        let _ = w.write_all(&[0u8; 1024]);
    });
    if crate::agents::which("gzip").is_none() {
        return Ok(Box::new(r));
    }
    #[cfg(unix)]
    let stdin = crate::os::process::Stdio::from(crate::os::posix::fd::OwnedFd::from(r));
    // (Windows: a socket cannot be a program's stdin; a thread carries the bytes)
    #[cfg(windows)]
    let stdin = crate::os::process::Stdio::piped();
    let mut child = crate::os::process::Command::new("gzip").args(["-6", "-c"]).stdin(stdin).stdout(crate::os::process::Stdio::piped()).stderr(crate::os::process::Stdio::null()).spawn().map_err(|e| err(e.to_string()))?;
    #[cfg(windows)]
    if let Some(mut to) = child.stdin.take() {
        let mut r = r;
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut r, &mut to);
        });
    }
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Box::new(out))
}

/// Runs one deploy; `log` gets everything that happens. Returns the release.
pub fn run_deploy(id: &str, site: &J, source: &Source, log: &dyn Fn(&str)) -> R<String> {
    let sid = site.get("id").text();
    let key = format!("{id}:{sid}");
    if !busy().lock().insert(key.clone()) {
        return fail(format!("A deploy of {} is already running.", site.get("name").text()));
    }
    struct Done(String);
    impl Drop for Done {
        fn drop(&mut self) {
            busy().lock().remove(&self.0);
        }
    }
    let _done = Done(key);
    let name = site.get("name").text();
    let mut release = release_name(super::now_ms());
    let php = php_overview(id, false)?;
    root_ok(id, &ensure_site_script(site, &php.nginx_user), Opts::default())?;
    let status = parse_status(&root(id, &status_script(std::slice::from_ref(site)), Opts::default())?.stdout).remove(&sid);
    if status.is_some_and(|s| s.releases.contains(&release)) {
        release = format!("{release}-1");
    }
    let owner = site_user(&name);
    log(&format!("Deploying {name} ({}) as release {release}\n", preset(site.get("preset").as_str()).label));
    let fill = match source {
        Source::Local(folder) => {
            let folder = if folder.trim().is_empty() { site.get("localFolder").text() } else { folder.trim().to_string() };
            if folder.is_empty() {
                return fail("Pick the folder on this PC to deploy from (site settings > Deploy).");
            }
            let build = site.get("buildDir").text();
            let dir = if build.is_empty() { std::path::PathBuf::from(&folder) } else { std::path::Path::new(&folder).join(&build) };
            if !dir.nx_is_dir() {
                return fail(format!("Folder not found on this PC: {}{}", dir.display(), if build.is_empty() { "" } else { " (did the build run?)" }));
            }
            let entries = collect(&dir, site.get("exclude").as_str()).map_err(|e| err(format!("Could not read {}: {e}", dir.display())))?;
            let files = entries.iter().filter(|e| !e.dir).count();
            let total: u64 = entries.iter().map(|e| e.size).sum();
            log(&format!("Sending {files} files ({}) from {}\n", format_size(total), dir.display()));
            let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let mut reader = tar_reader(entries, sent.clone())?;
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (d2, s2) = (done.clone(), sent.clone());
            let logger = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
            let lg = logger.clone();
            let ticker = std::thread::spawn(move || {
                while !d2.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(2));
                    if !d2.load(std::sync::atomic::Ordering::Relaxed) {
                        lg.lock().push(format!("  {} / {}\n", format_size(s2.load(std::sync::atomic::Ordering::Relaxed)), format_size(total)));
                    }
                }
            });
            let up = std::thread::scope(|scope| {
                let h = scope.spawn(|| host::upload(id, &mut reader, Duration::from_secs(30 * 60)));
                while !h.is_finished() {
                    std::thread::sleep(Duration::from_millis(300));
                    for l in logger.lock().drain(..) {
                        log(&l);
                    }
                }
                h.join().unwrap_or_else(|_| fail("The upload failed."))
            });
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = ticker.join();
            let tmp = up?;
            unpack_script(site, &release, &tmp, Some(&owner), false, false)?
        }
        Source::Git => {
            if site.get("repo").as_str().is_empty() {
                return fail("This site has no git repository set (site settings > Deploy).");
            }
            git_script(site, &release, Some(&owner))?
        }
        Source::Upload(file, zip) => {
            let mut f = crate::os::fs::File::open(file).map_err(|e| err(format!("{file}: {e}")))?;
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            log(&format!("Uploading {} ({})\n", std::path::Path::new(file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), format_size(size)));
            let tmp = host::upload(id, &mut f, Duration::from_secs(30 * 60))?;
            unpack_script(site, &release, &tmp, Some(&owner), *zip, true)?
        }
    };
    let filled = root(id, &fill, Opts::default().secs(30 * 60))?;
    log(&format!("{}{}", filled.stdout.replacen("NXOK\n", "", 1).replace("NXOK", ""), filled.stderr));
    if filled.code != 0 || !filled.stdout.contains("NXOK") {
        let t = last_lines(if filled.stderr.trim().is_empty() { &filled.stdout } else { &filled.stderr }, 6);
        return fail(if t.is_empty() { "Filling the release failed.".into() } else { t });
    }
    let (fpm, cli) = php_of(site, &php);
    let finish = root(id, &finish_deploy_script(site, &release, Some(&owner), &fpm, &cli)?, Opts::default().secs(60 * 60))?;
    log(&format!("{}{}", finish.stdout.replacen("NXOK\n", "", 1).replace("NXOK", ""), finish.stderr));
    if finish.code != 0 || !finish.stdout.contains("NXOK") {
        let t = last_lines(if finish.stderr.trim().is_empty() { &finish.stdout } else { &finish.stderr }, 6);
        return fail(if t.is_empty() { "The deploy failed.".into() } else { t });
    }
    log(&format!("\nDone: {name} now serves release {release}.\n"));
    Ok(release)
}

/// Appends a deploy's output to the site's logs/deploy.log on the server (best effort).
fn keep_log(id: &str, site: &J, text: &str) {
    let (y, m, d, h, mi, s) = super::utc_parts(super::now_ms());
    let head = format!("===== {y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z =====\n");
    let body = b64(&format!("{head}{}\n", ng::tail_chars(text, 200_000)));
    if let Ok(f) = site_log_path(site, "deploy") {
        let _ = root(id, &format!("F={}\n[ -d \"$(dirname \"$F\")\" ] && printf %s {} | base64 -d >> \"$F\"; tail -c 2000000 \"$F\" > \"$F.nx\" 2>/dev/null && mv -f \"$F.nx\" \"$F\"; true", shq(&f), shq(&body)), Opts::default());
    }
}

/// A deploy as a job: its output grows while it runs.
pub fn deploy(id: &str, site: &J, source: Source) -> R<Job> {
    let host = id.to_string();
    let s = site.clone();
    Ok(start_job(id, &format!("Deploy {}", site.get("name").text()), "", move |log: JobLog| {
        let l = log.clone();
        let res = run_deploy(&host, &s, &source, &move |t| l.log(t));
        match res {
            Ok(release) => {
                keep_log(&host, &s, &log.output());
                Ok((log.output(), release))
            }
            Err(e) => {
                log.log(&format!("\n{e}\n"));
                keep_log(&host, &s, &log.output());
                Err(match e {
                    Fail::Sudo(m) => Fail::Sudo(m),
                    other => Fail::Output(other.to_string(), log.output()),
                })
            }
        }
    }))
}

pub fn rollback(id: &str, site_id: &str, release: &str) -> R<String> {
    let (site, _) = find_site(id, site_id)?;
    let sid = site.get("id").text();
    let status = parse_status(&root(id, &status_script(std::slice::from_ref(&site)), Opts::default())?.stdout).remove(&sid).unwrap_or_default();
    if !status.present {
        return fail("This site has no folder on the server yet. Deploy it first.");
    }
    let target = if release.is_empty() { previous_release(&status.releases, &status.current).unwrap_or_default() } else { release.to_string() };
    if target.is_empty() || !is_release(&target) {
        return fail("There is no older release to go back to.");
    }
    if !status.releases.contains(&target) {
        return fail(format!("Release {target} is not on the server (any more)."));
    }
    let php = php_overview(id, false)?;
    let (fpm, _) = php_of(&site, &php);
    let res = root_ok(id, &switch_script(&site, &target, Some(&site_user(&site.get("name").text())), &fpm)?, Opts::default())?;
    keep_log(id, &site, &format!("rollback: current -> releases/{target}\n{}", res.stdout));
    Ok(format!("{} now serves release {target}.", site.get("name").text()))
}

pub fn deploy_key(id: &str, site_id: &str) -> R<String> {
    let (site, _) = find_site(id, site_id)?;
    let php = php_overview(id, false)?;
    root_ok(id, &ensure_site_script(&site, &php.nginx_user), Opts::default())?;
    let res = root(id, &deploy_key_script(&site, Some(&site_user(&site.get("name").text()))), Opts::default())?;
    let key = res.stdout.lines().find_map(|l| l.strip_prefix("NXKEY ")).map(|k| k.trim().to_string()).filter(|k| k.starts_with("ssh-ed25519 ") && k.split_whitespace().count() >= 3);
    key.ok_or_else(|| {
        let t = last_lines(if res.stderr.trim().is_empty() { &res.stdout } else { &res.stderr }, 6);
        err(if t.is_empty() { "Could not make the deploy key.".to_string() } else { t })
    })
}

/// Makes the site's database and user (a new random password each time); returns the message.
pub fn create_database(id: &str, site_id: &str, name: &str, user: &str) -> R<String> {
    let (site, all) = find_site(id, site_id)?;
    let php = php_overview(id, true)?;
    if !php.db_installed {
        return fail("MariaDB / MySQL is not installed on this server. Install it in the Setup tab.");
    }
    if !php.db_root {
        return fail("Neximus cannot reach MariaDB / MySQL as root without a password (unix socket login) on this server. Create the database by hand, or allow root socket login.");
    }
    let fallback = site.get("name").text().replace('-', "_");
    let db = db_name(if name.trim().is_empty() { &fallback } else { name }, "database name")?;
    let u = db_name(if user.trim().is_empty() { &fallback } else { user }, "database user")?;
    let password: String = super::b64_bytes(&super::random_bytes(18)).chars().filter(|c| !"+/=".contains(*c)).take(24).collect();
    let script = [
        "set -u",
        "nx_in=$(mktemp) && chmod 600 \"$nx_in\" || exit 2",
        "trap 'rm -f \"$nx_in\"' EXIT",
        "while IFS= read -r nx_l; do [ \"$nx_l\" = NXSTDIN ] && break; done",
        "cat > \"$nx_in\"",
        "M=$(command -v mariadb || command -v mysql) || { echo \"No mysql client on the server.\" >&2; exit 1; }",
        "base64 -d \"$nx_in\" | \"$M\" || exit 1",
        "echo NXOK",
    ]
    .join("\n");
    root_ok(id, &script, Opts::default().secret(format!("{}\n", b64(&create_db_sql(&db, &u, &password)))))?;
    let enc = crate::secrets::protect(&password).map_err(err)?;
    save_meta(id, &site.get("id").text(), Some(J::obj().with("dbPasswordEnc", J::Str(enc))));
    // the site remembers its database (on its meta line), so deleting the site can offer to drop it
    let d = site.get("database");
    if d.get("name").text() != db || d.get("user").text() != u {
        let mut next = site.clone();
        next.set("database", J::obj().with("name", J::Str(db.clone())).with("user", J::Str(u.clone())));
        let text = nginx_text(id, &next, &all)?;
        ng::save_item(id, &next, &text, vec![ng::Write::text(maintenance_page_path(), maintenance_page())], vec![])?;
    }
    Ok(format!("Database {db} and user {u}@localhost are ready. The password is stored encrypted on this PC: click \"Show password\" to see it."))
}

pub fn log(id: &str, site: &J, which: &str, lines: u32) -> R<String> {
    let n = lines.clamp(20, 2000);
    let res = root(id, &format!("tail -n {n} {} 2>&1", shq(&site_log_path(site, which)?)), Opts::default().secs(30))?;
    Ok(ng::tail_chars(&format!("{}{}", res.stdout, res.stderr), 400_000))
}

/// The install command of PHP `version`, composer or MariaDB.
pub fn install_command(o: &SitesOverview, what: &str, version: &str) -> R<(String, String)> {
    let cmd = match what {
        "php" => {
            if !PHP_VERSIONS.contains(&version) {
                return fail("Pick a PHP version.");
            }
            o.php_installs.iter().find(|(v, _)| v == version).map(|(_, c)| c.clone()).unwrap_or_default()
        }
        "composer" => COMPOSER_INSTALL.to_string(),
        "db" => o.db_install.clone(),
        _ => return fail(format!("Unknown install \"{what}\".")),
    };
    if cmd.is_empty() {
        return fail(format!("Neximus does not know how to install this with {}. Install it by hand.", if o.server.pkg.is_empty() { "this package manager" } else { &o.server.pkg }));
    }
    let title = match what {
        "php" => format!("Install PHP {version}"),
        "db" => "Install MariaDB".into(),
        _ => "Install composer".into(),
    };
    Ok((title, cmd))
}

pub fn install(id: &str, what: &str, version: &str) -> R<Job> {
    let o = overview(id, true)?;
    let (title, cmd) = install_command(&o, what, version)?;
    let host = id.to_string();
    let c = cmd.clone();
    Ok(start_job(id, &title, &cmd, move |_| {
        let res = root(&host, &format!("{c} 2>&1"), Opts::default().secs(1800))?;
        forget(&host);
        let output = ng::tail_chars(&format!("$ {c}\n{}{}", res.stdout, res.stderr), 400_000);
        if res.code != 0 {
            return Err(Fail::Output(format!("The install failed (exit code {}).", res.code), output));
        }
        Ok((output, String::new()))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploy_archive_lists_with_tar() {
        let dir = std::env::temp_dir().join(format!("nx-sites-tar-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("assets/css")).unwrap();
        crate::os::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        crate::os::fs::write(dir.join("index.html"), "<h1>hi</h1>").unwrap();
        crate::os::fs::write(dir.join("assets/css/site.css"), "body{}").unwrap();
        crate::os::fs::write(dir.join("node_modules/x/a.js"), "x").unwrap();
        crate::os::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        crate::os::fs::write(dir.join("run.sh"), "#!/bin/sh").unwrap();
        let long = "a".repeat(120);
        crate::os::fs::write(dir.join(&long), "long name").unwrap();
        let entries = collect(&dir, DEFAULT_EXCLUDE).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
        assert!(!names.iter().any(|n| n.starts_with("node_modules") || *n == ".env"));
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut r = tar_reader(entries, sent).unwrap();
        let mut data = Vec::new();
        r.read_to_end(&mut data).unwrap();
        let out = host::run_local("tar", &["-tvzf", "-"], Some(&data), Duration::from_secs(20))
            .or_else(|_| host::run_local("tar", &["-tvf", "-"], Some(&data), Duration::from_secs(20)))
            .unwrap();
        assert_eq!(out.code, 0, "{}", out.stderr);
        for n in ["index.html", "assets/css/site.css", "run.sh", long.as_str()] {
            assert!(out.stdout.contains(n), "{n} missing from:\n{}", out.stdout);
        }
        assert!(out.stdout.lines().any(|l| l.contains("run.sh") && l.starts_with("-rwxr-xr-x")));
        let _ = crate::os::fs::remove_dir_all(&dir);
        assert!(glob_matcher("/dist\n*.log, build/**").unwrap().is_match("dist/a.js"));
        assert!(!glob_matcher("/dist").unwrap().is_match("src/dist"));
        assert!(glob_matcher("*.log").unwrap().is_match("a/b/c.log"));
    }

    #[test]
    fn local_host_probe() {
        // read-only: uname, id, hostname, date as the user (no sudo)
        let id = host::LOCAL;
        host::connect(id, None, None).unwrap();
        let info = host::info(id).unwrap();
        assert!(!info.user.is_empty() && info.local);
        let out = host::sh(id, "echo nx-$((1+1))", Opts::default()).unwrap();
        assert_eq!(out.stdout.trim(), "nx-2");
        let fed = host::sh(id, "while IFS= read -r l; do [ \"$l\" = NXSTDIN ] && break; done; cat", Opts::default().secret("s3cret\n".into())).unwrap();
        assert_eq!(fed.stdout, "s3cret\n");
        host::disconnect(id);
    }
}
