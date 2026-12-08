//! The Proxy menu's core against a real server: the SSH test container of scripts/test/proxy-p1 (sshd as PID 1,
//! nginx and OpenResty as plain processes, a fake `docker` with an nginx box whose config is mounted from the
//! server, and a mock Nginx Proxy Manager API on 127.0.0.1:81). Run it with scripts/test/proxy-p1/run.sh, which
//! sets NX_P1_SSH_PORT / NX_P1_SSH_KEY and the test data folders.
use super::json::J;
use super::nginx as ng;
use super::proxy as px;
use super::{host, ssh};

const ID: &str = "nxtest-proxy-p1";

fn sh(cmd: &str) -> String {
    ng::root(ID, cmd, host::Opts::default()).map(|o| format!("{}{}", o.stdout, o.stderr)).unwrap_or_else(|e| format!("ERR {e}"))
}

fn target(t: &str) {
    px::update_settings(ID, px::SettingsInput { target: Some(t.into()), ..Default::default() }).unwrap();
}

fn host_by_domain(items: &px::Items, d: &str) -> J {
    items.hosts.iter().find(|h| h.get("domains").strs().contains(&d.to_string()) || h.get("raw").text().contains(d)).cloned().unwrap_or_else(|| panic!("no host for {d}: {:?}", items.hosts.iter().map(|h| h.get("domains").strs()).collect::<Vec<_>>()))
}

/// `nginx -s reload` only signals: the new workers take over a moment later, so an answer is awaited a little.
fn settle(want: &str, get: impl Fn() -> String) -> String {
    let mut got = get();
    for _ in 0..30 {
        if got == want {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        got = get();
    }
    got
}

fn code(hostname: &str, port: u16, want: &str) -> String {
    settle(want, || sh(&format!("curl -s -o /dev/null -w '%{{http_code}}' -H 'Host: {hostname}' http://127.0.0.1:{port}/")).trim().to_string())
}

fn body(hostname: &str, port: u16, want: &str) -> String {
    settle(want, || sh(&format!("curl -s -H 'Host: {hostname}' http://127.0.0.1:{port}/")).trim().to_string())
}

const SHOP: &str = "# shop: written by hand\nserver {\n    listen 80;\n    server_name shop.example.test;   # the shop\n    location / {\n        proxy_pass http://127.0.0.1:3000;\n        proxy_set_header Host $host;\n    }\n}\n\nserver {\n    listen 80;\n    server_name old.example.test;\n    return 301 https://shop.example.test$request_uri;\n}\n\nserver {\n    listen 80;\n    server_name api.example.test;\n    location /v1 { proxy_pass http://127.0.0.1:4000; }\n    location / { return 404; }\n}\n";

#[test]
#[ignore]
fn proxy_core_live() {
    let port: u16 = std::env::var("NX_P1_SSH_PORT").expect("NX_P1_SSH_PORT").parse().unwrap();
    let key = std::env::var("NX_P1_SSH_KEY").expect("NX_P1_SSH_KEY");
    let data = crate::store::data_dir();
    assert!(std::env::var("NEXIMUS_DATA").is_ok() && !data.to_string_lossy().contains(".local/share/neximus"), "run with the test data folders");
    let server = ssh::Server { id: ID.into(), name: "proxy test".into(), host: "127.0.0.1".into(), port: Some(port), username: "root".into(), identity_file: key, ..Default::default() };
    match host::connect(ID, Some(server.clone()), None) {
        Ok(_) => {}
        Err(super::Fail::HostKey(k)) => {
            host::connect(ID, Some(server), Some(k.fingerprint)).unwrap();
        }
        Err(e) => panic!("connect: {e}"),
    }
    // fixtures: a hand-written site file (a symlink, like sites-enabled usually is)
    sh(&format!("printf %s {} | base64 -d > /etc/nginx/sites-available/shop && ln -sfn /etc/nginx/sites-available/shop /etc/nginx/sites-enabled/shop && nginx -s reload", super::shq(&super::b64(SHOP))));

    // ----- detection -----
    let d = px::detected(ID, true).unwrap();
    let ids: Vec<String> = d.found.iter().map(|f| f.target.id()).collect();
    println!("found: {ids:?}, ports {:?}", d.ports);
    for want in ["nginx@host", "openresty@host", "nginx@docker:web-nginx", "npm@docker:my-npm"] {
        assert!(ids.contains(&want.to_string()), "{want} missing");
    }
    assert_eq!(d.ports[&80], "nginx@host");
    assert_eq!(d.ports[&443], "nginx@docker:web-nginx");
    assert!(d.get("npm@docker:my-npm").unwrap().conflicts.contains(&"nginx@host".to_string()));
    assert!(d.get("openresty@host").unwrap().target.running);
    let web = d.get("nginx@docker:web-nginx").unwrap();
    assert!(web.usable, "{}", web.why);
    assert_eq!(web.target.conf, "/etc/nginx-box/nginx.conf");
    assert_eq!(px::chosen(ID).unwrap().id(), "nginx@docker:web-nginx", "443 decides");
    let j = d.to_json(px::chosen_id(ID, &d).as_deref());
    assert_eq!(j.get("chosen").text(), "nginx@docker:web-nginx");
    assert!(j.get("installable").strs().contains(&"caddy".to_string()));

    // ----- nginx on the server: external server blocks -----
    target("nginx@host");
    let it = px::items(ID).unwrap();
    assert_eq!(it.target, "nginx@host");
    assert!(it.warnings.is_empty(), "{:?}", it.warnings);
    let shop = host_by_domain(&it, "shop.example.test");
    assert_eq!((shop.get("origin").text(), shop.get("editable").text(), shop.get("kind").text()), ("external".into(), "form".into(), "proxy".into()));
    assert_eq!(shop.get("file").text(), "/etc/nginx/sites-enabled/shop");
    let old = host_by_domain(&it, "old.example.test");
    assert_eq!((old.get("kind").text(), old.get("editable").text()), ("redirect".into(), "form".into()));
    let api = host_by_domain(&it, "api.example.test");
    assert_eq!(api.get("editable").text(), "raw");
    assert!(it.hosts.iter().any(|h| h.get("file").text() == "/etc/nginx/sites-enabled/default"), "the default site shows too");
    assert_eq!(code("www.shop.example.test", 80, "200"), "200", "before: the default site answers");

    // a form edit changes only server_name and proxy_pass, in place (symlink, comments kept), and reloads
    let mut input = shop.clone();
    input.set("domains", J::Arr(vec![J::s("shop.example.test"), J::s("www.shop.example.test")]));
    input.set("forwardPort", J::n(3001.0));
    let msg = px::save(ID, "proxy", Some(&shop.get("id").text()), &input).unwrap();
    println!("form edit: {msg}");
    let file = sh("cat /etc/nginx/sites-available/shop");
    assert!(file.contains("server_name shop.example.test www.shop.example.test;   # the shop"), "{file}");
    assert!(file.contains("proxy_pass http://127.0.0.1:3001;") && file.contains("# shop: written by hand") && file.contains("proxy_set_header Host $host;"));
    assert_eq!(sh("[ -L /etc/nginx/sites-enabled/shop ] && echo link").trim(), "link");
    assert_eq!(code("www.shop.example.test", 80, "502"), "502", "after: proxied (nothing on 3001), so nginx reloaded");
    assert!(sh("ls /var/backups/neximus-nginx").contains("-shop"));

    // a raw edit replaces exactly that block
    let it = px::items(ID).unwrap();
    let api = host_by_domain(&it, "api.example.test");
    let new_raw = api.get("raw").text().replace("4000", "4001").replace("location / { return 404; }", "location / { return 404; } # edited as text");
    let raw_input = J::obj().with("raw", J::Str(new_raw.clone())).with("original", api.get("raw").clone()).with("rawEdit", J::Bool(true)).with("origin", J::s("external"));
    px::save(ID, "proxy", Some(&api.get("id").text()), &raw_input).unwrap();
    let file = sh("cat /etc/nginx/sites-available/shop");
    assert!(file.contains(&new_raw) && file.contains("old.example.test"), "{file}");

    // a config nginx refuses: nothing changes, the message is nginx's
    let before = sh("md5sum < /etc/nginx/sites-available/shop");
    let it = px::items(ID).unwrap();
    let api = host_by_domain(&it, "api.example.test");
    let bad = J::obj().with("raw", J::Str(api.get("raw").text().replace("listen 80;", "listen 80;\n    bogus_directive on;"))).with("original", api.get("raw").clone()).with("rawEdit", J::Bool(true)).with("origin", J::s("external"));
    let err = px::save(ID, "proxy", Some(&api.get("id").text()), &bad).unwrap_err().to_string();
    println!("refused: {err}");
    assert!(err.contains("bogus_directive") && err.contains("put back"), "{err}");
    assert_eq!(sh("md5sum < /etc/nginx/sites-available/shop"), before);
    // changed on the server since it was loaded
    sh("sed -i 's/4001/4002/' /etc/nginx/sites-available/shop");
    let stale = J::obj().with("raw", J::Str(new_raw.replace("4001", "4005"))).with("original", J::Str(new_raw.clone())).with("rawEdit", J::Bool(true)).with("origin", J::s("external"));
    let err = px::save(ID, "proxy", Some(&api.get("id").text()), &stale).unwrap_err().to_string();
    assert!(err.contains("changed on the server"), "{err}");

    // the dry run: nginx's own test, nothing stays
    let before = sh("md5sum < /etc/nginx/sites-available/shop");
    let it = px::items(ID).unwrap();
    let api = host_by_domain(&it, "api.example.test");
    let at = (api.get("file").text(), api.get("blockIndex").text().parse::<usize>().unwrap());
    let (ok, out) = px::raw_check(ID, &api.get("raw").text().replace("4002", "4100"), Some((&at.0, at.1))).unwrap();
    assert!(ok, "{out}");
    let (ok, out) = px::raw_check(ID, &api.get("raw").text().replace("listen 80;", "listen 80; nope_directive 1;"), Some((&at.0, at.1))).unwrap();
    assert!(!ok && out.contains("nope_directive"), "{out}");
    let (ok, out) = px::raw_check(ID, "server { listen 80; server_name", None).unwrap();
    assert!(!ok, "{out}");
    assert_eq!(sh("md5sum < /etc/nginx/sites-available/shop"), before);

    // switched off (commented out between markers) and on again
    let it = px::items(ID).unwrap();
    let old = host_by_domain(&it, "old.example.test");
    let before = sh("cat /etc/nginx/sites-available/shop");
    px::set_enabled(ID, "redirect", &old.get("id").text(), false).unwrap();
    let off = sh("cat /etc/nginx/sites-available/shop");
    assert!(off.contains(super::nginxconf::OFF_BEGIN) && off.contains("#     return 301"), "{off}");
    let it = px::items(ID).unwrap();
    let old2 = host_by_domain(&it, "old.example.test");
    assert_eq!(old2.get("id").text(), old.get("id").text());
    assert!(!old2.get("enabled").is_true());
    px::set_enabled(ID, "redirect", &old.get("id").text(), true).unwrap();
    assert_eq!(sh("cat /etc/nginx/sites-available/shop"), before);

    // Neximus's own hosts next to them; a domain an external block serves is refused
    println!("setup: {}", px::setup(ID).unwrap());
    let err = px::save(ID, "proxy", None, &J::parse(r#"{"domains":["shop.example.test"],"forwardHost":"127.0.0.1","forwardPort":5000}"#).unwrap()).unwrap_err().to_string();
    assert!(err.contains("already served by a server block in /etc/nginx/sites-enabled/shop"), "{err}");
    px::save(ID, "static", None, &J::parse(r#"{"domains":["files.example.test"],"root":"/var/www/html","index":"index.nginx-debian.html"}"#).unwrap()).unwrap();
    assert_eq!(code("files.example.test", 80, "200"), "200");
    let it = px::items(ID).unwrap();
    let files = host_by_domain(&it, "files.example.test");
    assert!(files.get("origin").is_null() && files.get("kind").text() == "static" && files.get("engine").text() == "nginx");
    assert!(!it.hosts.iter().any(|h| h.get("origin").as_str() == "external" && h.get("file").text().contains("/neximus/")), "Neximus's own files are not external");
    let err = px::save(ID, "dead", None, &J::parse(r#"{"domains":["lua.example.test"],"lua":{"content":"ngx.say('x')"}}"#).unwrap()).unwrap_err().to_string();
    assert!(err.contains("Lua blocks need OpenResty"), "{err}");

    // removed with a copy kept
    let api = host_by_domain(&it, "api.example.test");
    px::remove(ID, "proxy", &api.get("id").text()).unwrap();
    assert!(!sh("cat /etc/nginx/sites-available/shop").contains("api.example.test"));
    assert!(sh("cat /var/backups/neximus-nginx/*-shop").contains("api.example.test"));

    // ----- nginx in a container: files through the mount, test and reload through `docker exec` -----
    target("nginx@docker:web-nginx");
    let it = px::items(ID).unwrap();
    let boxed = host_by_domain(&it, "box.example.test");
    assert_eq!(boxed.get("file").text(), "/etc/nginx-box/conf.d/app.conf");
    assert_eq!(boxed.get("editable").text(), "form");
    let raw = "server {\n    listen 8080;\n    server_name box.example.test;\n    location / {\n        return 200 \"box-v2\";\n    }\n}";
    px::save(ID, "proxy", Some(&boxed.get("id").text()), &J::obj().with("raw", J::s(raw)).with("original", boxed.get("raw").clone()).with("rawEdit", J::Bool(true))).unwrap();
    assert!(sh("cat /srv/box/nginx/conf.d/app.conf").contains("box-v2"));
    assert_eq!(body("box.example.test", 8080, "box-v2"), "box-v2", "the box reloaded through docker exec");
    let before = sh("md5sum < /srv/box/nginx/conf.d/app.conf");
    let it = px::items(ID).unwrap();
    let boxed = host_by_domain(&it, "box.example.test");
    let err = px::save(ID, "proxy", Some(&boxed.get("id").text()), &J::obj().with("raw", J::s(raw.replace("return 200", "bogus_box on;\n        return 200"))).with("original", boxed.get("raw").clone()).with("rawEdit", J::Bool(true))).unwrap_err().to_string();
    assert!(err.contains("put back"), "{err}");
    assert_eq!(sh("md5sum < /srv/box/nginx/conf.d/app.conf"), before);
    println!("box setup: {}", px::setup(ID).unwrap());
    assert!(sh("cat /srv/box/nginx/conf.d/neximus.conf").contains("include /etc/nginx-box/neximus/http/*.conf;"));
    px::save(ID, "dead", None, &J::parse(r#"{"domains":["boxhost.example.test"]}"#).unwrap()).unwrap();
    assert!(sh("ls /srv/box/nginx/neximus/http/").contains("dead-"));
    let dump = sh("docker exec web-nginx sh -c 'nginx -T' 2>/dev/null");
    assert!(dump.contains("boxhost.example.test") && dump.contains("include /etc/nginx-box/neximus/snippets/acme.conf;"), "{}", super::last_lines(&dump, 30));
    let it = px::items(ID).unwrap();
    assert!(host_by_domain(&it, "boxhost.example.test").get("origin").is_null());

    // ----- an existing Nginx Proxy Manager -----
    assert!(px::npm_connect(ID, "admin@test.invalid", "wrong", "").is_err());
    assert_eq!(px::npm_connect(ID, "admin@test.invalid", "secret-pass-1", "").unwrap().unwrap(), "admin@test.invalid");
    assert_eq!(px::chosen(ID).unwrap().id(), "npm@docker:my-npm");
    let it = px::items(ID).unwrap();
    assert_eq!(it.engine, "npm");
    let app = host_by_domain(&it, "app.example.test");
    assert_eq!(app.get("forwardPort").text(), "3000");
    assert_eq!(it.certificates.len(), 1);
    px::save(ID, "proxy", None, &J::parse(r#"{"domains":["new.example.test"],"forwardHost":"10.0.0.6","forwardPort":8080}"#).unwrap()).unwrap();
    assert_eq!(px::items(ID).unwrap().hosts.len(), 2);
    assert!(px::log(ID, "error", 50).unwrap().contains("[my-npm]"));

    // ----- bulk (WP-B3): several hosts in ONE transaction, Neximus's and existing blocks, or all put back -----
    target("nginx@host");
    px::save(ID, "proxy", None, &J::parse(r#"{"domains":["b1.example.test"],"forwardHost":"127.0.0.1","forwardPort":5001}"#).unwrap()).unwrap();
    px::save(ID, "dead", None, &J::parse(r#"{"domains":["b2.example.test"]}"#).unwrap()).unwrap();
    assert_eq!(code("b2.example.test", 80, "404"), "404");
    let it = px::items(ID).unwrap();
    let key = |d: &str| {
        let h = host_by_domain(&it, d);
        (h.get("kind").text(), h.get("id").text())
    };
    let shop_before = sh("cat /etc/nginx/sites-available/shop");
    // two existing blocks of one file, two of Neximus's, and one that is gone: all off in one go
    let items = vec![key("b1.example.test"), key("b2.example.test"), key("shop.example.test"), key("old.example.test"), ("proxy".to_string(), "0123456789ab".to_string())];
    let res = px::bulk(ID, px::BulkOp::Off, &items).unwrap();
    println!("bulk off: {res:?}");
    assert!(res[..4].iter().all(|r| r.as_ref().is_ok_and(|m| m.contains("reloaded once"))), "{res:?}");
    assert!(res[4].as_ref().is_err_and(|e| e.contains("gone")), "{res:?}");
    let off = sh("cat /etc/nginx/sites-available/shop");
    assert_eq!(off.matches(super::nginxconf::OFF_BEGIN).count(), 2, "{off}");
    assert_ne!(code("b2.example.test", 80, "200"), "404", "b2 is off: the default site answers");
    let it2 = px::items(ID).unwrap();
    assert!(!host_by_domain(&it2, "b1.example.test").get("enabled").is_true());
    // again off: nothing to do, still ok
    let res = px::bulk(ID, px::BulkOp::Off, &items[..2]).unwrap();
    assert!(res.iter().all(|r| r.as_ref().is_ok_and(|m| m.contains("off already"))), "{res:?}");
    // on again: the file is as it was
    let res = px::bulk(ID, px::BulkOp::On, &items[..4]).unwrap();
    assert!(res.iter().all(|r| r.is_ok()), "{res:?}");
    assert_eq!(sh("cat /etc/nginx/sites-available/shop"), shop_before);
    assert_eq!(code("b2.example.test", 80, "404"), "404");
    // a block nginx refuses in the same run: nothing changes, every staged host fails with nginx's message
    sh("printf 'server {\n    listen 80;\n    server_name broken.example.test;\n    return 200;\n}\n' > /etc/nginx/sites-enabled/broken && nginx -s reload");
    let it = px::items(ID).unwrap();
    let broken = host_by_domain(&it, "broken.example.test");
    let bkey = (broken.get("kind").text(), broken.get("id").text());
    px::bulk(ID, px::BulkOp::Off, &[bkey.clone(), items[0].clone()]).unwrap();
    sh("sed -i 's/return 200;/return 200; bogus_bulk on;/' /etc/nginx/sites-enabled/broken");
    let before_off = sh("ls /etc/nginx/neximus/http/; md5sum < /etc/nginx/sites-enabled/broken");
    let res = px::bulk(ID, px::BulkOp::On, &[bkey.clone(), items[0].clone()]).unwrap();
    println!("bulk refused: {res:?}");
    assert!(res.iter().all(|r| r.as_ref().is_err_and(|e| e.contains("bogus_bulk"))), "{res:?}");
    assert_eq!(sh("ls /etc/nginx/neximus/http/; md5sum < /etc/nginx/sites-enabled/broken"), before_off, "all put back");
    // delete: Neximus's files go, the existing block is cut (a copy kept)
    let res = px::bulk(ID, px::BulkOp::Delete, &[bkey, items[0].clone(), items[1].clone()]).unwrap();
    assert!(res.iter().all(|r| r.is_ok()), "{res:?}");
    let it = px::items(ID).unwrap();
    assert!(!it.hosts.iter().any(|h| h.get("domains").strs().iter().any(|d| d.starts_with("b1.") || d.starts_with("b2.") || d.starts_with("broken."))));
    assert!(sh("cat /var/backups/neximus-nginx/*-broken").contains("broken.example.test"));
    sh("rm -f /etc/nginx/sites-enabled/broken; nginx -s reload");

    // ----- old settings: mode only -----
    super::set_meta(&format!("proxy:{ID}"), &J::parse(r#"{"mode":"native"}"#).unwrap());
    assert_eq!(px::chosen(ID).unwrap().id(), "nginx@host");
    super::set_meta(&format!("proxy:{ID}"), &J::parse(r#"{"mode":"npm"}"#).unwrap());
    assert_eq!(px::chosen(ID).unwrap().id(), "npm@docker:my-npm");
    super::set_meta(&format!("proxy:{ID}"), &J::parse(r#"{"mode":"native","target":"caddy@host"}"#).unwrap());
    assert_eq!(px::chosen(ID).unwrap().id(), "nginx@docker:web-nginx", "a saved target that is gone: chosen by itself");

    // ----- OpenResty: Neximus's include in its http block, Lua per host -----
    // the server's nginx gives port 80 to OpenResty (both want it; in real life one of them is stopped)
    // (the pretend container's nginx shares this network too: it goes as well, its tests are done)
    sh("kill $(cat /run/nginx.pid) $(cat /run/nginx-box.pid); sleep 1");
    target("openresty@host");
    println!("openresty setup: {}", px::setup(ID).unwrap());
    assert!(sh("cat /usr/local/openresty/nginx/conf/nginx.conf").contains("include /usr/local/openresty/nginx/conf/neximus/http/*.conf; # neximus-include"));
    px::save(ID, "dead", None, &J::parse(r#"{"domains":["lua.example.test"],"lua":{"access":"ngx.header['X-Lua'] = 'yes'","content":"ngx.say(\"hello from lua {}\")"}}"#).unwrap()).unwrap();
    assert_eq!(body("lua.example.test", 80, "hello from lua {}"), "hello from lua {}");
    assert!(sh("curl -sI -H 'Host: lua.example.test' http://127.0.0.1/").contains("X-Lua: yes"));
    let it = px::items(ID).unwrap();
    let lua = host_by_domain(&it, "lua.example.test");
    assert_eq!(lua.get("lua").get("content").text(), "ngx.say(\"hello from lua {}\")");
    assert_eq!(lua.get("engine").text(), "openresty");
    assert!(sh("ls /usr/local/openresty/nginx/logs/").contains("neximus-"));
    let file = sh("cat /usr/local/openresty/nginx/conf/neximus/http/dead-*.conf");
    assert!(file.contains("access_by_lua_block {") && file.contains("content_by_lua_block {") && file.contains("/usr/local/openresty/nginx/conf/neximus/snippets/acme.conf"), "{file}");
    // the default server block of OpenResty's nginx.conf shows as an external item (inside http of the main file)
    assert!(it.hosts.iter().any(|h| h.get("file").text() == "/usr/local/openresty/nginx/conf/nginx.conf"));
    sh("openresty -s stop; sleep 1; nginx; /usr/sbin/nginx -c /etc/nginx-box/nginx.conf");
    host::disconnect(ID);
}
