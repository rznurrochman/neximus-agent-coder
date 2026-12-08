//! The config generation of the Proxy and Sites menus against the Electron app: testdata/legacy-expected.json holds
//! what legacy/server/proxy-config.js and sites-config.js write for the inputs in it (made by testdata/gen.mjs with
//! node). The native code must write the same text for the same input.
use super::json::J;
use super::nginx as ng;
use super::sites as st;

fn expected() -> J {
    J::parse(include_str!("testdata/legacy-expected.json")).expect("the fixture is JSON")
}

fn certs(c: &str) -> Option<(String, String)> {
    if let Some(n) = c.strip_prefix("le:") {
        return Some((format!("/etc/letsencrypt/live/{n}/fullchain.pem"), format!("/etc/letsencrypt/live/{n}/privkey.pem")));
    }
    c.strip_prefix("custom:").map(|n| (format!("/etc/nginx/neximus/certs/{n}/fullchain.pem"), format!("/etc/nginx/neximus/certs/{n}/privkey.pem")))
}

fn same(name: &str, got: &str, want: &J) {
    let want = want.as_str();
    if got != want {
        let line = got.lines().zip(want.lines()).position(|(a, b)| a != b).unwrap_or(0);
        panic!("{name} differs from legacy at line {}:\n  native: {:?}\n  legacy: {:?}\n--- native ---\n{got}\n--- legacy ---\n{want}", line + 1, got.lines().nth(line), want.lines().nth(line));
    }
}

#[test]
fn proxy_configs_match_legacy() {
    let e = expected();
    let i = e.get("inputs");
    let access = ng::normalize_access(i.get("access"), Some("acc0001".into())).unwrap();
    same("access", &ng::access_config(&access), e.get("access"));
    let find = |a: &str| (a == "acc0001").then(|| access.clone());
    let ctx_a = ng::Ctx { cert: &certs, access: &find, http2_on: false, ipv6: true, brotli: false };
    let ctx_b = ng::Ctx { cert: &certs, access: &find, http2_on: true, ipv6: false, brotli: true };
    let proxy = ng::normalize_host("proxy", i.get("proxy"), Some("abc1234".into())).unwrap();
    same("proxy", &ng::host_config(&proxy, &ctx_a).unwrap(), e.get("proxy"));
    same("proxyB", &ng::host_config(&proxy, &ctx_b).unwrap(), e.get("proxyB"));
    let r = ng::normalize_host("redirect", i.get("redirect"), Some("red0001".into())).unwrap();
    same("redirect", &ng::host_config(&r, &ctx_a).unwrap(), e.get("redirect"));
    let r2 = ng::normalize_host("redirect", i.get("redirect2"), Some("red0002".into())).unwrap();
    same("redirect2", &ng::host_config(&r2, &ctx_b).unwrap(), e.get("redirect2"));
    let dead = ng::normalize_host("dead", i.get("dead"), Some("dea0001".into())).unwrap();
    same("dead", &ng::host_config(&dead, &ctx_a).unwrap(), e.get("dead"));
    let stream = ng::normalize_stream(i.get("stream"), Some("str0001".into())).unwrap();
    same("stream", &ng::stream_config(&stream, true), e.get("stream"));
    same("apr1", &ng::apr1("p@ss wörd", Some("abcdefgh")), e.get("apr1"));
    for (path, text) in ng::base_files() {
        same(&path, &text, e.get("base").get(&path));
    }
    assert_eq!(e.get("base").entries().len(), ng::base_files().len());
    // what the files carry reads back as the same item
    let text = ng::host_config(&proxy, &ctx_a).unwrap();
    let meta = text.lines().nth(1).unwrap();
    let back = ng::parse_meta_lines(&format!("/etc/nginx/neximus/http/proxy-abc1234.conf:{meta}"));
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].1.stringify(), proxy.stringify());
    let off = ng::parse_meta_lines(&format!("/etc/nginx/neximus/http/proxy-abc1234.conf.off:{meta}"));
    assert_eq!(off[0].1.get("enabled"), &J::Bool(false));
}

#[test]
fn site_configs_match_legacy() {
    let e = expected();
    let i = e.get("inputs");
    let access = ng::normalize_access(i.get("access"), Some("acc0001".into())).unwrap();
    let find = |a: &str| (a == "acc0001").then(|| access.clone());
    let ctx_a = ng::Ctx { cert: &certs, access: &find, http2_on: false, ipv6: true, brotli: false };
    let ctx_b = ng::Ctx { cert: &certs, access: &find, http2_on: true, ipv6: false, brotli: true };
    let laravel = st::normalize_site(i.get("laravel"), Some("sit0001".into())).unwrap();
    same("laravelMeta", &laravel.stringify(), &J::Str(e.get("laravelMeta").stringify()));
    same("laravel", &st::site_config(&laravel, &ctx_b).unwrap(), e.get("laravel"));
    same("laravelPool", &st::pool_config(&laravel, "www-data").unwrap(), e.get("laravelPool"));
    // one difference from the legacy app, on purpose: the command lines are run as written (stopping at the first that
    // fails) instead of joined with " && ", which broke a "# comment" line or an if ... fi over several lines
    let want = e
        .get("laravelFinish")
        .as_str()
        .replace("'npm ci && npm run build 2>&1'", "'{ set -e\nnpm ci\nnpm run build\n} 2>&1'")
        .replace("'php artisan queue:restart 2>&1'", "'{ set -e\nphp artisan queue:restart\n} 2>&1'");
    same("laravelFinish", &st::finish_deploy_script(&laravel, "20250301-120000", Some("nx-shop"), "php8.4-fpm", "/usr/bin/php8.4").unwrap(), &J::Str(want));
    same("laravelGit", &st::git_script(&laravel, "20250301-120000", Some("nx-shop")).unwrap(), e.get("laravelGit"));
    let stat = st::normalize_site(i.get("static"), Some("sit0002".into())).unwrap();
    same("staticMeta", &stat.stringify(), &J::Str(e.get("staticMeta").stringify()));
    same("static", &st::site_config(&stat, &ctx_a).unwrap(), e.get("static"));
    same("staticEnsure", &st::ensure_site_script(&stat, "nginx"), e.get("staticEnsure"));
    same("staticUnpack", &st::unpack_script(&stat, "20250301-120000-1", "/tmp/neximus-upload.Ab12Cd", Some("nx-docs"), true, true).unwrap(), e.get("staticUnpack"));
    same("staticSwitch", &st::switch_script(&stat, "20250301-120000", Some("nx-docs"), "").unwrap(), e.get("staticSwitch"));
    same("staticKey", &st::deploy_key_script(&stat, Some("nx-docs")), e.get("staticKey"));
    same("status", &st::status_script(&[stat.clone(), laravel.clone()]), e.get("status"));
    let spa = st::normalize_site(i.get("spa"), Some("sit0003".into())).unwrap();
    same("spa", &st::site_config(&spa, &ctx_a).unwrap(), e.get("spa"));
    let wp = st::normalize_site(i.get("wp"), Some("sit0004".into())).unwrap();
    same("wp", &st::site_config(&wp, &ctx_b).unwrap(), e.get("wp"));
    // legacy's owner default is the site user
    same("wpFinish", &st::finish_deploy_script(&wp, "20250301-120000", Some("nx-blog"), "", "php").unwrap(), e.get("wpFinish"));
    let php = st::normalize_site(i.get("php"), Some("sit0005".into())).unwrap();
    same("php", &st::site_config(&php, &ctx_a).unwrap(), e.get("php"));
    let f83 = st::Fpm { version: "8.3".into(), bin: "/usr/sbin/php-fpm8.3".into(), pool_dir: "/etc/php/8.3/fpm/pool.d".into(), service: "php8.3-fpm".into(), cli: "/usr/bin/php8.3".into() };
    let f81 = st::Fpm { version: "8.1".into(), bin: "/usr/sbin/php-fpm8.1".into(), pool_dir: "/etc/php/8.1/fpm/pool.d".into(), service: "php8.1-fpm".into(), cli: "/usr/bin/php8.1".into() };
    same("phpRemove", &st::remove_site_script(&php, std::slice::from_ref(&f83), true), e.get("phpRemove"));
    same("phpPool", &st::pool_script(&php, &st::pool_config(&php, "www-data").unwrap(), &[f83, f81]).unwrap(), e.get("phpPool"));
    for (key, want) in e.get("installs").entries() {
        let p: Vec<&str> = key.split('|').collect();
        same(key, &st::php_install_command(p[0], p[1], p[2]).unwrap(), want);
    }
    same("createDb", &st::create_db_sql("shop", "shop_user", "a'b\\c"), e.get("createDb"));
    same("dropDb", &st::drop_db_sql("shop", "shop_user"), e.get("dropDb"));
    same("release", &st::release_name(super::parse_utc("2025-03-01", "12:03:04").unwrap()), e.get("release"));
}

#[test]
fn readers() {
    let certbot = "Found the following certs:\n  Certificate Name: neximus-example.com\n    Serial Number: 4a\n    Key Type: ECDSA\n    Domains: example.com www.example.com\n    Expiry Date: 2025-03-01 12:00:00+00:00 (VALID: 89 days)\n    Certificate Path: /etc/letsencrypt/live/neximus-example.com/fullchain.pem\n    Private Key Path: /etc/letsencrypt/live/neximus-example.com/privkey.pem\n";
    let c = ng::parse_certbot(certbot);
    assert_eq!(c, vec![("neximus-example.com".to_string(), vec!["example.com".to_string(), "www.example.com".into()], Some(1740830400000))]);
    let custom = ng::parse_custom_certs("@@CERT mine\nnotAfter=Mar  1 12:00:00 2025 GMT\nX509v3 Subject Alternative Name: \n    DNS:a.example.com, DNS:b.example.com\n");
    assert_eq!(custom[0].1, vec!["a.example.com", "b.example.com"]);
    assert_eq!(custom[0].2, Some(1740830400000));
    let o = ng::parse_overview("pkg=apt-get\nnginx=nginx version: nginx/1.24.0 (Ubuntu)\nstream=dynamic\nrunning=1\nconf=/etc/nginx/nginx.conf\nincpat=/etc/nginx/conf.d/*.conf\nincfile=/etc/nginx/conf.d/neximus.conf\nipv6=1\ncertbot=certbot 2.9.0\nrenew=certbot.timer\ndocker=1\nnpm=\nnpmports=\nport=LISTEN 0 511 0.0.0.0:80 0.0.0.0:*\n");
    assert!(o.installed && o.ready && o.running && o.ipv6 && o.certbot && o.docker);
    assert_eq!((o.version.as_str(), o.include_dir.as_str(), o.stream_module.as_str(), o.renew.as_str()), ("1.24.0", "/etc/nginx/conf.d", "dynamic", "certbot.timer"));
    assert!(!o.http2_on && ng::http2_on("1.25.1"));
    let rel = ng::parse_overview("conf=/etc/nginx/nginx.conf\nincpat=sites-enabled/*\n");
    assert_eq!(rel.include_dir, "/etc/nginx/sites-enabled");
    let p = st::parse_php_overview("distro=ubuntu\nfpm=8.3|/usr/sbin/php-fpm8.3|/etc/php/8.3/fpm/pool.d|php8.3-fpm|/usr/bin/php8.3\nfpm=8.1|/usr/sbin/php-fpm8.1|/etc/php/8.1/fpm/pool.d|php8.1-fpm|/usr/bin/php8.1\nnginxuser=www-data\nbrotli=1\ngit=1\ndb=mariadb  Ver 15.1\ndbroot=1\n");
    assert_eq!(p.fpm.iter().map(|f| f.version.as_str()).collect::<Vec<_>>(), vec!["8.1", "8.3"]);
    assert!(p.brotli && p.git && p.db_installed && p.db_root && !p.unzip);
    let s = st::parse_status("@@SITE sit0001\npresent=1\ncurrent=20250301-120000\nrelease=20250101-000000\nrelease=20250301-120000\nkey=ssh-ed25519 AAAA neximus-shop\nsize=1234\n@@SITE sit0002\ncurrent=\n");
    let a = &s["sit0001"];
    assert!(a.present && a.current == "20250301-120000" && a.releases[0] == "20250301-120000" && a.size_kb == Some(1234));
    assert_eq!(st::previous_release(&a.releases, &a.current).as_deref(), Some("20250101-000000"));
    assert!(!s["sit0002"].present);
    let mut access_in = J::obj().with("name", J::s("x")).with("users", J::Arr(vec![J::obj().with("username", J::s("ann")).with("password", J::s(""))]));
    let list = ng::normalize_access(&access_in, Some("acc0002".into())).unwrap();
    assert_eq!(ng::htpasswd(&list, "ann:$apr1$old$hash\n").unwrap(), "ann:$apr1$old$hash\n");
    assert!(ng::htpasswd(&list, "").is_err());
    access_in.set("users", J::Arr(vec![]));
    assert!(ng::normalize_access(&access_in, None).is_err());
    assert!(ng::snippet(&J::s("a { b; }")).is_ok() && ng::snippet(&J::s("} {")).is_err() && ng::snippet(&J::s("a \"{\" # {")).is_ok());
}
