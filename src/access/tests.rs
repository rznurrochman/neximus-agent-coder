//! Tests of the pure logic of the Remote Access menu (no network beyond 127.0.0.1, no root, no real API).
use super::*;
use serde_json::{json, Value};
use std::path::PathBuf;
use crate::os::process::Command;
use std::sync::Mutex;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nx-access-{name}-{}-{}", std::process::id(), token(6)));
    crate::os::fs::create_dir_all(&d).unwrap();
    d
}

fn have(p: &str) -> bool {
    which(p).is_some()
}

fn syntax(shell: &str, script: &str, name: &str) {
    if !have(shell) {
        eprintln!("{shell} missing: syntax of {name} not checked");
        return;
    }
    let d = tmp("sh");
    let f = d.join(name);
    crate::os::fs::write(&f, script).unwrap();
    let out = Command::new(shell).arg("-n").arg(&f).output().unwrap();
    assert!(out.status.success(), "{shell} -n {name}: {}", String::from_utf8_lossy(&out.stderr));
    let _ = crate::os::fs::remove_dir_all(d);
}

// ---------- helpers ----------

#[test]
fn slugs_and_networks() {
    assert_eq!(slug("Office PC #2"), "office-pc-2");
    assert_eq!(slug("  "), "pc");
    assert_eq!(norm_cidr("192.168.1.7/24").as_deref(), Some("192.168.1.0/24"));
    assert_eq!(netmask(24), "255.255.255.0");
    assert_eq!(netmask(16), "255.255.0.0");
    assert!(cidr_list("10.0.0.0/8, nope").is_err());
    assert_eq!(cidr_list("10.1.2.3/16 192.168.0.0/24").unwrap(), vec!["10.1.0.0/16", "192.168.0.0/24"]);
    assert_eq!(port_list("3000, 8080 3000").unwrap(), vec![3000, 8080]);
    assert!(valid_hostname("ssh.office.example.com"));
    assert!(!valid_hostname("-bad.example.com"));
    assert_eq!(sq("it's"), "'it'\\''s'");
    assert_eq!(ps_q("it's"), "'it''s'");
}

// ---------- Cloudflare ----------

#[test]
fn cf_bodies_are_golden() {
    let rules = cf::pc_rules(cf::Naming::Nested, "office", "example.com", true, Some(cf::Kind::Rdp), 0, &[3000]);
    assert_eq!(rules.len(), 3);
    assert_eq!(
        cf::config_body(&rules, true),
        json!({ "config": {
            "ingress": [
                { "hostname": "ssh.office.example.com", "service": "ssh://localhost:22", "originRequest": {} },
                { "hostname": "rdp.office.example.com", "service": "rdp://localhost:3389", "originRequest": {} },
                { "hostname": "web3000.office.example.com", "service": "http://localhost:3000", "originRequest": {} },
                { "service": "http_status:404" }
            ],
            "warp-routing": { "enabled": true }
        }})
    );
    let vnc = cf::pc_rules(cf::Naming::Flat, "office", "example.com", false, Some(cf::Kind::Vnc), 0, &[]);
    assert_eq!(vnc[0], cf::Rule { kind: cf::Kind::Vnc, hostname: "office-vnc.example.com".into(), service: "tcp://localhost:5900".into() });
    assert_eq!(cf::dns_body("ssh.office.example.com", "abc"), json!({ "type": "CNAME", "name": "ssh.office.example.com", "content": "abc.cfargotunnel.com", "proxied": true, "ttl": 1, "comment": "Neximus Remote Access tunnel" }));
    assert_eq!(cf::tunnel_create_body("office", "c2VjcmV0"), json!({ "name": "office", "config_src": "cloudflare", "tunnel_secret": "c2VjcmV0" }));
    assert_eq!(
        cf::access_policy_body("Office SSH: allowed people", &cf::Allow { emails: vec!["me@example.com".into()], email_domain: "example.org".into(), one_time_pin: true }),
        json!({ "name": "Office SSH: allowed people", "decision": "allow", "precedence": 1, "include": [ { "email": { "email": "me@example.com" } }, { "email_domain": { "domain": "example.org" } } ] })
    );
    assert_eq!(
        cf::access_app_body("Office SSH", "ssh.office.example.com", &["idp1".into()]),
        json!({ "name": "Office SSH", "domain": "ssh.office.example.com", "type": "self_hosted", "session_duration": "24h", "app_launcher_visible": false, "auto_redirect_to_identity": true, "allowed_idps": ["idp1"] })
    );
    assert_eq!(cf::route_body("192.168.1.0/24", "abc", "LAN"), json!({ "network": "192.168.1.0/24", "tunnel_id": "abc", "comment": "LAN" }));
    assert_eq!(cf::otp_idp_body(), json!({ "name": "One-time PIN", "type": "onetimepin", "config": {} }));
    // the config read back gives the rules again (without the catch-all)
    let back = cf::rules_of_config(&cf::config_body(&rules, false));
    assert_eq!(back, rules);
    for r in &rules {
        r.check().unwrap();
    }
    assert!(cf::Rule::new(cf::Kind::Ssh, "nodot", 22).check().is_err());
}

/// A transport that records the calls and answers like the API.
struct Mock {
    calls: Mutex<Vec<(String, String, Option<Value>)>>,
}

impl cf::Transport for Mock {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.calls.lock().unwrap().push((method.into(), path.into(), body.cloned()));
        Ok(match (method, path) {
            ("POST", p) if p.ends_with("/cfd_tunnel") => json!({ "id": "tid", "name": "office" }),
            ("GET", p) if p.ends_with("/token") => json!("TOKEN123"),
            ("POST", p) if p.ends_with("/dns_records") => json!({ "id": format!("dns{}", self.calls.lock().unwrap().len()) }),
            ("GET", p) if p.ends_with("/identity_providers") => json!([{ "id": "gh", "type": "github" }]),
            ("POST", p) if p.ends_with("/identity_providers") => json!({ "id": "otp1" }),
            ("POST", p) if p.ends_with("/access/apps") => json!({ "id": "app1" }),
            ("POST", p) if p.ends_with("/teamnet/routes") => json!({ "id": "route1" }),
            ("GET", p) if p.contains("/cfd_tunnel/") => json!({ "id": "tid", "name": "office", "status": "healthy", "created_at": "2026-11-16T00:00:00Z", "connections": [ { "colo_name": "sin01", "client_version": "2026.10.0", "origin_ip": "1.2.3.4" }, { "colo_name": "cgk01", "client_version": "2026.10.0", "is_pending_reconnect": true } ] }),
            _ => json!({}),
        })
    }
}

#[test]
fn cf_provision_flow() {
    let mock = Mock { calls: Mutex::new(Vec::new()) };
    let api = cf::Api { t: &mock };
    let rules = cf::pc_rules(cf::Naming::Nested, "office", "example.com", true, Some(cf::Kind::Vnc), 0, &[]);
    let plan = cf::Plan { account: "acc".into(), zone: "zone".into(), name: "office".into(), rules: rules.clone(), networks: vec!["192.168.1.0/24".into()], access: Some(cf::Allow { emails: vec!["me@example.com".into()], email_domain: String::new(), one_time_pin: true }) };
    let made = api.provision(&plan, &|_| {}).unwrap();
    assert_eq!(made.tunnel_id, "tid");
    assert_eq!(made.token, "TOKEN123");
    assert_eq!(made.dns.len(), 2);
    assert_eq!(made.apps.len(), 2);
    assert_eq!(made.routes, vec![("192.168.1.0/24".to_string(), "route1".to_string())]);
    assert!(made.warnings.is_empty());
    let calls = mock.calls.lock().unwrap().clone();
    let seq: Vec<String> = calls.iter().map(|(m, p, _)| format!("{m} {p}")).collect();
    assert_eq!(
        seq,
        vec![
            "POST /accounts/acc/cfd_tunnel",
            "PUT /accounts/acc/cfd_tunnel/tid/configurations",
            "POST /zones/zone/dns_records",
            "POST /zones/zone/dns_records",
            "GET /accounts/acc/access/identity_providers",
            "POST /accounts/acc/access/identity_providers",
            "POST /accounts/acc/access/apps",
            "POST /accounts/acc/access/apps/app1/policies",
            "POST /accounts/acc/access/apps",
            "POST /accounts/acc/access/apps/app1/policies",
            "POST /accounts/acc/teamnet/routes",
            "GET /accounts/acc/cfd_tunnel/tid/token",
        ]
    );
    assert_eq!(calls[1].2.as_ref().unwrap(), &cf::config_body(&rules, true));
    assert_eq!(calls[0].2.as_ref().unwrap()["config_src"], "cloudflare");
    assert_eq!(calls[0].2.as_ref().unwrap()["tunnel_secret"].as_str().unwrap().len(), 44);
    // saved and read back
    let back = cf::Made::from_json(&made.to_json());
    assert_eq!((back.dns.clone(), back.apps.clone(), back.routes.clone()), (made.dns.clone(), made.apps.clone(), made.routes.clone()));
    // the live status
    let info = api.tunnel("acc", "tid").unwrap();
    assert_eq!((info.connections, info.colos.clone(), info.versions.clone()), (1, vec!["sin01".to_string(), "cgk01".to_string()], vec!["2026.10.0".to_string()]));
    // delete removes everything it made, then the tunnel
    mock.calls.lock().unwrap().clear();
    api.remove("acc", "zone", &back).unwrap();
    let seq: Vec<String> = mock.calls.lock().unwrap().iter().map(|(m, p, _)| format!("{m} {p}")).collect();
    assert_eq!(seq.last().unwrap(), "DELETE /accounts/acc/cfd_tunnel/tid");
    assert!(seq.contains(&"DELETE /accounts/acc/teamnet/routes/route1".to_string()));
    assert!(seq.iter().filter(|s| s.starts_with("DELETE /zones/zone/dns_records/")).count() == 2);
    // rotate: a new secret, then the token
    mock.calls.lock().unwrap().clear();
    assert_eq!(api.rotate("acc", "tid").unwrap(), "TOKEN123");
    let calls = mock.calls.lock().unwrap().clone();
    assert_eq!(calls[0].0, "PATCH");
    assert!(calls[0].2.as_ref().unwrap()["tunnel_secret"].is_string());
    // edit ingress: drops the DNS of a removed hostname, adds the new one
    mock.calls.lock().unwrap().clear();
    let new_rules = vec![rules[0].clone(), cf::Rule::new(cf::Kind::Http, "web8080.office.example.com", 8080)];
    let edited = api.edit_ingress("acc", "zone", back, &new_rules, false).unwrap();
    assert_eq!(edited.dns.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(), vec!["ssh.office.example.com", "web8080.office.example.com"]);
}

#[test]
fn cf_envelope_and_http() {
    let v = json!({ "success": false, "errors": [{ "code": 10000, "message": "Authentication error" }] });
    assert_eq!(cf::envelope_error(&v, 403), "Authentication error (10000)");
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\n\r\n";
    let r = https::parse(raw).unwrap();
    assert_eq!((r.status, r.json().unwrap()), (200, json!({ "a": 1 })));
    let h = https::head("GET", "api.cloudflare.com", "/client/v4/accounts", &[("Authorization", "Bearer x".into())], None);
    assert!(h.starts_with("GET /client/v4/accounts HTTP/1.1\r\nHost: api.cloudflare.com\r\n"));
    assert!(h.ends_with("Authorization: Bearer x\r\n\r\n"));
    assert_eq!(cf::quick_tunnel_url("2026 INF |  https://brave-cat-1234.trycloudflare.com  |").as_deref(), Some("https://brave-cat-1234.trycloudflare.com"));
    assert_eq!(cf::access_args(cf::Kind::Rdp, "rdp.x.com", 13389), vec!["access", "rdp", "--hostname", "rdp.x.com", "--url", "rdp://localhost:13389"]);
    assert_eq!(cf::access_args(cf::Kind::Vnc, "vnc.x.com", 15900), vec!["access", "tcp", "--hostname", "vnc.x.com", "--url", "localhost:15900"]);
}

#[test]
fn cf_manual_files() {
    let rules = cf::pc_rules(cf::Naming::Nested, "office", "example.com", true, None, 0, &[8080]);
    let yml = cf::config_yml("1234-abcd", "/etc/cloudflared/1234-abcd.json", &rules, true);
    assert_eq!(
        yml,
        "# Cloudflare Tunnel made by Neximus Remote Access\ntunnel: 1234-abcd\ncredentials-file: /etc/cloudflared/1234-abcd.json\n\ningress:\n  - hostname: ssh.office.example.com\n    service: ssh://localhost:22\n  - hostname: web8080.office.example.com\n    service: http://localhost:8080\n  - service: http_status:404\n\nwarp-routing:\n  enabled: true\n"
    );
    let script = cf::manual_script("office", &rules, &["192.168.1.0/24".into()]);
    assert!(script.contains("cloudflared tunnel login"));
    assert!(script.contains("cloudflared tunnel create \"$NAME\""));
    assert!(script.contains("cloudflared tunnel route dns --overwrite-dns \"$NAME\" ssh.office.example.com"));
    assert!(script.contains("cloudflared tunnel route ip add 192.168.1.0/24 \"$NAME\""));
    syntax("bash", &script, "cloudflare-tunnel.sh");
}

// ---------- PKI ----------

fn openssl_cli(args: &[&str], dir: &std::path::Path) -> (bool, String) {
    let out = Command::new("openssl").args(args).current_dir(dir).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn pki_chain_and_crl() {
    for kind in [pki::KeyKind::Ec, pki::KeyKind::Rsa] {
        let d = tmp("pki");
        let ca = pki::new_ca("Neximus VPN CA", kind, 3650).unwrap();
        let server = pki::issue(&ca.cert, &ca.key, "server", pki::Role::Server, kind, 825).unwrap();
        let client = pki::issue(&ca.cert, &ca.key, "office-pc", pki::Role::Client, kind, 30).unwrap();
        let other = pki::issue(&ca.cert, &ca.key, "laptop", pki::Role::Client, kind, 30).unwrap();
        assert!(pki::verify(&ca.cert, &server.cert).unwrap());
        assert!(pki::verify(&ca.cert, &client.cert).unwrap());
        let stranger = pki::new_ca("Other CA", kind, 10).unwrap();
        assert!(!pki::verify(&stranger.cert, &client.cert).unwrap());
        assert_eq!(pki::common_name(&client.cert), "office-pc");
        assert!((29..=30).contains(&pki::days_left(&client.cert).unwrap()));
        crate::os::fs::write(d.join("ca.crt"), &ca.cert).unwrap();
        crate::os::fs::write(d.join("server.crt"), &server.cert).unwrap();
        crate::os::fs::write(d.join("client.crt"), &client.cert).unwrap();
        crate::os::fs::write(d.join("other.crt"), &other.cert).unwrap();
        // the CRL: the client revoked, the other not
        let crl = pki::crl(&ca.cert, &ca.key, &[(client.serial.clone(), now_ms() / 1000)], 2, 3650).unwrap();
        assert_eq!(pki::crl_serials(&ca.cert, &crl).unwrap(), vec![client.serial.clone()]);
        assert!(pki::crl_serials(&stranger.cert, &crl).is_err());
        let empty = pki::crl(&ca.cert, &ca.key, &[], 1, 3650).unwrap();
        assert!(pki::crl_serials(&ca.cert, &empty).unwrap().is_empty());
        crate::os::fs::write(d.join("crl.pem"), &crl).unwrap();
        if have("openssl") {
            let (ok, out) = openssl_cli(&["verify", "-purpose", "sslserver", "-CAfile", "ca.crt", "server.crt"], &d);
            assert!(ok, "{out}");
            let (ok, out) = openssl_cli(&["verify", "-purpose", "sslclient", "-CAfile", "ca.crt", "client.crt"], &d);
            assert!(ok, "{out}");
            let (ok, out) = openssl_cli(&["verify", "-crl_check", "-CRLfile", "crl.pem", "-CAfile", "ca.crt", "client.crt"], &d);
            assert!(!ok && out.contains("revoked"), "{out}");
            let (ok, out) = openssl_cli(&["verify", "-crl_check", "-CRLfile", "crl.pem", "-CAfile", "ca.crt", "other.crt"], &d);
            assert!(ok, "{out}");
            let (ok, out) = openssl_cli(&["crl", "-in", "crl.pem", "-CAfile", "ca.crt", "-noout", "-text"], &d);
            assert!(ok && out.contains("verify OK") && out.contains("X509v3 CRL Number"), "{out}");
        }
        let _ = crate::os::fs::remove_dir_all(d);
    }
}

#[test]
fn tls_crypt_key_format() {
    let k = pki::tls_crypt_key();
    let lines: Vec<&str> = k.lines().collect();
    assert_eq!(lines[1], "# 2048 bit OpenVPN static key");
    assert_eq!(lines[3], "-----BEGIN OpenVPN Static key V1-----");
    assert_eq!(lines.len(), 3 + 1 + 16 + 1);
    assert!(lines[4..20].iter().all(|l| l.len() == 32 && l.chars().all(|c| c.is_ascii_hexdigit())));
    assert_eq!(lines[20], "-----END OpenVPN Static key V1-----");
    assert_eq!(pki::parse_static_key(&k).unwrap().len(), 256);
    assert_eq!(pki::format_static_key(&pki::parse_static_key(&k).unwrap()), k);
    if have("openvpn") {
        // the same shape as openvpn's own key
        let d = tmp("tc");
        let f = d.join("ref.key");
        let out = Command::new("openvpn").args(["--genkey", "tls-crypt"]).arg(&f).output().unwrap();
        if out.status.success() {
            let theirs = crate::os::fs::read_to_string(&f).unwrap();
            assert_eq!(pki::parse_static_key(&theirs).unwrap().len(), 256);
            assert_eq!(theirs.lines().count(), k.lines().count());
        }
        let _ = crate::os::fs::remove_dir_all(d);
    }
}

// ---------- OpenVPN ----------

fn profile() -> (ovpn::Profile, String, String) {
    let mut p = ovpn::Profile { id: "v1".into(), name: "Home VPN".into(), host: "vpn.example.com".into(), ..Default::default() };
    let ca = pki::new_ca("Home VPN CA", pki::KeyKind::Ec, 3650).unwrap();
    let server = pki::issue(&ca.cert, &ca.key, "server", pki::Role::Server, pki::KeyKind::Ec, 825).unwrap();
    p.ca_cert = ca.cert.clone();
    p.server_cert = server.cert.clone();
    p.routes = vec!["172.16.0.0/16".into()];
    let c = pki::issue(&ca.cert, &ca.key, "office-pc", pki::Role::Client, pki::KeyKind::Ec, 825).unwrap();
    p.clients.push(ovpn::Client { cn: "office-pc".into(), kind: "pc".into(), serial: c.serial.clone(), cert: c.cert.clone(), fixed_ip: "10.8.0.10".into(), lan: vec!["192.168.1.0/24".into()], ..Default::default() });
    ovpn::make_crl(&mut p, &ca.key).unwrap();
    (p, ca.key, format!("{}\n{}", server.key, c.key))
}

#[test]
fn ovpn_configs() {
    let (mut p, _ca_key, keys) = profile();
    let (server_key, client_key) = keys.split_once("-----END PRIVATE KEY-----\n").map(|(a, b)| (format!("{a}-----END PRIVATE KEY-----\n"), b.trim_start().to_string())).unwrap();
    let conf = ovpn::server_conf(&p);
    for line in [
        "port 1194",
        "proto udp",
        "server 10.8.0.0 255.255.255.0",
        "tls-crypt /etc/openvpn/server/tc.key",
        "crl-verify /etc/openvpn/server/crl.pem",
        "data-ciphers AES-256-GCM:CHACHA20-POLY1305",
        "tls-version-min 1.2",
        "status /run/openvpn-server/status.log 10",
        "client-config-dir /etc/openvpn/server/ccd",
        "client-to-client",
        "push \"route 172.16.0.0 255.255.0.0\"",
        "route 192.168.1.0 255.255.255.0",
        "push \"route 192.168.1.0 255.255.255.0\"",
        "explicit-exit-notify 1",
    ] {
        assert!(conf.lines().any(|l| l == line), "missing {line}\n{conf}");
    }
    assert!(!conf.contains("redirect-gateway"));
    assert_eq!(ovpn::ccd(&p, &p.clients[0]), "ifconfig-push 10.8.0.10 255.255.255.0\niroute 192.168.1.0 255.255.255.0\npush-remove \"route 192.168.1.0\"\n");
    assert_eq!(p.next_ip().as_deref(), Some("10.8.0.11"));
    p.mode = "full".into();
    p.proto = "tcp".into();
    p.port = 443;
    p.userpass = true;
    let full = ovpn::server_conf(&p);
    assert!(full.contains("push \"redirect-gateway def1 bypass-dhcp\"") && full.contains("push \"dhcp-option DNS 1.1.1.1\"") && full.contains("proto tcp\n") && full.contains("auth-user-pass-verify /etc/openvpn/server/checkpass.sh via-file"));
    assert!(!full.contains("explicit-exit-notify"));
    let sec = ovpn::ClientSecrets { key: client_key.clone(), tls_crypt: pki::tls_crypt_key() };
    let client = ovpn::client_ovpn(&p, &p.clients[0], &sec);
    assert!(client.contains("remote vpn.example.com 443\n") && client.contains("proto tcp\n") && client.contains("auth-user-pass\n") && client.contains("<tls-crypt>\n#\n# 2048 bit OpenVPN static key") && client.contains("<key>\n-----BEGIN PRIVATE KEY-----"));
    // the files of the server, the steps and the exported script
    let files = ovpn::server_files(&p, &ovpn::ServerSecrets { server_key, tls_crypt: sec.tls_crypt.clone() });
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    assert!(names.contains(&"/etc/openvpn/server/ccd/office-pc") && names.contains(&"/etc/openvpn/server/checkpass.sh") && names.contains(&"/etc/openvpn/server/users.txt"));
    assert!(files.iter().find(|f| f.0.ends_with("server.key")).unwrap().2 == 0o600);
    let steps = ovpn::steps(&p, &files);
    assert_eq!(steps.len(), 6);
    for s in &steps {
        syntax("sh", &s.script, "step.sh");
    }
    let script = ovpn::install_script(&p, &files);
    syntax("sh", &script, "openvpn-server-install.sh");
    syntax("sh", &ovpn::push_crl_script(&p), "push-crl.sh");
    assert!(!script.contains(&_ca_key), "the CA key never leaves this machine");
    assert_eq!(ovpn::root_command(ovpn::Elevate::SudoPassword, "/tmp/x y.sh"), "sudo -S -p '' sh '/tmp/x y.sh'");
}

#[test]
fn ovpn_checkpass_script() {
    let d = tmp("pass");
    let u = ovpn::user_entry("alice", "s3cret pass").unwrap();
    assert!(ovpn::user_entry("bad:name", "x").is_err());
    let p = ovpn::Profile { users: vec![u], ..Default::default() };
    crate::os::fs::write(d.join("users.txt"), ovpn::users_file(&p)).unwrap();
    crate::os::fs::write(d.join("checkpass.sh"), ovpn::CHECKPASS).unwrap();
    let run = |user: &str, pass: &str| -> bool {
        crate::os::fs::write(d.join("cred"), format!("{user}\n{pass}\n")).unwrap();
        Command::new("sh").arg(d.join("checkpass.sh")).arg(d.join("cred")).env("NEXIMUS_OVPN_USERS", d.join("users.txt")).status().unwrap().success()
    };
    assert!(run("alice", "s3cret pass"));
    assert!(!run("alice", "wrong"));
    assert!(!run("bob", "s3cret pass"));
    assert!(!run("al.ce", "s3cret pass"));
    let _ = crate::os::fs::remove_dir_all(d);
}

#[test]
fn ovpn_parse_checks() {
    if !have("openvpn") {
        eprintln!("openvpn missing: config parse not checked");
        return;
    }
    let (p, _, keys) = profile();
    let client_key = keys.split_once("-----END PRIVATE KEY-----\n").unwrap().1.trim_start().to_string();
    let d = tmp("ovpn");
    let sec = ovpn::ClientSecrets { key: client_key, tls_crypt: pki::tls_crypt_key() };
    let mut c = ovpn::client_ovpn(&p, &p.clients[0], &sec);
    // nowhere to connect: 127.0.0.1, a closed port, give up at once
    c = c.replace("remote vpn.example.com 1194", "remote 127.0.0.1 9");
    crate::os::fs::write(d.join("client.ovpn"), &c).unwrap();
    let out = Command::new("timeout").args(["4", "openvpn", "--config"]).arg(d.join("client.ovpn")).args(["--verb", "4", "--dev", "null", "--connect-retry-max", "1", "--resolv-retry", "0"]).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!text.contains("Options error"), "{text}");
    let _ = crate::os::fs::remove_dir_all(d);
}

#[test]
fn ovpn_status_files() {
    let v2 = "TITLE,OpenVPN 2.6.12\nTIME,2026-11-16 10:00:00,1763287200\nHEADER,CLIENT_LIST,Common Name,Real Address,Virtual Address,Virtual IPv6 Address,Bytes Received,Bytes Sent,Connected Since,Connected Since (time_t),Username,Client ID,Peer ID,Data Channel Cipher\nCLIENT_LIST,office-pc,203.0.113.5:51820,10.8.0.10,,123456,654321,2026-11-16 09:00:00,1763283600,UNDEF,0,0,AES-256-GCM\nHEADER,ROUTING_TABLE,Virtual Address,Common Name,Real Address,Last Ref,Last Ref (time_t)\nROUTING_TABLE,10.8.0.10,office-pc,203.0.113.5:51820,2026-11-16 10:00:00,1763287200\nGLOBAL_STATS,Max bcast/mcast queue length,0\nEND\n";
    let list = ovpn::parse_status(v2);
    assert_eq!(list, vec![ovpn::Connected { cn: "office-pc".into(), real: "203.0.113.5:51820".into(), virt: "10.8.0.10".into(), rx: 123456, tx: 654321, since: "2026-11-16 09:00:00".into() }]);
    let v1 = "OpenVPN CLIENT LIST\nUpdated,2026-11-16 10:00:00\nCommon Name,Real Address,Bytes Received,Bytes Sent,Connected Since\nlaptop,198.51.100.7:40000,10,20,2026-11-16 08:00:00\nROUTING TABLE\nVirtual Address,Common Name,Real Address,Last Ref\n10.8.0.2,laptop,198.51.100.7:40000,2026-11-16 10:00:00\nGLOBAL STATS\nEND\n";
    let list = ovpn::parse_status(v1);
    assert_eq!((list[0].cn.as_str(), list[0].virt.as_str(), list[0].tx), ("laptop", "10.8.0.2", 20));
    assert_eq!(ovpn::bytes(1536), "1.5 KB");
}

// ---------- the target PC ----------

fn spec(os: target::Os) -> target::Spec {
    target::Spec {
        name: "Office PC".into(),
        slug: "office-pc".into(),
        os: Some(os),
        cloudflare: true,
        openvpn: true,
        lan: true,
        ssh: true,
        desktop: Some(if os == target::Os::Windows { target::Desktop::Rdp } else { target::Desktop::Vnc }),
        web: vec![3000],
        lan_subnet: "192.168.1.0/24".into(),
        user: "rina".into(),
        vnc_password: "pa$$'wd".into(),
        cf_token: "eyJhIjoiYiJ9".into(),
        cf_rules: cf::pc_rules(cf::Naming::Nested, "office-pc", "example.com", true, Some(cf::Kind::Vnc), 0, &[3000]),
        cf_tunnel_name: "office-pc".into(),
        ovpn: "client\n".into(),
        ovpn_user: "rina".into(),
        ovpn_password: "vpn pass".into(),
        vpn_subnet: "10.8.0.0/24".into(),
        vpn_ip: "10.8.0.10".into(),
    }
}

#[test]
fn target_scripts() {
    let linux = target::linux_script(&spec(target::Os::Linux));
    syntax("bash", &linux, "setup-linux.sh");
    for needle in ["openssh-server", "x11vnc", "wayvnc", "krdp", "grdctl", "Xvnc", "cloudflared service install eyJhIjoiYiJ9", "openvpn-client@neximus", "open_port 22 192.168.1.0/24", "open_port 5900 10.8.0.0/24", "neximus-lan-nat", "VNC_PASSWORD='pa$$'\\''wd'"] {
        assert!(linux.contains(needle), "linux script lacks {needle}");
    }
    // only through the tunnel: VNC on localhost, no firewall rules
    let mut only = spec(target::Os::Linux);
    only.lan = false;
    only.openvpn = false;
    let s = target::linux_script(&only);
    assert!(s.contains("LOCAL_ONLY=1") && !s.contains("open_port 22"));
    // manual tunnel: the extra script
    let mut manual = spec(target::Os::Linux);
    manual.cf_token.clear();
    let pkg = target::build(&manual, "").unwrap();
    assert!(pkg.files.iter().any(|f| f.0 == "cloudflare-tunnel.sh") && pkg.script.contains("cloudflare-tunnel.sh"));
    syntax("bash", &pkg.script, "setup-linux.sh");

    let win = target::windows_script(&spec(target::Os::Windows));
    for needle in ["IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)", "fDenyTSConnections", "UserAuthentication", "Add-WindowsCapability", "service install 'eyJhIjoiYiJ9'", "OpenVPNService", "config-auto", "Windows Home has no Remote Desktop server", "auth-user-pass neximus.auth"] {
        assert!(win.contains(needle), "windows script lacks {needle}");
    }
    let mut home = spec(target::Os::Windows);
    home.desktop = Some(target::Desktop::Vnc);
    let w2 = target::windows_script(&home);
    assert!(w2.contains("GlavSoft.TightVNC") && w2.contains("$vncpw = 'pa$$''wd'") && w2.contains("Open-Port 5900"));
    if have("pwsh") {
        let d = tmp("ps");
        crate::os::fs::write(d.join("s.ps1"), &win).unwrap();
        let out = Command::new("pwsh").args(["-NoProfile", "-Command", &format!("$e=$null; [System.Management.Automation.Language.Parser]::ParseFile('{}', [ref]$null, [ref]$e) | Out-Null; if ($e.Count) {{ $e; exit 1 }}", d.join("s.ps1").display())]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    } else {
        eprintln!("pwsh missing: PowerShell checked by strings only");
    }

    let mac = target::mac_script(&spec(target::Os::Mac));
    syntax("zsh", &mac, "setup-macos.sh");
    for needle in ["systemsetup -setremotelogin on", "kickstart", "-vncpw", "brew install cloudflared", "com.neximus.openvpn", "Screen Recording", "Accessibility"] {
        assert!(mac.contains(needle), "mac script lacks {needle}");
    }
    let mut mac_rdp = spec(target::Os::Mac);
    mac_rdp.desktop = Some(target::Desktop::Rdp);
    assert!(target::build(&mac_rdp, "").is_err());

    let compose = target::docker_compose(&spec(target::Os::Docker));
    assert!(compose.contains("cloudflare/cloudflared:latest") && compose.contains("env_file: .env") && compose.contains("NET_ADMIN") && compose.contains("/dev/net/tun") && compose.contains("--auth-user-pass /vpn/vpn.auth"));
    let pkg = target::build(&spec(target::Os::Docker), "").unwrap();
    assert!(pkg.files.iter().any(|f| f.0 == ".env" && f.1 == "TUNNEL_TOKEN=eyJhIjoiYiJ9\n"));
}

#[test]
fn target_package_and_tutorial() {
    let pkg = target::build(&spec(target::Os::Linux), "").unwrap();
    assert!(pkg.secrets.len() >= 3);
    assert!(pkg.tutorial.contains("Keep this package private"));
    assert!(pkg.tutorial.contains("### 1. Copy the package to the PC"));
    assert!(pkg.tutorial.contains("**You should see:**") && pkg.tutorial.contains("**If it fails:**"));
    assert!(pkg.tutorial.contains("Split Tunnels"));
    assert!(pkg.readme_html.starts_with("<!doctype html>") && pkg.readme_html.contains("<h3>1. Copy the package to the PC</h3>") && !pkg.readme_html.contains("<script"));
    let z = target::zip(&pkg, 1763287200);
    let names = zip::names(&z);
    assert!(names.contains(&"setup-linux.sh".to_string()) && names.contains(&"README.html".to_string()) && names.contains(&"office-pc.ovpn".to_string()));
    let mut no = spec(target::Os::Linux);
    no.ssh = false;
    no.desktop = Some(target::Desktop::None);
    no.web.clear();
    no.lan_subnet.clear();
    assert!(target::build(&no, "").is_err());
    // saved and read back (no secret in the JSON)
    let v = target::pc_json("p1", &spec(target::Os::Linux), json!({ "tunnelId": "t" }));
    assert!(!v.to_string().contains("eyJhIjoiYiJ9") && !v.to_string().contains("vpn pass"));
    let back = target::spec_of(&v);
    assert_eq!((back.name.as_str(), back.os(), back.desktop(), back.web.clone(), back.cf_rules.len()), ("Office PC", target::Os::Linux, target::Desktop::Vnc, vec![3000], 3));
}

// ---------- ZIP, PNG, QR, passphrase ----------

#[test]
fn zip_writer() {
    let d = tmp("zip");
    let big = "line of text\n".repeat(500);
    let entries = vec![zip::Entry::new("setup.sh", "#!/bin/sh\necho hi\n", 0o755), zip::Entry::new("README.md", big.as_bytes(), 0o644), zip::Entry::new("dir/x.bin", vec![0u8, 1, 2, 3], 0o600)];
    let data = zip::write(&entries, 1763287200);
    let f = d.join("t.zip");
    crate::os::fs::write(&f, &data).unwrap();
    assert_eq!(zip::names(&data), vec!["setup.sh", "README.md", "dir/x.bin"]);
    if have("unzip") {
        let out = Command::new("unzip").arg("-t").arg(&f).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("No errors detected"), "{text}");
        let out = Command::new("unzip").arg("-o").arg("-q").arg(&f).arg("-d").arg(d.join("x")).output().unwrap();
        assert!(out.status.success());
        assert_eq!(crate::os::fs::read_to_string(d.join("x/README.md")).unwrap(), big);
        use crate::os::posix::fs::PermissionsExt;
        assert_eq!(crate::os::fs::metadata(d.join("x/setup.sh")).unwrap().permissions().mode() & 0o777, 0o755);
    } else {
        eprintln!("unzip missing: ZIP checked by names only");
    }
    let _ = crate::os::fs::remove_dir_all(d);
}

#[test]
fn passphrase_matches_openssl_enc() {
    let data = b"PK secret package".to_vec();
    let enc = zip::encrypt(&data, "correct horse").unwrap();
    assert!(enc.starts_with(b"Salted__"));
    assert_eq!(zip::decrypt(&enc, "correct horse").unwrap(), data);
    assert!(zip::decrypt(&enc, "wrong").is_err() || zip::decrypt(&enc, "wrong").unwrap() != data);
    if have("openssl") {
        let d = tmp("enc");
        crate::os::fs::write(d.join("p.zip.enc"), &enc).unwrap();
        let cmd = zip::decrypt_command("p.zip.enc", "p.zip");
        let mut parts: Vec<String> = cmd.split_whitespace().map(String::from).collect();
        parts.remove(0);
        parts.push("-pass".into());
        parts.push("pass:correct horse".into());
        let out = Command::new("openssl").args(&parts).current_dir(&d).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(crate::os::fs::read(d.join("p.zip")).unwrap(), data);
        let _ = crate::os::fs::remove_dir_all(d);
    }
}

fn png_chunks(p: &[u8]) -> Vec<(String, Vec<u8>)> {
    assert_eq!(&p[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut i = 8;
    let mut out = Vec::new();
    while i < p.len() {
        let len = u32::from_be_bytes(p[i..i + 4].try_into().unwrap()) as usize;
        let kind = &p[i + 4..i + 8];
        let data = &p[i + 8..i + 8 + len];
        let crc = u32::from_be_bytes(p[i + 8 + len..i + 12 + len].try_into().unwrap());
        let mut h = crc32fast::Hasher::new();
        h.update(kind);
        h.update(data);
        assert_eq!(h.finalize(), crc, "CRC of {}", String::from_utf8_lossy(kind));
        out.push((String::from_utf8_lossy(kind).into_owned(), data.to_vec()));
        i += 12 + len;
    }
    out
}

#[test]
fn png_writer() {
    let px: Vec<u8> = (0..2 * 3 * 4).map(|i| i as u8 * 10).collect();
    let p = png::encode(2, 3, 4, &px).unwrap();
    let chunks = png_chunks(&p);
    assert_eq!(chunks.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), vec!["IHDR", "IDAT", "IEND"]);
    assert_eq!(chunks[0].1, vec![0, 0, 0, 2, 0, 0, 0, 3, 8, 6, 0, 0, 0]);
    use std::io::Read;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&chunks[1].1[..]).read_to_end(&mut raw).unwrap();
    assert_eq!(raw.len(), 3 * (1 + 8));
    assert_eq!(&raw[1..9], &px[0..8]);
    assert!(png::encode(2, 2, 4, &px).is_err());
}

#[test]
fn qr_codes() {
    let text = "http://192.168.1.20:41234/abcDEF/office-pc.zip";
    let q = qr::encode(text).unwrap();
    assert!(q.size >= 21 && q.size % 4 == 1);
    // the three finder patterns: dark corners, a light separator
    for (x, y) in [(0, 0), (q.size - 1, 0), (0, q.size - 1)] {
        assert!(q.dark(x, y));
    }
    assert!(!q.dark(7, 7));
    let p = qr::png(text, 6).unwrap();
    png_chunks(&p);
    if have("zbarimg") {
        let d = tmp("qr");
        crate::os::fs::write(d.join("q.png"), &p).unwrap();
        let out = Command::new("zbarimg").args(["--quiet", "--raw"]).arg(d.join("q.png")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), text);
        let _ = crate::os::fs::remove_dir_all(d);
    } else {
        eprintln!("zbarimg missing: QR not decoded");
    }
}

// ---------- the one-time link ----------

fn http_get(port: u16, path: &str, method: &str) -> (u16, Vec<u8>) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let r = https::parse(&buf).unwrap();
    (r.status, r.body)
}

#[test]
fn one_time_link() {
    let link = share::serve(b"ZIPDATA".to_vec(), "office pc.zip", false, std::time::Duration::from_secs(60)).unwrap();
    assert!(link.path.ends_with("/office-pc.zip"));
    assert_eq!(http_get(link.port, "/nope", "GET").0, 404);
    assert_eq!(http_get(link.port, &link.path, "HEAD").0, 200);
    let (status, body) = http_get(link.port, &link.path, "GET");
    assert_eq!((status, body), (200, b"ZIPDATA".to_vec()));
    assert!(link.downloaded.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(http_get(link.port, &link.path, "GET").0, 410);
    link.stop();
    // expired before any download
    let link = share::serve(b"X".to_vec(), "a.zip", false, std::time::Duration::from_millis(1)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert_eq!(http_get(link.port, &link.path, "GET").0, 410);
    link.stop();
}

// ---------- NetworkManager, FreeRDP, probes ----------

#[test]
fn nmcli_and_freerdp_args_keep_passwords_out() {
    assert_eq!(nm::import_args("/tmp/office.ovpn"), vec!["connection", "import", "type", "openvpn", "file", "/tmp/office.ovpn"]);
    assert_eq!(nm::connection_name("/home/u/office-pc.ovpn"), "office-pc");
    assert_eq!(nm::up_args("office-pc", Some("/run/user/1000/x.pw")), vec!["connection", "up", "id", "office-pc", "passwd-file", "/run/user/1000/x.pw"]);
    assert_eq!(nm::down_args("office-pc"), vec!["connection", "down", "id", "office-pc"]);
    assert_eq!(nm::passwd_file("s3cret"), "vpn.secrets.password:s3cret\n");
    let d = tmp("nm");
    let f = nm::write_passwd_file(&d, "s3cret").unwrap();
    use crate::os::posix::fs::PermissionsExt;
    assert_eq!(crate::os::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
    let _ = crate::os::fs::remove_dir_all(d);
    assert!(nm::is_active("Wired\noffice-pc\n", "office-pc"));
    assert!(!nm::user_args("office-pc", "rina").iter().any(|a| a.contains("s3cret")));

    let o = rdp::Options { host: "127.0.0.1".into(), port: 13389, user: "rina".into(), domain: "WORK".into(), dynamic_resolution: true, clipboard: true, drive: "/home/rina/Public".into(), gfx: "avc444".into(), fullscreen: false, title: "Office".into() };
    for major in [2, 3] {
        let f = rdp::FreeRdp { program: "xfreerdp".into(), path: "/usr/bin/xfreerdp".into(), major };
        let a = rdp::args(&f, &o, true);
        assert!(a.contains(&"/v:127.0.0.1:13389".to_string()) && a.contains(&"/u:rina".to_string()) && a.contains(&"/d:WORK".to_string()) && a.contains(&"/from-stdin:force".to_string()) && a.contains(&"/dynamic-resolution".to_string()) && a.contains(&"/drive:share,/home/rina/Public".to_string()));
        assert!(a.iter().any(|x| x.contains("clipboard")) && a.iter().any(|x| x.contains("AVC444")));
        assert!(!a.iter().any(|x| x.starts_with("/p:") || x.contains("s3cret")), "no password in argv");
    }
    let f3 = rdp::FreeRdp { program: "xfreerdp3".into(), path: String::new(), major: 3 };
    assert!(rdp::args(&f3, &o, false).contains(&"/cert:tofu".to_string()));
    assert!(!rdp::args(&f3, &o, false).contains(&"/from-stdin:force".to_string()));
}

#[test]
fn protocol_probes() {
    assert!(check::rfb_banner_ok(b"RFB 003.008\n"));
    assert!(!check::rfb_banner_ok(b"SSH-2.0-Open"));
    assert!(check::ssh_banner_ok(b"SSH-2.0-OpenSSH_9.9\r\n"));
    assert!(check::rdp_response_ok(&[0x03, 0x00, 0x00, 0x13, 0x0e, 0xd0, 0x00, 0x00, 0x12, 0x34, 0x00, 0x02, 0x00, 0x08, 0x00, 0x02, 0x00, 0x00, 0x00]));
    assert!(!check::rdp_response_ok(b"HTTP/1.1 400"));
    assert_eq!(check::rdp_request().len(), 19);
    // a local fake VNC server
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::Write;
        if let Ok((mut s, _)) = l.accept() {
            let _ = s.write_all(b"RFB 003.008\n");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
    assert_eq!(check::probe(cf::Kind::Vnc, "127.0.0.1", port).unwrap(), "RFB 003.008");
    let routes = routes::Route::from_json(&json!({ "type": "cloudflared", "hostname": "vnc.x.com" }));
    assert_eq!(routes, routes::Route::Cloudflared { hostname: "vnc.x.com".into() });
    assert_eq!(routes::Route::from_json(&routes.to_json()), routes);
}

#[test]
fn vnc_quality_presets() {
    use super::vnc::Quality;
    assert_eq!(Quality::from_key("slow"), Quality::Slow);
    assert_eq!((Quality::Slow.depth(), Quality::Slow.compression()), (16, (Some(9), Some(4))));
    assert_eq!(Quality::Lan.encodings()[0], 0);
    assert!(!Quality::Slow.encodings().contains(&0));
}
