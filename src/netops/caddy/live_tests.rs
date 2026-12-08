//! The Caddy engine against a real caddy on an SSH test server (scripts/test/caddy-live.sh starts it and runs
//! this): a saved server of the test data, the host's Caddyfile, and a pretend container through a fake docker.
use super::*;
use super::super::host;
use super::super::ssh::Server;
use super::super::target::{Engine, Mount};

const ID: &str = "nxtest-caddy";

fn connect() {
    let port: u16 = std::env::var("NX_CADDY_PORT").expect("NX_CADDY_PORT").parse().unwrap();
    let key = std::env::var("NX_CADDY_KEY").expect("NX_CADDY_KEY");
    // a saved server of the TEST data, read back through the store like the app does
    let store = crate::store::Store::open().unwrap();
    store.put("servers", ID, &serde_json::json!({"id": ID, "name": "nxtest caddy", "host": "127.0.0.1", "port": port, "username": "root", "identityFile": key}));
    let v = store.items("servers").into_iter().find(|s| s["id"] == ID).unwrap();
    let server = Server::from_json(&v);
    match host::connect(ID, Some(server.clone()), None) {
        Err(Fail::HostKey(k)) => {
            host::connect(ID, Some(server), Some(k.fingerprint)).unwrap();
        }
        other => {
            other.unwrap();
        }
    }
}

fn sh(cmd: &str) -> String {
    let o = host::sh(ID, cmd, Opts::root()).unwrap();
    format!("{}{}", o.stdout, o.stderr)
}

fn file(path: &str) -> String {
    host::sh(ID, &format!("cat {path}"), Opts::root()).unwrap().stdout
}

/// An HTTP/1.0 request to caddy on the server (bash's /dev/tcp: the image has no curl).
fn http(port: u16, host_name: &str, auth: Option<&str>) -> String {
    let auth = auth.map(|a| format!("Authorization: Basic {}\\r\\n", b64(a))).unwrap_or_default();
    sh(&format!("bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}; printf \"GET / HTTP/1.0\\r\\nHost: {host_name}\\r\\n{auth}\\r\\n\" >&3; timeout 5 cat <&3'"))
}

fn host_target() -> Target {
    Target { engine: Engine::Caddy, place: Place::Host, bin: "caddy".into(), conf: "/etc/caddy/Caddyfile".into(), running: true, ..Default::default() }
}

fn box_target() -> Target {
    Target {
        engine: Engine::Caddy,
        place: Place::Container {
            runtime: "docker".into(),
            name: "nxtest-caddy-box".into(),
            image: "caddy:2".into(),
            mounts: vec![Mount { host: "/srv/caddyc/conf".into(), container: "/etc/caddyc".into() }, Mount { host: "/srv/caddyc/data".into(), container: "/data".into() }],
        },
        bin: "caddy".into(),
        conf: "/etc/caddyc/Caddyfile".into(),
        running: true,
        ..Default::default()
    }
}

fn host_of(items: &CaddyItems, domain: &str) -> J {
    items.hosts.iter().find(|h| h.get("domains").strs().first().map(String::as_str) == Some(domain)).unwrap_or_else(|| panic!("no host {domain} in {:?}", items.hosts.iter().map(|h| h.get("domains").text()).collect::<Vec<_>>())).clone()
}

fn self_signed(domain: &str) -> (String, String) {
    use openssl::{asn1::Asn1Time, hash::MessageDigest, pkey::PKey, rsa::Rsa, x509::{extension::SubjectAlternativeName, X509NameBuilder, X509}};
    let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", domain).unwrap();
    let name = name.build();
    let mut b = X509::builder().unwrap();
    b.set_version(2).unwrap();
    b.set_subject_name(&name).unwrap();
    b.set_issuer_name(&name).unwrap();
    b.set_pubkey(&key).unwrap();
    b.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
    b.set_not_after(&Asn1Time::days_from_now(90).unwrap()).unwrap();
    let san = SubjectAlternativeName::new().dns(domain).build(&b.x509v3_context(None, None)).unwrap();
    b.append_extension(san).unwrap();
    b.sign(&key, MessageDigest::sha256()).unwrap();
    (String::from_utf8(b.build().to_pem().unwrap()).unwrap(), String::from_utf8(key.private_key_to_pem_pkcs8().unwrap()).unwrap())
}

fn wait_job(id: &str) -> Job {
    let mut j = proxy::job(id).unwrap();
    for _ in 0..240 {
        if j.state != "running" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        j = proxy::job(id).unwrap();
    }
    j
}

#[test]
#[ignore]
fn caddy_live() {
    connect();
    let t = host_target();
    let conf = "/etc/caddy/Caddyfile";

    // ---- overview and the list
    let o = overview(ID, &t).unwrap();
    println!("overview: {}", o.stringify());
    assert!(o.get("installed").is_true() && o.get("running").is_true());
    assert!(!o.get("importLine").is_true());
    assert!(!o.get("cloudflare").is_true());
    assert_eq!(o.get("basicAuth").as_str(), "basicauth");
    assert!(o.get("storage").strs().contains(&"/var/lib/caddy/.local/share/caddy".to_string()), "{}", o.get("storage").text());
    let items0 = items(ID, &t).unwrap();
    assert!(items0.errors.is_empty(), "{:?}", items0.errors);
    assert_eq!(items0.hosts.len(), 6);
    assert_eq!(host_of(&items0, "proxy.test").get("editable").as_str(), "form");
    assert_eq!(host_of(&items0, "old.test").get("kind").as_str(), "redirect");
    assert_eq!(host_of(&items0, "static.test").get("kind").as_str(), "static");
    assert_eq!(host_of(&items0, "api.test").get("editable").as_str(), "raw");
    assert_eq!(host_of(&items0, "plain.test").get("tls").as_str(), "off");
    assert_eq!(items0.access_lists.len(), 1);
    assert!(items0.certificates.iter().any(|c| c.id == "caddy:local/proxy.test" && c.provider == "internal" && c.expires.is_some() && c.domains == vec!["proxy.test"]), "{:?}", items0.certificates);
    assert!(http(80, "plain.test", Some("bob:bobpw")).contains("backend ok"));

    // ---- edit a form item: only that block changes
    let before = file(conf);
    let mut p = host_of(&items0, "proxy.test");
    p.set("forwardPort", J::n(3001));
    let msg = save(ID, &t, "proxy", Some(&p.get("id").text()), &p).unwrap();
    assert!(msg.contains("reloaded"), "{msg}");
    let after = file(conf);
    assert_eq!(after, before.replace("reverse_proxy 127.0.0.1:3000", "reverse_proxy 127.0.0.1:3001"));
    // the same id again: the block changed since, so nothing is written
    let stale = save(ID, &t, "proxy", Some(&p.get("id").text()), &p).unwrap_err().to_string();
    assert!(stale.contains("changed on the server"), "{stale}");

    // ---- edit a raw item
    let items1 = items(ID, &t).unwrap();
    let mut api = host_of(&items1, "api.test");
    let raw = api.get("raw").text().replace("respond \"api\" 200", "respond \"api two\" 200");
    api.set("raw", J::Str(raw.clone()));
    assert!(check_raw(ID, &t, &raw).unwrap().0);
    assert!(check_raw_for(ID, &t, Some(&api.get("id").text()), &raw).unwrap().0);
    save(ID, &t, "proxy", Some(&api.get("id").text()), &api).unwrap();
    assert!(file(conf).contains("respond \"api two\" 200"));

    // ---- a broken block: caddy validate refuses it, the file is put back, caddy keeps serving
    let items2 = items(ID, &t).unwrap();
    let mut api = host_of(&items2, "api.test");
    let bad = api.get("raw").text().replace("import common", "bogus_directive on");
    let (ok, out) = check_raw(ID, &t, &bad).unwrap();
    assert!(!ok && out.contains("bogus_directive"), "{out}");
    let before = file(conf);
    api.set("raw", J::Str(bad));
    let e = save(ID, &t, "proxy", Some(&api.get("id").text()), &api).unwrap_err();
    println!("refused: {e}");
    assert!(e.to_string().contains("Caddy refused") && e.to_string().contains("bogus_directive"), "{e}");
    assert_eq!(file(conf), before);
    assert!(http(80, "plain.test", Some("bob:bobpw")).contains("backend ok"));
    // two blocks are refused as one
    let mut two = api.clone();
    two.set("raw", J::s("a.test {\n\trespond 404\n}\nb.test {\n\trespond 404\n}"));
    assert!(save(ID, &t, "proxy", Some(&api.get("id").text()), &two).unwrap_err().to_string().contains("exactly one site block"));

    // ---- Neximus's own items: an access list, hosts of each kind
    let acl = ng::normalize_access(&J::obj().with("name", J::s("team")).with("users", J::Arr(vec![J::obj().with("username", J::s("ann")).with("password", J::s("annpw"))])), None).unwrap();
    save(ID, &t, "access", None, &acl).unwrap();
    let items3 = items(ID, &t).unwrap();
    let list = items3.access_lists.iter().find(|l| l.get("origin").as_str() == "neximus").unwrap().clone();
    let list_id = list.get("id").text();
    assert!(file(conf).contains(IMPORT_LINE), "the import line is added with the first item");
    let proxy_in = J::obj().with("domains", J::s("acl.test")).with("forwardHost", J::s("127.0.0.1")).with("forwardPort", J::n(8081)).with("tls", J::s("off")).with("accessList", J::Str(list_id.clone()));
    let msg = save(ID, &t, "proxy", None, &proxy_in).unwrap();
    assert!(msg.contains("reloaded"), "{msg}");
    assert!(http(80, "acl.test", None).contains("401"));
    assert!(http(80, "acl.test", Some("ann:annpw")).contains("backend ok"));
    assert!(http(80, "acl.test", Some("ann:wrong")).contains("401"));
    save(ID, &t, "redirect", None, &J::obj().with("domains", J::s("go.test")).with("redirectTo", J::s("target.test")).with("tls", J::s("off")).with("code", J::n(308))).unwrap();
    let go = http(80, "go.test", None);
    assert!(go.contains("308") && go.contains("Location: http://target.test/"), "{go}");
    save(ID, &t, "static", None, &J::obj().with("domains", J::s("files.test")).with("root", J::s("/srv/www/static")).with("tls", J::s("off"))).unwrap();
    assert!(http(80, "files.test", None).contains("static ok"));
    save(ID, &t, "dead", None, &J::obj().with("domains", J::s("dead.test")).with("tls", J::s("internal"))).unwrap();
    // one domain, one host
    let dup = save(ID, &t, "dead", None, &J::obj().with("domains", J::s("proxy.test"))).unwrap_err().to_string();
    assert!(dup.contains("already served"), "{dup}");
    let items4 = items(ID, &t).unwrap();
    let ours: Vec<&J> = items4.hosts.iter().filter(|h| h.get("origin").as_str() == "neximus").collect();
    assert_eq!(ours.len(), 4);
    let acl_host = host_of(&items4, "acl.test");
    assert_eq!(acl_host.get("accessList").text(), list_id);
    assert_eq!(file(conf).matches(IMPORT_LINE).count(), 1, "the import line only once");
    // an access list in use stays
    assert!(remove(ID, &t, "access", &list_id).unwrap_err().to_string().contains("is used by"));
    // a new user; ann's hash stays when her password is left empty
    let mut list2 = list.clone();
    list2.set("users", J::Arr(vec![J::obj().with("username", J::s("ann")).with("password", J::s("")), J::obj().with("username", J::s("cy")).with("password", J::s("cypw"))]));
    save(ID, &t, "access", Some(&list_id), &list2).unwrap();
    assert!(http(80, "acl.test", Some("ann:annpw")).contains("backend ok"));
    assert!(http(80, "acl.test", Some("cy:cypw")).contains("backend ok"));

    // ---- switch off and on: Neximus's item (.off file) and an external block (commented out)
    let id = acl_host.get("id").text();
    set_enabled(ID, &t, "proxy", &id, false).unwrap();
    assert!(sh(&format!("ls /etc/caddy/neximus/proxy-{id}.caddy.off")).contains(".off"));
    assert!(!http(80, "acl.test", Some("ann:annpw")).contains("backend ok"));
    assert_eq!(host_of(&items(ID, &t).unwrap(), "acl.test").get("enabled"), &J::Bool(false));
    set_enabled(ID, &t, "proxy", &id, true).unwrap();
    assert!(http(80, "acl.test", Some("ann:annpw")).contains("backend ok"));
    let before = file(conf);
    let plain = host_of(&items(ID, &t).unwrap(), "plain.test");
    set_enabled(ID, &t, "proxy", &plain.get("id").text(), false).unwrap();
    assert!(file(conf).contains(DISABLED_BEGIN));
    assert!(!http(80, "plain.test", Some("bob:bobpw")).contains("backend ok"));
    let plain_off = host_of(&items(ID, &t).unwrap(), "plain.test");
    assert_eq!(plain_off.get("enabled"), &J::Bool(false));
    set_enabled(ID, &t, "proxy", &plain_off.get("id").text(), true).unwrap();
    assert_eq!(file(conf), before, "switched on again: the same text");

    // ---- the external block's users: a new password for bob (bcrypt through caddy hash-password)
    let items5 = items(ID, &t).unwrap();
    let ext_list = items5.access_lists.iter().find(|l| l.get("origin").as_str() == "external").unwrap().clone();
    let mut l2 = ext_list.clone();
    l2.set("users", J::Arr(vec![J::obj().with("username", J::s("bob")).with("password", J::s("newbob"))]));
    save(ID, &t, "access", Some(&ext_list.get("id").text()), &l2).unwrap();
    assert!(http(80, "plain.test", Some("bob:newbob")).contains("backend ok"));
    assert!(!http(80, "plain.test", Some("bob:bobpw")).contains("backend ok"));
    // the host saved in the form keeps its basic_auth block
    let mut plain = host_of(&items(ID, &t).unwrap(), "plain.test");
    assert_eq!(plain.get("editable").as_str(), "form");
    plain.set("hostHeader", J::Bool(true));
    save(ID, &t, "proxy", Some(&plain.get("id").text()), &plain).unwrap();
    assert!(http(80, "plain.test", Some("bob:newbob")).contains("backend ok"));
    assert!(file(conf).contains("header_up Host {upstream_hostport}"));

    // ---- an uploaded certificate, used by a host
    let (cert, key) = self_signed("cert.test");
    let msg = upload_certificate(ID, &t, "certtest", &cert, &key).unwrap();
    assert!(msg.contains("Uploaded certtest"), "{msg}");
    let certs = certificates(ID, &t).unwrap();
    assert!(certs.iter().any(|c| c.id == "custom:certtest" && c.domains == vec!["cert.test"]), "{certs:?}");
    save(ID, &t, "dead", None, &J::obj().with("domains", J::s("cert.test")).with("certificate", J::s("custom:certtest"))).unwrap();
    let ch = host_of(&items(ID, &t).unwrap(), "cert.test");
    assert_eq!(ch.get("tls").as_str(), "custom");
    assert!(delete_certificate(ID, &t, "custom:certtest").unwrap_err().to_string().contains("used by"));
    remove(ID, &t, "dead", &ch.get("id").text()).unwrap();
    delete_certificate(ID, &t, "custom:certtest").unwrap();
    assert!(delete_certificate(ID, &t, "caddy:local/proxy.test").is_err());

    // ---- the Cloudflare DNS challenge needs a token and the module (Debian's caddy has none)
    let dns_in = J::obj().with("domains", J::s("*.dns.test")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("tls", J::s("dns"));
    proxy::update_settings(ID, proxy::SettingsInput { cloudflare_token: Some(String::new()), ..Default::default() }).unwrap();
    let e = save(ID, &t, "proxy", None, &dns_in).unwrap_err().to_string();
    assert!(e.contains("Cloudflare API token"), "{e}");
    proxy::update_settings(ID, proxy::SettingsInput { cloudflare_token: Some("x".repeat(40)), ..Default::default() }).unwrap();
    let e = save(ID, &t, "proxy", None, &dns_in).unwrap_err().to_string();
    assert!(e.contains("no Cloudflare DNS module"), "{e}");

    // ---- removing: an external block and Neximus's items
    let before = file(conf);
    let old = host_of(&items(ID, &t).unwrap(), "old.test");
    remove(ID, &t, "redirect", &old.get("id").text()).unwrap();
    let after = file(conf);
    assert!(!after.contains("old.test") && after.contains("static.test {") && after.len() < before.len());
    for h in items(ID, &t).unwrap().hosts.iter().filter(|h| h.get("origin").as_str() == "neximus") {
        remove(ID, &t, h.get("kind").as_str(), &h.get("id").text()).unwrap();
    }
    remove(ID, &t, "access", &list_id).unwrap();
    assert_eq!(sh("ls /etc/caddy/neximus/*.caddy* 2>/dev/null | wc -l").trim(), "0");
    assert!(overview(ID, &t).unwrap().get("importLine").is_true());

    // ---- install: caddy is there already, so the job only makes sure it runs
    let j = wait_job(&install(ID, "caddy").unwrap().id);
    println!("install job: {} {}\n{}", j.state, j.error, j.output);
    assert_eq!(j.state, "done");
    assert!(j.output.contains("already installed"));

    // ---- a caddy in a container: files through its mounts, caddy commands through docker exec
    let b = box_target();
    let o = overview(ID, &b).unwrap();
    println!("box overview: {}", o.stringify());
    assert!(o.get("installed").is_true() && o.get("confHost").as_str() == "/srv/caddyc/conf/Caddyfile");
    assert_eq!(o.get("cloudflareEnv").as_str(), "container");
    let bi = items(ID, &b).unwrap();
    assert_eq!(bi.hosts.len(), 1);
    let bx = host_of(&bi, "box.test");
    assert_eq!(bx.get("file").as_str(), "/etc/caddyc/Caddyfile");
    assert!(bi.certificates.iter().any(|c| c.id == "caddy:local/box.test"), "{:?}", bi.certificates);
    save(ID, &b, "proxy", None, &J::obj().with("domains", J::s("in-box.test")).with("forwardHost", J::s("127.0.0.1")).with("forwardPort", J::n(8081)).with("tls", J::s("off"))).unwrap();
    assert!(file("/srv/caddyc/conf/Caddyfile").contains(IMPORT_LINE));
    assert!(sh("ls /srv/caddyc/conf/neximus/").contains("proxy-"));
    assert!(http(8080, "in-box.test", None).contains("backend ok"));
    let mut bx = bx.clone();
    bx.set("forwardPort", J::n(8082));
    save(ID, &b, "proxy", Some(&bx.get("id").text()), &bx).unwrap();
    assert!(file("/srv/caddyc/conf/Caddyfile").contains("reverse_proxy 127.0.0.1:8082"));
    let broken = save(ID, &b, "proxy", None, &J::obj().with("domains", J::s("x.test")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("snippet", J::s("no_such_directive"))).unwrap_err().to_string();
    assert!(broken.contains("no_such_directive"), "{broken}");
    for h in items(ID, &b).unwrap().hosts.iter().filter(|h| h.get("origin").as_str() == "neximus") {
        remove(ID, &b, "proxy", &h.get("id").text()).unwrap();
    }
    assert_eq!(items(ID, &b).unwrap().hosts.len(), 1);
    host::disconnect(ID);
}
