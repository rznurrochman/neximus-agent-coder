//! Tests of the Cloudflare Tunnel of the Proxy menu. Cloudflare is always the mock below (a small stateful
//! account: tunnels, their configuration, DNS records); the live test drives an SSH test container.
use super::*;
use std::sync::Mutex as StdMutex;

pub const TID: &str = "6ff42ae2-765d-4adf-8112-31c55c1551ef";

/// A tunnel token as Cloudflare gives it: base64 JSON {a, t, s}.
pub fn token_for(account: &str, id: &str) -> String {
    super::super::b64(&json!({ "a": account, "t": id, "s": "c2VjcmV0LXNlY3JldC1zZWNyZXQtc2VjcmV0" }).to_string())
}

/// A pretend Cloudflare account.
#[derive(Default)]
pub struct Cf {
    pub calls: StdMutex<Vec<(String, String, Option<Value>)>>,
    /// tunnel id → its `config`
    pub configs: StdMutex<std::collections::HashMap<String, Value>>,
    /// {id, zone, type, name, content}
    pub dns: StdMutex<Vec<Value>>,
    pub tunnels: StdMutex<Vec<Value>>,
    pub seq: StdMutex<u32>,
}

impl Cf {
    pub fn new() -> Cf {
        Cf::default()
    }

    pub fn seq(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(m, p, _)| format!("{m} {p}")).collect()
    }

    pub fn body(&self, method: &str, path_end: &str) -> Option<Value> {
        self.calls.lock().unwrap().iter().rev().find(|(m, p, _)| m == method && p.ends_with(path_end)).and_then(|c| c.2.clone())
    }

    pub fn config(&self, id: &str) -> Value {
        self.configs.lock().unwrap().get(id).cloned().unwrap_or(json!({}))
    }

    fn next(&self) -> u32 {
        let mut n = self.seq.lock().unwrap();
        *n += 1;
        *n
    }
}

impl cf::Transport for Cf {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.calls.lock().unwrap().push((method.into(), path.into(), body.cloned()));
        let parts: Vec<&str> = path.split('?').next().unwrap().trim_matches('/').split('/').collect();
        let query = path.split_once('?').map(|x| x.1).unwrap_or("");
        Ok(match (method, parts.as_slice()) {
            ("GET", ["user", "tokens", "verify"]) => json!({ "status": "active" }),
            ("GET", ["accounts"]) => json!([{ "id": "acc1", "name": "Test account" }]),
            ("GET", ["zones"]) => json!([{ "id": "z1", "name": "example.com" }, { "id": "z2", "name": "example.org" }]),
            ("GET", ["accounts", _, "cfd_tunnel"]) => json!(self.tunnels.lock().unwrap().clone()),
            ("POST", ["accounts", _, "cfd_tunnel"]) => {
                let id = format!("{:08x}-1111-4222-8333-444455556666", self.next());
                let t = json!({ "id": id, "name": s(body.unwrap(), "name") });
                self.tunnels.lock().unwrap().push(t.clone());
                t
            }
            ("GET", ["accounts", a, "cfd_tunnel", id, "token"]) => json!(token_for(a, id)),
            ("GET", ["accounts", _, "cfd_tunnel", id, "configurations"]) => json!({ "tunnel_id": id, "config": self.config(id) }),
            ("PUT", ["accounts", _, "cfd_tunnel", id, "configurations"]) => {
                self.configs.lock().unwrap().insert(id.to_string(), body.unwrap()["config"].clone());
                json!({})
            }
            ("GET", ["accounts", _, "cfd_tunnel", id]) => json!({ "id": id, "name": "office", "status": "healthy", "connections": [{ "colo_name": "sin01" }, { "colo_name": "cgk01" }] }),
            ("GET", ["zones", z, "dns_records"]) => {
                let name = query.split('&').find_map(|q| q.strip_prefix("name=")).unwrap_or("");
                json!(self.dns.lock().unwrap().iter().filter(|r| s(r, "zone") == *z && s(r, "name") == name).cloned().collect::<Vec<_>>())
            }
            ("POST", ["zones", z, "dns_records"]) => {
                let mut r = body.unwrap().clone();
                r["id"] = json!(format!("rec{}", self.next()));
                r["zone"] = json!(z);
                self.dns.lock().unwrap().push(r.clone());
                r
            }
            ("DELETE", ["zones", _, "dns_records", id]) => {
                self.dns.lock().unwrap().retain(|r| s(r, "id") != *id);
                json!({ "id": id })
            }
            _ => json!({}),
        })
    }
}

fn test_zones() -> Vec<cf::Named> {
    vec![("z1".into(), "example.com".into()), ("z2".into(), "example.org".into())]
}

fn input(v: Value) -> J {
    to_j(&v)
}

#[test]
fn token_decodes() {
    let t = token_for("acc1", TID);
    assert_eq!(token_info(&t), Some(TokenInfo { account: "acc1".into(), tunnel_id: TID.into() }));
    // without padding, URL-safe, quoted
    let raw = t.trim_end_matches('=');
    assert_eq!(token_info(raw).unwrap().tunnel_id, TID);
    assert_eq!(token_info(&format!("\"{t}\"")).unwrap().account, "acc1");
    assert_eq!(token_info("not-a-token"), None);
    assert_eq!(token_info(&super::super::b64(r#"{"a":"x","t":"not-an-id"}"#)), None);
}

fn argv(words: &str) -> Vec<String> {
    words.split_whitespace().map(String::from).collect()
}

#[test]
fn command_lines() {
    let tok = token_for("acc1", TID);
    // the service `cloudflared service install <token>` writes
    let p = parse_argv(&argv(&format!("/usr/bin/cloudflared --no-autoupdate tunnel run --token {tok}")), "").unwrap();
    assert_eq!(p.token, tok);
    let mut t = Target::default();
    fill_target(&mut t, &p);
    assert_eq!((t.engine, ex(&t, "managed"), ex(&t, "tunnelId"), ex(&t, "account")), (Engine::Tunnel, "remote".into(), TID.into(), "acc1".into()));
    // the token in the environment, =value flags
    let p = parse_argv(&argv("cloudflared tunnel --loglevel=info run"), &tok).unwrap();
    assert_eq!(p.token, tok);
    // locally managed: --config and a tunnel name
    let p = parse_argv(&argv("/usr/local/bin/cloudflared tunnel --config /etc/cloudflared/config.yml --loglevel info run office"), "").unwrap();
    assert_eq!((p.config.as_str(), p.tunnel_ref.as_str()), ("/etc/cloudflared/config.yml", "office"));
    let mut t = Target::default();
    fill_target(&mut t, &p);
    assert_eq!((ex(&t, "managed"), t.conf.as_str(), ex(&t, "tunnelRef"), ex(&t, "tunnelId")), ("local".into(), "/etc/cloudflared/config.yml", "office".into(), String::new()));
    let p = parse_argv(&argv(&format!("cloudflared tunnel run {}", TID.to_uppercase())), "").unwrap();
    let mut t = Target::default();
    fill_target(&mut t, &p);
    assert_eq!(ex(&t, "tunnelId"), TID);
    // a script run by its interpreter (the fake cloudflared of the live test), the old --config form
    assert!(parse_argv(&argv("/bin/sh /usr/local/bin/cloudflared --config /x.yml"), "").is_some());
    // not a tunnel
    for not in ["cloudflared access tcp --hostname a.example.com --url localhost:2222", "cloudflared --version", "cloudflared tunnel list", "cloudflared service install TOKEN", "/usr/bin/python3 /usr/bin/cloudflared tunnel run", "sh -c cloudflared tunnel run", "/usr/sbin/nginx -g daemon off;", "cloudflared"] {
        assert!(parse_argv(&argv(not), "").is_none(), "{not}");
    }
    // ExecStart= lines
    assert_eq!(exec_start_argv("-/usr/bin/cloudflared --no-autoupdate tunnel run --token 'ab c'"), vec!["/usr/bin/cloudflared", "--no-autoupdate", "tunnel", "run", "--token", "ab c"]);
    // a process as WP-P1 hands it over
    let t = target_from_process(&argv("cloudflared tunnel run"), &[("TUNNEL_TOKEN".into(), tok.clone())]).unwrap();
    assert_eq!((t.running, ex(&t, "tunnelId"), ex(&t, "runner")), (true, TID.to_string(), "process".to_string()));
}

#[test]
fn containers() {
    let tok = token_for("acc1", TID);
    let inspect = json!([{
        "Name": "/cf-tunnel", "Path": "cloudflared", "Args": ["--no-autoupdate", "tunnel", "run"],
        "Config": { "Image": "cloudflare/cloudflared:latest", "Env": [format!("TUNNEL_TOKEN={tok}"), "PATH=/usr/bin"] },
        "State": { "Running": true, "Pid": 4242 },
        "HostConfig": { "NetworkMode": "bridge" },
        "NetworkSettings": { "Networks": { "bridge": { "Gateway": "172.18.0.1" } } },
        "Mounts": [{ "Source": "/srv/cfd", "Destination": "/etc/cloudflared" }]
    }]);
    let t = target_from_inspect("docker", &inspect.to_string()).unwrap();
    assert_eq!(t.id(), "tunnel@docker:cf-tunnel");
    assert_eq!((ex(&t, "managed"), ex(&t, "tunnelId"), ex(&t, "runner"), ex(&t, "gateway")), ("remote".into(), TID.into(), "container".into(), "172.18.0.1".into()));
    assert_eq!(t.host_path("/etc/cloudflared/config.yml").as_deref(), Some("/srv/cfd/config.yml"));
    let tun = Tun { target: Some(t), ..Default::default() };
    assert_eq!(engine_host(&tun), "172.18.0.1");
    // not cloudflared
    let other = json!([{ "Name": "/web", "Path": "nginx", "Args": ["-g", "daemon off;"], "Config": { "Env": [] }, "State": { "Running": true } }]);
    assert!(target_from_inspect("docker", &other.to_string()).is_none());
}

#[test]
fn probe_output() {
    let b = |t: &str| super::super::b64(t);
    let tok = token_for("acc1", TID);
    let text = format!(
        "@@INFO@@\nbin=/usr/local/bin/cloudflared\nversion=cloudflared version 2026.11.0\nhostname=web-1\nnxpid=77\nconf=/etc/cloudflared/config.yml\n\
@@PROC@@\npid=77\nargv={}\ntoken={tok}\nhome=/root\ncwd=/\nunit=\n\
@@PROC@@\npid=90\nargv={}\ntoken=\nhome=\ncwd=/root\nunit=cloudflared-office.service\n\
@@PROC@@\npid=91\nargv={}\ntoken=\nhome=\ncwd=/\nunit=\n\
@@UNIT@@\nname=cloudflared-office.service\nactive=active\nexec={}\n\
@@UNIT@@\nname=cloudflared-old.service\nactive=inactive\nexec={}\ntoken={tok}\n",
        b("/usr/local/bin/cloudflared\ntunnel\n--no-autoupdate\nrun\n"),
        b("/usr/bin/cloudflared\ntunnel\n--config\n/etc/cloudflared/office.yml\nrun\n"),
        b("/usr/bin/cloudflared\naccess\ntcp\n"),
        b("/usr/bin/cloudflared tunnel --config /etc/cloudflared/office.yml run"),
        b("/usr/bin/cloudflared tunnel run"),
    );
    let f = parse_probe(&text);
    assert_eq!((f.bin.as_str(), f.hostname.as_str()), ("/usr/local/bin/cloudflared", "web-1"));
    let ids: Vec<String> = f.targets.iter().map(|t| format!("{}:{}:{}", ex(t, "runner"), ex(t, "managed"), t.running)).collect();
    // running first; the client (access) left out; the unit of a running process not twice
    assert_eq!(ids, vec!["neximus:remote:true", "systemd:local:true", "none:local:false", "systemd:remote:false"]);
    assert_eq!(ex(&f.targets[0], "tunnelId"), TID);
    assert_eq!(ex(&f.targets[1], "unit"), "cloudflared-office.service");
    assert_eq!(f.targets[1].conf, "/etc/cloudflared/office.yml");
    assert_eq!(ex(&f.targets[3], "unit"), "cloudflared-old.service");
}

const CONFIG: &str = "# The tunnel of web-1 (kept by hand)
tunnel: 6ff42ae2-765d-4adf-8112-31c55c1551ef
credentials-file: /etc/cloudflared/6ff42ae2-765d-4adf-8112-31c55c1551ef.json
originRequest:
  connectTimeout: 30s

ingress:
  # the shop
  - hostname: shop.example.com
    service: http://localhost:8080
    originRequest:
      noTLSVerify: true   # self-signed
  - hostname: ssh.example.com
    service: ssh://localhost:22
  - service: http_status:404

# routing of the LAN
warp-routing:
  enabled: true
";

#[test]
fn config_yml_edit_keeps_the_rest() {
    let c = parse_config(CONFIG).unwrap();
    assert_eq!(c.tunnel, TID);
    assert_eq!(c.ingress.len(), 3);
    // unchanged: the same text
    assert_eq!(set_ingress(CONFIG, &c.ingress).unwrap(), CONFIG);
    // a new rule before the catch-all, one changed, one removed
    let new = json!({ "hostname": "app.example.com", "service": "http://localhost:3000" });
    let rules = place_rule(&c.ingress, None, new.clone());
    let out = set_ingress(CONFIG, &rules).unwrap();
    assert!(out.starts_with("# The tunnel of web-1 (kept by hand)\ntunnel: 6ff42ae2"));
    assert!(out.contains("      noTLSVerify: true   # self-signed\n"), "{out}");
    assert!(out.contains("  # the shop\n"));
    assert!(out.ends_with("  - service: http_status:404\n\n# routing of the LAN\nwarp-routing:\n  enabled: true\n"), "{out}");
    let back = parse_config(&out).unwrap();
    assert_eq!(back.ingress, rules);
    assert_eq!(s(&back.ingress[2], "hostname"), "app.example.com");
    assert!(cf::is_catch_all(back.ingress.last().unwrap()));
    // removing the shop keeps ssh and the catch-all
    let rules: Vec<Value> = back.ingress.iter().filter(|r| s(r, "hostname") != "shop.example.com").cloned().collect();
    let out2 = set_ingress(&out, &rules).unwrap();
    assert!(!out2.contains("shop.example.com") && out2.contains("ssh://localhost:22") && out2.contains("warp-routing:"));
    assert_eq!(parse_config(&out2).unwrap().ingress, rules);
    // a list at column 0, a file without ingress, an inline list
    let col0 = "tunnel: x\ningress:\n- hostname: a.example.com\n  service: http://localhost:1\n- service: http_status:404\n";
    let rules = place_rule(&parse_config(col0).unwrap().ingress, None, json!({ "hostname": "b.example.com", "service": "http://localhost:2", "path": "^/api" }));
    let out = set_ingress(col0, &rules).unwrap();
    assert!(out.contains("\n- hostname: b.example.com\n"), "{out}");
    assert_eq!(parse_config(&out).unwrap().ingress, rules);
    let bare = "tunnel: x\ncredentials-file: /x.json\n";
    let out = set_ingress(bare, &[json!({ "hostname": "a.example.com", "service": "http://localhost:1" }), json!({ "service": "http_status:404" })]).unwrap();
    assert!(out.starts_with(bare) && out.contains("ingress:\n  - hostname: a.example.com"));
    assert!(set_ingress("ingress: [{service: http_status:404}]\n", &[]).is_err());
}

#[test]
fn ingress_merge_and_order() {
    let current = vec![
        json!({ "hostname": "ssh.office.example.com", "service": "ssh://localhost:22", "originRequest": {} }),
        json!({ "hostname": "app.example.com", "service": "http://localhost:3000" }),
        json!({ "service": "http://localhost:8080" }),
    ];
    // the foreign catch-all stays last, foreign rules stay
    let r = place_rule(&current, None, json!({ "hostname": "new.example.com", "service": "http://localhost:4000" }));
    assert_eq!(r.iter().map(|x| s(x, "hostname")).collect::<Vec<_>>(), vec!["ssh.office.example.com", "app.example.com", "new.example.com", ""]);
    assert_eq!(s(r.last().unwrap(), "service"), "http://localhost:8080");
    // a path rule goes before the rule of the whole hostname
    let r = place_rule(&current, None, json!({ "hostname": "app.example.com", "path": "^/api", "service": "http://localhost:3001" }));
    assert_eq!(s(&r[1], "path"), "^/api");
    // no catch-all: http_status:404 is added
    let r = cf::merge_ingress(&current[..2], |_| false, vec![]);
    assert_eq!(r.last().unwrap(), &json!({ "service": "http_status:404" }));
    // an edit in place keeps the position
    let r = place_rule(&current, Some(0), json!({ "hostname": "x.example.com", "service": "http://localhost:1" }));
    assert_eq!(s(&r[0], "hostname"), "x.example.com");
}

#[test]
fn items_and_inputs() {
    let z = test_zones();
    // zone + subdomain, the apex, a hostname typed
    assert_eq!(hostname_of(&input(json!({ "zoneId": "z1", "subdomain": "App" })), &z).unwrap(), ("app.example.com".into(), "z1".into()));
    assert_eq!(hostname_of(&input(json!({ "tunnel": { "zoneId": "z2", "subdomain": "" } })), &z).unwrap(), ("example.org".into(), "z2".into()));
    assert_eq!(hostname_of(&input(json!({ "domains": ["a.b.example.com"] })), &z).unwrap(), ("a.b.example.com".into(), "z1".into()));
    assert!(hostname_of(&input(json!({ "zoneId": "zz", "subdomain": "x" })), &z).is_err());
    assert!(hostname_of(&input(json!({ "subdomain": "x" })), &z).is_err());
    assert!(hostname_of(&input(json!({ "hostname": "localhost" })), &z).is_err());
    assert_eq!(zone_split("deep.app.example.org", &z), ("z2".into(), "example.org".into(), "deep.app".into()));
    assert_eq!(zone_split("a.example.net", &[]), (String::new(), "example.net".into(), "a".into()));
    // the rule of an item: https with noTLSVerify, a path; the other origin settings of the old rule stay
    let old = json!({ "hostname": "app.example.com", "service": "http://localhost:3000", "originRequest": { "connectTimeout": "10s", "httpHostHeader": "old.example.com" } });
    let r = rule_from_input(&input(json!({ "scheme": "https", "forwardHost": "127.0.0.1", "forwardPort": "8443", "noTLSVerify": true, "path": "^/api" })), "app.example.com", Some(&old)).unwrap();
    assert_eq!(r, json!({ "hostname": "app.example.com", "service": "https://127.0.0.1:8443", "path": "^/api", "originRequest": { "connectTimeout": "10s", "noTLSVerify": true } }));
    let r = rule_from_input(&input(json!({ "forwardPort": 3000, "httpHostHeader": "internal.example.com" })), "app.example.com", None).unwrap();
    assert_eq!(r, json!({ "hostname": "app.example.com", "service": "http://localhost:3000", "originRequest": { "httpHostHeader": "internal.example.com" } }));
    assert!(rule_from_input(&input(json!({ "forwardPort": 0 })), "a.example.com", None).is_err());
    assert!(rule_from_input(&input(json!({ "forwardPort": 80, "path": "a b" })), "a.example.com", None).is_err());
    assert!(rule_from_input(&input(json!({ "forwardPort": 80, "path": "(" })), "a.example.com", None).is_err());
    // items: ids, zone split, read-only rules
    let view = View { tunnel_id: TID.into(), zones: z.clone(), ours: vec!["app.example.com".into()], routes: vec![], access: vec!["rdp.example.com".into()] };
    let it = to_v(&item_of(&r, &view, true));
    assert_eq!(it["id"], json!(rule_id("app.example.com", "")));
    assert_eq!((it["scheme"].clone(), it["forwardHost"].clone(), it["forwardPort"].clone()), (json!("http"), json!("localhost"), json!(3000)));
    assert_eq!(it["tunnel"], json!({ "zoneId": "z1", "zone": "example.com", "subdomain": "app", "hostname": "app.example.com", "tunnelId": TID }));
    assert_eq!((it["origin"].clone(), it["readonly"].clone(), it["engine"].clone()), (json!("neximus"), json!(false), json!("tunnel")));
    let ssh = to_v(&item_of(&json!({ "hostname": "ssh.example.com", "service": "ssh://localhost:22" }), &view, true));
    assert_eq!((ssh["readonly"].clone(), ssh["origin"].clone(), ssh["forwardPort"].clone()), (json!(true), json!("external"), json!(22)));
    let rdp = to_v(&item_of(&json!({ "hostname": "rdp.example.com", "service": "http://localhost:80" }), &view, true));
    assert_eq!((rdp["readonly"].clone(), rdp["owner"].clone()), (json!(true), json!("remote-access")));
    assert_ne!(rule_id("a.example.com", ""), rule_id("a.example.com", "^/x"));
    assert_eq!(parse_service("http://[::1]:8080/x"), ("http".into(), "[::1]".into(), 8080));
    assert_eq!(parse_service("https://app.internal"), ("https".into(), "app.internal".into(), 443));
    assert_eq!(parse_service("http_status:404"), ("http_status".into(), "404".into(), 0));
}

#[test]
fn engine_routes() {
    assert_eq!(engine_rule("www.example.com", false, "localhost"), json!({ "hostname": "www.example.com", "service": "http://localhost:80", "originRequest": { "httpHostHeader": "www.example.com" } }));
    assert_eq!(
        engine_rule("www.example.com", true, "localhost"),
        json!({ "hostname": "www.example.com", "service": "https://localhost:443", "originRequest": { "noTLSVerify": true, "originServerName": "www.example.com", "httpHostHeader": "www.example.com" } })
    );
    assert!(host_has_ssl(Engine::Nginx, &input(json!({ "certificate": "le:www.example.com" }))));
    assert!(!host_has_ssl(Engine::Nginx, &input(json!({ "certificate": "" }))));
    assert!(host_has_ssl(Engine::Caddy, &input(json!({ "domains": ["www.example.com"] }))));
    assert!(!host_has_ssl(Engine::Caddy, &input(json!({ "domains": ["http://www.example.com"] }))));
    let item = input(json!({ "domains": ["www.example.com", "example.com"], "tunnel": { "on": true } }));
    assert_eq!(routed_hostname(&item, &test_zones()).unwrap(), ("www.example.com".into(), "z1".into()));
    let item = input(json!({ "domains": ["www.example.com"], "tunnel": { "on": true, "zoneId": "z2", "subdomain": "shop" } }));
    assert_eq!(routed_hostname(&item, &test_zones()).unwrap().0, "shop.example.org");
}

#[test]
fn dns_rules() {
    let mock = Cf::new();
    let api = cf::Api { t: &mock };
    // a free name: created, with the golden body
    assert_eq!(ensure_cname(&api, "z1", "app.example.com", TID, false).unwrap(), Dns::Created);
    assert_eq!(mock.body("POST", "/zones/z1/dns_records").unwrap(), json!({ "type": "CNAME", "name": "app.example.com", "content": format!("{TID}.cfargotunnel.com"), "proxied": true, "ttl": 1, "comment": DNS_COMMENT }));
    // already ours: nothing written
    mock.calls.lock().unwrap().clear();
    assert_eq!(ensure_cname(&api, "z1", "app.example.com", TID, false).unwrap(), Dns::Kept);
    assert_eq!(mock.seq(), vec!["GET /zones/z1/dns_records?name=app.example.com"]);
    // someone else's A record: refused, then replaced on request
    mock.dns.lock().unwrap().push(json!({ "id": "a1", "zone": "z1", "type": "A", "name": "www.example.com", "content": "203.0.113.7" }));
    let e = ensure_cname(&api, "z1", "www.example.com", TID, false).unwrap_err();
    assert!(e.contains("A 203.0.113.7"), "{e}");
    assert_eq!(ensure_cname(&api, "z1", "www.example.com", TID, true).unwrap(), Dns::Replaced);
    assert!(mock.seq().contains(&"DELETE /zones/z1/dns_records/a1".to_string()));
    // another tunnel's CNAME is not taken silently either
    mock.dns.lock().unwrap().push(json!({ "id": "c9", "zone": "z1", "type": "CNAME", "name": "other.example.com", "content": "0000.cfargotunnel.com" }));
    assert!(ensure_cname(&api, "z1", "other.example.com", TID, false).is_err());
    // delete: only the CNAME to this tunnel
    mock.calls.lock().unwrap().clear();
    assert!(!drop_cname(&api, "z1", "other.example.com", TID).unwrap());
    assert!(drop_cname(&api, "z1", "app.example.com", TID).unwrap());
    let deletes: Vec<String> = mock.seq().into_iter().filter(|x| x.starts_with("DELETE")).collect();
    assert_eq!(deletes.len(), 1);
    assert!(mock.dns.lock().unwrap().iter().any(|r| s(r, "id") == "c9"));
}

#[test]
fn remote_ingress_keeps_the_rest() {
    let mock = Cf::new();
    mock.configs.lock().unwrap().insert(
        TID.into(),
        json!({ "ingress": [{ "hostname": "ssh.office.example.com", "service": "ssh://localhost:22", "originRequest": {} }, { "service": "http_status:404" }], "warp-routing": { "enabled": true }, "originRequest": { "connectTimeout": "30s" } }),
    );
    let api = cf::Api { t: &mock };
    let tun = Tun { id: TID.into(), account: "acc1".into(), managed: "remote".into(), ..Default::default() };
    let (rules, ing) = read_ingress("unused", &tun, Some(&api)).unwrap();
    let rules = place_rule(&rules, None, json!({ "hostname": "app.example.com", "service": "http://localhost:3000" }));
    write_ingress("unused", &tun, Some(&api), &ing, &rules).unwrap();
    // golden PUT body: Remote Access's rule, the catch-all and the other keys stay
    assert_eq!(
        mock.body("PUT", "/configurations").unwrap(),
        json!({ "config": { "ingress": [
            { "hostname": "ssh.office.example.com", "service": "ssh://localhost:22", "originRequest": {} },
            { "hostname": "app.example.com", "service": "http://localhost:3000" },
            { "service": "http_status:404" }
        ], "warp-routing": { "enabled": true }, "originRequest": { "connectTimeout": "30s" } } })
    );
    // a remotely-managed tunnel without a token cannot be read
    assert!(read_ingress("unused", &tun, None).is_err());
    // and Remote Access's own edit keeps the Proxy's hostname (with its origin settings)
    let mut proxy_rule = json!({ "hostname": "www.example.com", "service": "https://localhost:443", "originRequest": { "noTLSVerify": true } });
    let rules = place_rule(&mock.config(TID)["ingress"].as_array().unwrap().clone(), None, proxy_rule.clone());
    write_ingress("unused", &tun, Some(&api), &Ing::Remote { config: mock.config(TID) }, &rules).unwrap();
    let made = cf::Made { tunnel_id: TID.into(), dns: vec![("ssh.office.example.com".into(), "d1".into())], ..Default::default() };
    let ra_rules = vec![cf::Rule::new(cf::Kind::Ssh, "ssh.office.example.com", 2222), cf::Rule::new(cf::Kind::Http, "web8080.office.example.com", 8080)];
    let made = api.edit_ingress("acc1", "z1", made, &ra_rules, true).unwrap();
    let ingress = mock.config(TID)["ingress"].as_array().unwrap().clone();
    let hosts: Vec<&str> = ingress.iter().map(|r| s(r, "hostname")).collect();
    assert_eq!(hosts, vec!["app.example.com", "www.example.com", "ssh.office.example.com", "web8080.office.example.com", ""]);
    proxy_rule["originRequest"]["noTLSVerify"] = json!(true);
    assert_eq!(ingress[1], proxy_rule);
    assert_eq!(s(&ingress[2], "service"), "ssh://localhost:2222");
    // the Proxy's hostnames have their DNS already: Remote Access adds only its own new one
    assert_eq!(made.dns.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(), vec!["ssh.office.example.com", "web8080.office.example.com"]);
    assert_eq!(mock.seq().iter().filter(|x| x.starts_with("POST /zones/z1/dns_records")).count(), 1);
}

/// The data folder and the key file of a test (process-wide: under DATA_LOCK).
fn test_data(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nx-tunnel-{tag}-{}", std::process::id()));
    let _ = crate::os::fs::remove_dir_all(&dir);
    crate::os::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
    std::env::set_var("NEXIMUS_KEY_FILE", dir.join("secret.key"));
    *zone_cache().lock() = None;
    dir
}

#[test]
fn storage_is_shared_with_remote_access() {
    let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_data("store");
    let mock = Arc::new(Cf::new());
    set_transport(Some(mock.clone()));
    assert!(save_token("short").is_err());
    let r = to_v(&save_token("abcdefghijklmnopqrstuvwxyz0123456789ABCD").unwrap());
    assert_eq!((r["account"].clone(), r["zones"][0]["name"].clone()), (json!("acc1"), json!("example.com")));
    assert_eq!(mock.seq()[0], "GET /user/tokens/verify");
    // the token is where Remote Access reads it (its setting, encrypted), with the account and a zone
    let st = crate::store::Store::open().unwrap();
    let enc = st.setting(crate::views::access::core::CF_TOKEN).unwrap();
    assert!(enc.as_str().unwrap().starts_with("nx1:"));
    assert_eq!(crate::secrets::unprotect(enc.as_str().unwrap()).unwrap(), "abcdefghijklmnopqrstuvwxyz0123456789ABCD");
    assert_eq!(st.setting(crate::views::access::core::CF_ACCOUNT), Some(json!("acc1")));
    assert_eq!(st.setting(crate::views::access::core::CF_ZONE), Some(json!("z1")));
    assert_eq!(saved_token().unwrap().as_deref(), Some("abcdefghijklmnopqrstuvwxyz0123456789ABCD"));
    // zones are cached
    mock.calls.lock().unwrap().clear();
    assert_eq!(zones().unwrap().len(), 2);
    assert_eq!(zones().unwrap().len(), 2);
    assert_eq!(mock.seq().iter().filter(|x| x.starts_with("GET /zones")).count(), 1);
    // a tunnel Remote Access made for a PC whose SSH server is this server is the server's tunnel
    st.put(TUNNELS, TID, &json!({ "id": TID, "name": "office", "mode": "api", "accountId": "acc1", "rules": [{ "kind": "ssh", "hostname": "ssh.office.example.com", "service": "ssh://localhost:22" }], "made": { "tunnelId": TID } }));
    st.put(PCS, "pc1", &json!({ "id": "pc1", "serverId": "srv1", "tunnelId": TID }));
    st.put(TUNNELS, "manual-x", &json!({ "id": "manual-x", "mode": "manual", "serverId": "srv2" }));
    assert_eq!(s(&record_of_server("srv1").unwrap(), "id"), TID);
    assert!(record_of_server("srv2").is_none());
    let tun = resolve("srv1", &Found::default(), None).unwrap();
    assert_eq!((tun.id.as_str(), tun.managed.as_str(), tun.account.as_str()), (TID, "remote", "acc1"));
    // linking keeps Remote Access's fields and adds the server
    link_record("srv1", TID, "ignored", "acc1", "remote", Some("tok")).unwrap();
    let rec = record_by_id(TID).unwrap();
    assert_eq!((s(&rec, "serverId"), s(&rec, "name"), rec["rules"].as_array().unwrap().len()), ("srv1", "office", 1));
    assert_eq!(crate::secrets::unprotect(s(&rec, "tokenEnc")).unwrap(), "tok");
    // a running cloudflared of the server is preferred and finds its record
    let mut running = Target { engine: Engine::Tunnel, running: true, extra: J::obj(), ..Default::default() };
    fill_target(&mut running, &parse_argv(&argv("cloudflared tunnel run"), &token_for("acc1", TID)).unwrap());
    let found = Found { targets: vec![running], ..Default::default() };
    let tun = resolve("srv1", &found, None).unwrap();
    assert_eq!((tun.name.as_str(), tun.target.is_some()), ("office", true));
    // a new tunnel record made by the Proxy has the shape Remote Access reads
    link_record("srv3", "11111111-2222-4333-8444-555566667777", "neximus-web", "acc1", "remote", None).unwrap();
    let rec = record_by_id("11111111-2222-4333-8444-555566667777").unwrap();
    assert_eq!((s(&rec, "mode"), s(&rec, "zoneId"), rec["made"]["tunnelId"].clone()), ("api", "z1", json!("11111111-2222-4333-8444-555566667777")));
    assert_eq!(cf::Made::from_json(&rec["made"]).tunnel_id, "11111111-2222-4333-8444-555566667777");
    // the Proxy's own notes per server
    let b = Book { hosts: vec!["a.example.com".into()], routes: vec![], disabled: vec![json!({ "hostname": "b.example.com", "service": "http://localhost:1" })] };
    save_book("srv1", &b);
    assert_eq!(book("srv1"), b);
    set_transport(None);
    let _ = crate::os::fs::remove_dir_all(dir);
}

// ---------- the live test: an SSH test container (scripts/test/proxy-tunnel.sh starts it) ----------

fn live_env() -> Option<(u16, String)> {
    let port = std::env::var("NX_P3_SSH_PORT").ok()?.parse().ok()?;
    Some((port, std::env::var("NX_P3_SSH_KEY").ok()?))
}

fn sh(server: &str, script: &str) -> String {
    let o = host::sh(server, script, Opts::default().secs(60)).unwrap();
    format!("{}{}", o.stdout, o.stderr)
}

fn wait_job(id: &str) -> Job {
    for _ in 0..600 {
        let j = super::super::proxy::job(id).unwrap();
        if j.state != "running" {
            return j;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("job {id} did not end");
}

/// The fake cloudflared's recorded command lines (one per line).
fn recorded(server: &str) -> String {
    sh(server, "cat /var/log/fake-cloudflared.args 2>/dev/null")
}

#[test]
#[ignore]
fn live_ssh_container() {
    let Some((port, key)) = live_env() else { panic!("run scripts/test/proxy-tunnel.sh") };
    let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_data("live");
    let mock = Arc::new(Cf::new());
    set_transport(Some(mock.clone()));
    let srv = "nxtest-p3";
    let server = super::super::ssh::Server { id: srv.into(), name: "test".into(), host: "127.0.0.1".into(), port: Some(port), username: "root".into(), identity_file: key, ..Default::default() };
    let fp = match host::connect(srv, Some(server.clone()), None) {
        Err(super::super::Fail::HostKey(k)) => k.fingerprint,
        other => panic!("expected an unknown host key: {:?}", other.err().map(|e| e.to_string())),
    };
    host::connect(srv, Some(server), Some(fp)).unwrap();
    save_token("abcdefghijklmnopqrstuvwxyz0123456789ABCD").unwrap();

    // 1. a locally-managed tunnel run by hand (a plain process, no systemd)
    let f = detect(srv).unwrap();
    assert_eq!(f.targets.len(), 1, "{:?}", f.targets);
    let t = &f.targets[0];
    assert_eq!((ex(t, "managed"), ex(t, "runner"), ex(t, "tunnelId"), t.running, t.conf.as_str()), ("local".into(), "process".into(), TID.into(), true, "/etc/cloudflared/config.yml"));
    assert!(!f.systemd);
    let st = to_v(&state(srv, None).unwrap());
    assert_eq!((st["tunnel"]["managed"].clone(), st["tunnel"]["id"].clone(), st["cloudflared"]["installed"].clone()), (json!("local"), json!(TID), json!(true)));
    assert_eq!(st["hostnames"].as_array().unwrap().len(), 2, "{st}");
    assert_eq!(st["zones"].as_array().unwrap().len(), 2);
    let pid_before = ex(t, "pid");

    // add a hostname: config.yml edited in place, validated, cloudflared restarted, the CNAME made
    let msg = save(srv, None, None, &input(json!({ "zoneId": "z1", "subdomain": "app", "scheme": "http", "forwardHost": "localhost", "forwardPort": 3000 }))).unwrap();
    assert!(msg.contains("app.example.com") && msg.contains("restarted") && msg.contains("was added"), "{msg}");
    let text = sh(srv, "cat /etc/cloudflared/config.yml");
    assert!(text.contains("# keep this comment") && text.contains("warp-routing:") && text.contains("- hostname: app.example.com"), "{text}");
    let c = parse_config(&text).unwrap();
    assert!(cf::is_catch_all(c.ingress.last().unwrap()));
    assert_eq!(c.ingress.len(), 4);
    assert!(sh(srv, "ls /etc/cloudflared").contains("config.yml.neximus-bak"));
    let args = recorded(srv);
    assert!(args.contains("tunnel --config /etc/cloudflared/config.yml ingress validate"), "{args}");
    let f2 = detect(srv).unwrap();
    assert_ne!(ex(&f2.targets[0], "pid"), pid_before, "cloudflared was not restarted");
    assert_eq!(ex(&f2.targets[0], "runner"), "process");
    assert!(mock.dns.lock().unwrap().iter().any(|r| s(r, "name") == "app.example.com" && s(r, "content") == format!("{TID}.cfargotunnel.com")));
    let id = rule_id("app.example.com", "");

    // switch off and on: the rule leaves config.yml and comes back
    set_enabled(srv, None, &id, false).unwrap();
    assert!(!sh(srv, "cat /etc/cloudflared/config.yml").contains("app.example.com"));
    let its = items(srv, None).unwrap();
    assert!(its.iter().any(|i| i.get("id").as_str() == id && i.get("enabled") == &J::Bool(false)));
    set_enabled(srv, None, &id, true).unwrap();
    assert!(sh(srv, "cat /etc/cloudflared/config.yml").contains("app.example.com"));

    // a rule cloudflared refuses: config.yml comes back as it was
    let before = sh(srv, "cat /etc/cloudflared/config.yml");
    let e = save(srv, None, None, &input(json!({ "hostname": "fail-validate.example.com", "forwardPort": 1 }))).unwrap_err();
    assert!(e.to_string().contains("put back"), "{e}");
    assert_eq!(sh(srv, "cat /etc/cloudflared/config.yml"), before);

    // the per-host option of another engine: through the tunnel to the local nginx (SSL → https://localhost:443)
    let nginx = Target { engine: Engine::Nginx, ..Default::default() };
    route_host(srv, &nginx, &input(json!({ "domains": ["www.example.com"], "certificate": "le:www.example.com", "tunnel": { "on": true } }))).unwrap();
    let c = parse_config(&sh(srv, "cat /etc/cloudflared/config.yml")).unwrap();
    let www = c.ingress.iter().find(|r| s(r, "hostname") == "www.example.com").unwrap();
    assert_eq!(www["originRequest"]["noTLSVerify"], json!(true));
    assert_eq!(s(www, "service"), "https://localhost:443");
    // the foreign ssh rule of the file cannot be changed here
    assert!(remove(srv, None, &rule_id("ssh.example.com", "")).is_err());
    unroute_host(srv, "www.example.com").unwrap();
    assert!(!sh(srv, "cat /etc/cloudflared/config.yml").contains("www.example.com"));
    assert!(!mock.dns.lock().unwrap().iter().any(|r| s(r, "name") == "www.example.com"));
    // remove: the rule and its CNAME go
    remove(srv, None, &id).unwrap();
    assert!(!sh(srv, "cat /etc/cloudflared/config.yml").contains("app.example.com"));
    assert!(!mock.dns.lock().unwrap().iter().any(|r| s(r, "name") == "app.example.com"));
    assert!(sh(srv, "cat /etc/cloudflared/config.yml").contains("# keep this comment"));

    // 2. setup on a server without a tunnel and without systemd: install cloudflared, create, run with a pid file
    let pid = ex(&detect(srv).unwrap().targets[0], "pid");
    sh(srv, &format!("kill {pid}; mkdir -p /root/old && mv /etc/cloudflared/config.yml /root/old/; rm -f /usr/local/bin/cloudflared; sleep 1"));
    let f = detect(srv).unwrap();
    assert!(f.targets.is_empty() && f.bin.is_empty(), "{:?}", f.targets);
    mock.calls.lock().unwrap().clear();
    let job = setup(srv, Some("nxtest-web")).unwrap();
    let j = wait_job(&job.id);
    assert_eq!(j.state, "done", "{} {}", j.error, j.output);
    assert!(j.output.contains("Downloading https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-"), "{}", j.output);
    let seq = mock.seq();
    assert!(seq.contains(&"POST /accounts/acc1/cfd_tunnel".to_string()), "{seq:?}");
    let new_id = s(&mock.tunnels.lock().unwrap()[0], "id").to_string();
    assert_eq!(mock.config(&new_id), json!({ "ingress": [{ "service": "http_status:404" }] }));
    let f = detect(srv).unwrap();
    let t = f.targets.iter().find(|t| t.running).expect("cloudflared runs");
    assert_eq!((ex(t, "managed"), ex(t, "runner"), ex(t, "tunnelId")), ("remote".into(), "neximus".into(), new_id.clone()));
    assert!(!sh(srv, &format!("cat /proc/{}/cmdline | tr '\\0' ' '", ex(t, "pid"))).contains("--token"), "the token must not be on the command line");
    assert!(sh(srv, "stat -c %a /etc/cloudflared/neximus.env").trim() == "600");
    let rec = record_by_id(&new_id).unwrap();
    assert_eq!((s(&rec, "serverId"), s(&rec, "name"), s(&rec, "mode")), (srv, "nxtest-web", "api"));
    // again: the running tunnel is followed, not doubled
    mock.calls.lock().unwrap().clear();
    let j = wait_job(&setup(srv, None).unwrap().id);
    assert_eq!(j.state, "done", "{}", j.error);
    assert!(j.result.contains("follows"), "{}", j.result);
    assert!(!mock.seq().iter().any(|x| x.starts_with("POST")));

    // remote management through the mock: a hostname lands in the API config, Remote Access's rule stays
    mock.configs.lock().unwrap().insert(new_id.clone(), json!({ "ingress": [{ "hostname": "ssh.office.example.com", "service": "ssh://localhost:22" }, { "service": "http_status:404" }] }));
    let msg = save(srv, None, None, &input(json!({ "zoneId": "z2", "subdomain": "api", "forwardPort": 8080 }))).unwrap();
    assert!(msg.contains("updated"), "{msg}");
    let hosts: Vec<String> = mock.config(&new_id)["ingress"].as_array().unwrap().iter().map(|r| s(r, "hostname").to_string()).collect();
    assert_eq!(hosts, vec!["ssh.office.example.com", "api.example.org", ""]);
    let st = to_v(&state(srv, None).unwrap());
    assert_eq!((st["tunnel"]["managed"].clone(), st["tunnel"]["status"].clone(), st["tunnel"]["connections"].clone()), (json!("remote"), json!("healthy"), json!(2)));
    // a restart through the runner keeps the same tunnel
    let tun = resolve(srv, &f, None).unwrap();
    restart(srv, tun.target.as_ref().unwrap()).unwrap();
    let f = detect(srv).unwrap();
    assert_eq!(f.targets.iter().filter(|t| t.running).count(), 1);
    assert_eq!(ex(&f.targets[0], "tunnelId"), new_id);

    // 3. a cloudflared container (the fake docker) with its config in a mounted folder
    sh(srv, &format!("{RUNNER} stop; rm -f {RUNNER}; touch /root/docker-on"));
    let f = detect(srv).unwrap();
    let ct = f.targets.iter().find(|t| t.in_container()).expect("the container is found");
    assert_eq!((ct.id().as_str(), ex(ct, "managed"), ex(ct, "tunnelId"), ct.conf.as_str()), ("tunnel@docker:cf-local", "local".into(), TID.into(), "/etc/cfd/config.yml"));
    let msg = save(srv, Some(ct), None, &input(json!({ "zoneId": "z1", "subdomain": "box", "forwardHost": "172.17.0.1", "forwardPort": 9000 }))).unwrap();
    assert!(msg.contains("restarted"), "{msg}");
    assert!(sh(srv, "cat /srv/cfd/config.yml").contains("box.example.com"));
    let log = sh(srv, "cat /var/log/fake-docker.log");
    assert!(log.contains("exec cf-local sh -c") && log.contains("restart cf-local"), "{log}");

    set_transport(None);
    host::disconnect(srv);
    let _ = crate::os::fs::remove_dir_all(dir);
}
