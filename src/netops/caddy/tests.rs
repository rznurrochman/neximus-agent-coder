use super::*;

const SAMPLE: &str = r#"# The main Caddyfile
{
	email admin@example.com
	storage file_system /srv/caddy-data
}

(common) {
	encode gzip
}

import sites/*.caddy

app.example.com {
	reverse_proxy 127.0.0.1:3000
}

old.example.com, www.old.example.com {
	redir https://new.example.com{uri} 301
}

static.example.com {
	root * /var/www/static
	file_server
}

# a complex one
api.example.com {
	@v1 path /v1/*
	handle @v1 {
		reverse_proxy "10.0.0.5:9000" {
			header_up X-Real-IP {remote_host}
		}
	}
	handle {
		respond `{"ok": true}` 200
	}
}

http://plain.example.com {
	basicauth {
		bob $2a$14$abcdefghijklmnopqrstuv
	}
	reverse_proxy https://10.0.0.9:8443 {
		header_up Host {upstream_hostport}
		transport http {
			tls_insecure_skip_verify
		}
	}
}

gone.example.com {
	respond 404
}

commented.example.com {
	# a note
	reverse_proxy 127.0.0.1:4000
}
"#;

#[test]
fn lexer_words_quotes_comments_heredocs() {
    let lx = lex("a \"b c\" `d \"e\"` # note\nf\\\n  g <<END\n\tline 1\n\tEND 200\n").unwrap();
    let words: Vec<&str> = lx.toks.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(words, vec!["a", "b c", "d \"e\"", "f", "g", "line 1", "200"]);
    assert_eq!(lx.comments.len(), 1);
    // f and g are one logical line (backslash), the heredoc's 200 belongs to it too
    assert_eq!(lx.toks[3].lline, lx.toks[4].lline);
    assert_eq!(lx.toks[6].lline, lx.toks[5].end_lline);
    assert!(lex("a \"open").is_err());
    let esc = lex(r#"respond "say \"hi\"""#).unwrap();
    assert_eq!(esc.toks[1].text, "say \"hi\"");
    // a # inside a word is not a comment
    assert_eq!(lex("header X-A a#b").unwrap().toks[2].text, "a#b");
}

#[test]
fn parse_entries_and_identical_round_trip() {
    let doc = parse(SAMPLE).unwrap();
    let kinds: Vec<Kind> = doc.entries.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, vec![Kind::Global, Kind::Snippet, Kind::Import, Kind::Site, Kind::Site, Kind::Site, Kind::Site, Kind::Site, Kind::Site, Kind::Site]);
    assert_eq!(doc.snippets(), vec!["common"]);
    let sites = doc.sites();
    assert_eq!(sites[1].keys, vec!["old.example.com", "www.old.example.com"]);
    assert_eq!(sites[0].line, 13);
    assert!(sites[3].raw.starts_with("api.example.com {") && sites[3].raw.ends_with('}'));
    assert!(sites[6].comments && !sites[0].comments);
    assert_eq!(storage_root(&doc).as_deref(), Some("/srv/caddy-data"));
    // unchanged blocks put back give the same text, byte for byte
    for e in &doc.entries {
        assert_eq!(replace_span(SAMPLE, e.start, e.end, &e.raw), SAMPLE);
        assert_eq!(&SAMPLE[e.start..e.end], e.raw);
    }
    // nested blocks
    let api = sites[3].node.kids.as_ref().unwrap();
    assert_eq!(api[0].words(), vec!["@v1", "path", "/v1/*"]);
    assert_eq!(api[1].kids.as_ref().unwrap()[0].kids.as_ref().unwrap()[0].words(), vec!["header_up", "X-Real-IP", "{remote_host}"]);
    assert!(parse("a.com {\n\treverse_proxy x:1\n").is_err());
    assert!(parse("}\n").is_err());
}

#[test]
fn braceless_file_is_one_site() {
    let doc = parse("localhost\n\nreverse_proxy 127.0.0.1:3000\nencode gzip\n").unwrap();
    let sites = doc.sites();
    assert_eq!(sites.len(), 1);
    assert!(sites[0].braceless);
    assert_eq!(sites[0].node.kids.as_ref().unwrap().len(), 2);
    assert!(classify(sites[0], None).is_none());
    assert!(with_import("localhost\nrespond hi\n", "/etc/caddy").is_err());
}

#[test]
fn printer_round_trip() {
    let ds = vec![
        D::block(&["example.com", "www.example.com"], vec![
            D::new(&["header", "Strict-Transport-Security", "max-age=1; includeSubDomains"]),
            D::block(&["reverse_proxy", "127.0.0.1:3000"], vec![D::new(&["header_up", "Host", "{upstream_hostport}"]), D::block(&["transport", "http"], vec![D::new(&["tls_insecure_skip_verify"])])]),
            D::new(&["respond", "", "200"]),
            D::new(&["respond", "line one\nline two", "200"]),
            D::new(&["header", "X-Quote", "a \"q\""]),
        ]),
    ];
    let text = print(&ds, 0);
    assert!(text.contains("\theader Strict-Transport-Security \"max-age=1; includeSubDomains\"\n"));
    assert!(text.contains("\t\ttransport http {\n\t\t\ttls_insecure_skip_verify\n\t\t}\n"));
    let doc = parse(&text).unwrap();
    let back: Vec<D> = doc.entries.iter().map(|e| D::of(&e.node)).collect();
    assert_eq!(back, ds);
    assert_eq!(print(&back, 0), text);
}

#[test]
fn classification_of_external_blocks() {
    let doc = parse(SAMPLE).unwrap();
    let (hosts, lists) = external_items("/etc/caddy/Caddyfile", &doc);
    assert_eq!(hosts.len(), 7);
    let by = |d: &str| hosts.iter().find(|h| h.get("domains").strs().first().map(String::as_str) == Some(d)).unwrap().clone();
    let app = by("app.example.com");
    assert_eq!(app.get("editable").as_str(), "form");
    assert_eq!(app.get("kind").as_str(), "proxy");
    assert_eq!(app.get("forwardHost").as_str(), "127.0.0.1");
    assert_eq!(app.get("forwardPort").as_i64(), 3000);
    assert_eq!(app.get("scheme").as_str(), "http");
    assert_eq!(app.get("tls").as_str(), "auto");
    assert_eq!(app.get("origin").as_str(), "external");
    assert_eq!(app.get("blockIndex").as_i64(), 0);
    assert_eq!(app.get("line").as_i64(), 13);
    assert!(app.get("id").as_str().starts_with('x'));
    let old = by("old.example.com");
    assert_eq!(old.get("kind").as_str(), "redirect");
    assert_eq!(old.get("redirectTo").as_str(), "new.example.com");
    assert_eq!(old.get("redirectScheme").as_str(), "https");
    assert_eq!(old.get("code").as_i64(), 301);
    assert!(old.get("preservePath").is_true());
    let st = by("static.example.com");
    assert_eq!((st.get("kind").as_str(), st.get("root").as_str(), st.get("editable").as_str()), ("static", "/var/www/static", "form"));
    let api = by("api.example.com");
    assert_eq!((api.get("editable").as_str(), api.get("kind").as_str()), ("raw", "proxy"));
    assert!(api.get("raw").as_str().contains("@v1 path /v1/*"));
    let plain = by("plain.example.com");
    assert_eq!(plain.get("editable").as_str(), "form");
    assert_eq!(plain.get("tls").as_str(), "off");
    assert_eq!(plain.get("scheme").as_str(), "https");
    assert!(plain.get("hostHeader").is_true() && plain.get("insecureSkipVerify").is_true());
    assert_eq!(lists.len(), 1);
    assert_eq!(plain.get("accessList").as_str(), lists[0].get("id").as_str());
    assert_eq!(lists[0].get("users").arr()[0].get("username").as_str(), "bob");
    assert_eq!(by("gone.example.com").get("kind").as_str(), "dead");
    assert_eq!(by("commented.example.com").get("editable").as_str(), "raw");
    // ids follow the text: a changed block gets another id
    let changed = SAMPLE.replace("127.0.0.1:3000", "127.0.0.1:3001");
    let (h2, _) = external_items("/etc/caddy/Caddyfile", &parse(&changed).unwrap());
    assert_ne!(h2[0].get("id"), app.get("id"));
    assert_eq!(h2[1].get("id"), old.get("id"));
}

#[test]
fn small_classifications() {
    let one = |text: &str| -> Option<J> {
        let doc = parse(text).unwrap();
        classify(doc.sites()[0], Some("yabc"))
    };
    assert_eq!(one("a.com {\n\ttls internal\n\trespond 404\n}\n").unwrap().get("tls").as_str(), "internal");
    assert_eq!(one("a.com {\n\ttls me@a.com\n\tabort\n}\n").unwrap().get("tlsEmail").as_str(), "me@a.com");
    let dns = one("*.a.com {\n\ttls {\n\t\tdns cloudflare {env.CF_API_TOKEN}\n\t}\n\treverse_proxy b:1\n}\n").unwrap();
    assert_eq!((dns.get("tls").as_str(), dns.get("domains").strs()[0].as_str()), ("dns", "*.a.com"));
    let files = one("a.com {\n\ttls /etc/ssl/a.pem /etc/ssl/a.key\n\treverse_proxy b:1\n}\n").unwrap();
    assert_eq!((files.get("tls").as_str(), files.get("tlsKey").as_str()), ("files", "/etc/ssl/a.key"));
    let custom = one("a.com {\n\ttls /etc/caddy/neximus/certs/mine/fullchain.pem /etc/caddy/neximus/certs/mine/privkey.pem\n\treverse_proxy b:1\n}\n").unwrap();
    assert_eq!((custom.get("tls").as_str(), custom.get("certificate").as_str()), ("custom", "custom:mine"));
    let hsts = one("a.com {\n\theader Strict-Transport-Security \"max-age=63072000; includeSubDomains\"\n\treverse_proxy b\n}\n").unwrap();
    assert!(hsts.get("hsts").is_true() && hsts.get("hstsSubdomains").is_true());
    assert_eq!(hsts.get("forwardPort").as_i64(), 80);
    let redir = one("a.com {\n\tredir {scheme}://b.com\n}\n").unwrap();
    assert_eq!((redir.get("redirectScheme").as_str(), redir.get("code").as_i64(), redir.get("preservePath").is_true()), ("auto", 302, false));
    let idx = one("a.com {\n\troot /srv/x\n\tfile_server {\n\t\tindex index.htm default.html\n\t}\n}\n").unwrap();
    assert_eq!(idx.get("index").as_str(), "index.htm default.html");
    let ours = one("a.com {\n\timport neximus-access-abcd1234\n\treverse_proxy b:2\n}\n").unwrap();
    assert_eq!(ours.get("accessList").as_str(), "abcd1234");
    for raw in [
        "a.com:8443 {\n\trespond 404\n}\n",
        "a.com {\n\treverse_proxy /api/* b:1\n}\n",
        "a.com {\n\treverse_proxy b:1 c:1\n}\n",
        "a.com {\n\treverse_proxy b:1\n\tencode gzip\n}\n",
        "a.com {\n\tredir /x /y\n}\n",
        "a.com {\n\tredir https://b.com html\n}\n",
        "a.com {\n\trespond \"hi\" 200\n}\n",
        "a.com {\n\troot * /srv\n}\n",
        "a.com {\n\treverse_proxy b:1\n\trespond 404\n}\n",
        "http://a.com, b.com {\n\trespond 404\n}\n",
        "a.com {\n\treverse_proxy b:1 {\n\t\tlb_policy first\n\t}\n}\n",
        "a.com {\n\ttls internal {\n\t\ton_demand\n\t}\n\trespond 404\n}\n",
        ":80 {\n\trespond 404\n}\n",
    ] {
        assert!(one(raw).is_none(), "{raw}");
    }
}

fn ctx_lists() -> Vec<J> {
    vec![J::obj().with("id", J::s("acc1")).with("kind", J::s("access")).with("users", J::Arr(vec![J::obj().with("username", J::s("ann"))])).with("passAuth", J::Bool(false))]
}

#[test]
fn printed_hosts_read_back_as_the_same_form() {
    let lists = ctx_lists();
    let access = |a: &str| lists.iter().find(|l| l.get("id").as_str() == a).cloned();
    let ctx = Ctx { dir: "/etc/caddy", access: &access, keep_auth: None };
    let inputs = vec![
        ("proxy", J::obj().with("domains", J::s("a.example.com, b.example.com")).with("forwardHost", J::s("127.0.0.1")).with("forwardPort", J::n(3000))),
        ("proxy", J::obj().with("domains", J::s("s.example.com")).with("scheme", J::s("https")).with("forwardHost", J::s("10.0.0.2")).with("forwardPort", J::n(8443)).with("hostHeader", J::Bool(true)).with("insecureSkipVerify", J::Bool(true)).with("tls", J::s("internal")).with("hsts", J::Bool(true))),
        ("proxy", J::obj().with("domains", J::s("p.example.com")).with("forwardHost", J::s("::1")).with("forwardPort", J::n(80)).with("tls", J::s("off"))),
        ("proxy", J::obj().with("domains", J::s("*.w.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("tls", J::s("dns"))),
        ("proxy", J::obj().with("domains", J::s("e.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("tls", J::s("email")).with("tlsEmail", J::s("me@example.com"))),
        ("proxy", J::obj().with("domains", J::s("c.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("certificate", J::s("custom:mine"))),
        ("proxy", J::obj().with("domains", J::s("f.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("tls", J::s("files")).with("tlsCert", J::s("/etc/ssl/f.pem")).with("tlsKey", J::s("/etc/ssl/f.key"))),
        ("proxy", J::obj().with("domains", J::s("acl.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(2)).with("accessList", J::s("acc1"))),
        ("redirect", J::obj().with("domains", J::s("r.example.com")).with("redirectTo", J::s("new.example.com/path")).with("code", J::n(308))),
        ("redirect", J::obj().with("domains", J::s("r2.example.com")).with("redirectTo", J::s("new.example.com")).with("redirectScheme", J::s("https")).with("preservePath", J::Bool(false))),
        ("dead", J::obj().with("domains", J::s("d.example.com"))),
        ("static", J::obj().with("domains", J::s("st.example.com")).with("root", J::s("/var/www/st")).with("index", J::s("index.html"))),
        ("static", J::obj().with("domains", J::s("st2.example.com")).with("root", J::s("/var/www/st2"))),
    ];
    for (kind, input) in inputs {
        let item = normalize(kind, &input, Some("abcd1234".into())).unwrap();
        let text = site_text(&item, &ctx).unwrap();
        let doc = parse(&text).unwrap_or_else(|e| panic!("{text}\n{e}"));
        let form = classify(doc.sites()[0], None).unwrap_or_else(|| panic!("not a form block:\n{text}"));
        for k in ["kind", "domains", "tls", "tlsEmail", "tlsCert", "tlsKey", "certificate", "scheme", "forwardHost", "forwardPort", "hostHeader", "insecureSkipVerify", "redirectTo", "redirectScheme", "code", "preservePath", "root", "index", "hsts", "hstsSubdomains", "accessList"] {
            if item.has(k) {
                assert_eq!(form.get(k), item.get(k), "{k} of\n{text}");
            }
        }
    }
    // the access list's users lose the Authorization header on the way to the app
    let item = normalize("proxy", &J::obj().with("domains", J::s("x.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(2)).with("accessList", J::s("acc1")), None).unwrap();
    let text = site_text(&item, &ctx).unwrap();
    assert!(text.contains("import neximus-access-acc1\n") && text.contains("header_up -Authorization"), "{text}");
    // locations and custom lines
    let item = normalize("proxy", &J::obj().with("domains", J::s("l.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(2)).with("snippet", J::s("encode gzip")).with("locations", J::Arr(vec![J::obj().with("path", J::s("/api/")).with("forwardHost", J::s("api")).with("forwardPort", J::n(9)), J::obj().with("path", J::s("/ws")).with("forwardHost", J::s("ws")).with("forwardPort", J::n(7)).with("snippet", J::s("header X-A b"))])), None).unwrap();
    let text = site_text(&item, &ctx).unwrap();
    assert!(text.contains("\treverse_proxy /api/* api:9\n") && text.contains("\troute /ws* {\n\t\theader X-A b\n\t\treverse_proxy ws:7\n\t}\n") && text.contains("\tencode gzip\n"), "{text}");
    parse(&text).unwrap();
    assert!(normalize("proxy", &J::obj().with("domains", J::s("*.a.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)), None).is_err());
    assert!(normalize("proxy", &J::obj().with("domains", J::s("a.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(1)).with("snippet", J::s("handle {")), None).unwrap_err().to_string().contains("Caddy"));
    assert!(normalize("static", &J::obj().with("domains", J::s("a.com")).with("root", J::s("relative/x")), None).is_err());
}

#[test]
fn neximus_files_and_meta_lines() {
    let item = normalize("proxy", &J::obj().with("domains", J::s("m.example.com")).with("forwardHost", J::s("h")).with("forwardPort", J::n(5)), Some("abcd1234".into())).unwrap();
    let lists: Vec<J> = vec![];
    let access = |a: &str| lists.iter().find(|l| l.get("id").as_str() == a).cloned();
    let text = format!("{MARK}\n{}\n{}", ng::meta_line(&item), site_text(&item, &Ctx { dir: "/etc/caddy", access: &access, keep_auth: None }).unwrap());
    // the file is a valid Caddyfile of one site, and grep -H of its meta line gives the item back
    assert_eq!(parse(&text).unwrap().sites().len(), 1);
    let grep: String = text.lines().filter(|l| l.starts_with(META)).map(|l| format!("/etc/caddy/neximus/proxy-abcd1234.caddy.off:{l}\n")).collect();
    let back = ng::parse_meta_lines(&grep);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].1.get("forwardPort"), item.get("forwardPort"));
    assert_eq!(back[0].1.get("enabled"), &J::Bool(false));
    // an access list: a snippet with the users and IP rules
    let list = ng::normalize_access(&J::obj().with("name", J::s("team")).with("users", J::Arr(vec![J::obj().with("username", J::s("ann")).with("password", J::s("pw"))])).with("clients", J::Arr(vec![J::obj().with("address", J::s("10.0.0.0/8")).with("directive", J::s("allow")), J::obj().with("address", J::s("10.1.2.3")).with("directive", J::s("deny"))])).with("satisfyAny", J::Bool(true)), Some("acc1".into())).unwrap();
    let mut hashes = HashMap::new();
    hashes.insert("ann".to_string(), "$2a$14$hash".to_string());
    let text = access_text(&list, &hashes, "basic_auth").unwrap();
    let doc = parse(&text).unwrap();
    assert_eq!(doc.snippets(), vec!["neximus-access-acc1"]);
    assert!(text.contains("\t\tbasic_auth @nx_other_acc1 {\n\t\t\tann $2a$14$hash\n"), "{text}");
    assert!(text.contains("respond @nx_deny_acc1 403") && text.contains("not remote_ip 10.0.0.0/8"), "{text}");
    assert!(!text.contains("pw\n"));
    assert_eq!(access_hashes(&text).get("ann").map(String::as_str), Some("$2a$14$hash"));
    let mut no_any = list.clone();
    no_any.set("satisfyAny", J::Bool(false));
    let text = access_text(&no_any, &hashes, "basicauth").unwrap();
    assert!(text.contains("respond @nx_other_acc1 403") && text.contains("\t\tbasicauth {\n"), "{text}");
    assert!(access_text(&list, &HashMap::new(), "basic_auth").is_err());
    assert_eq!(basic_auth_name("v2.6.2 h1:abc"), "basicauth");
    assert_eq!(basic_auth_name("v2.8.4"), "basic_auth");
    assert_eq!(basic_auth_name("v2.10.0"), "basic_auth");
}

#[test]
fn import_line_once() {
    let text = "a.com {\n\trespond 404\n}";
    let next = with_import(text, "/etc/caddy").unwrap().unwrap();
    assert_eq!(next, format!("a.com {{\n\trespond 404\n}}\n\n{IMPORT_NOTE}\n{IMPORT_LINE}\n"));
    assert_eq!(with_import(&next, "/etc/caddy").unwrap(), None);
    assert_eq!(with_import("import /etc/caddy/neximus/*.caddy\n", "/etc/caddy").unwrap(), None);
    assert_eq!(with_import("import ./neximus/*.caddy\n", "/etc/caddy").unwrap(), None);
    assert!(with_import("import /other/neximus/*.caddy\n", "/etc/caddy").unwrap().is_some());
    assert_eq!(with_import("", "/etc/caddy").unwrap().unwrap(), format!("{IMPORT_NOTE}\n{IMPORT_LINE}\n"));
    // the imported folder is Neximus's, so its files are not read as external
    assert!(is_our_import("neximus/*.caddy", "/etc/caddy", "/etc/caddy"));
    assert!(!is_our_import("sites/*.caddy", "/etc/caddy", "/etc/caddy"));
}

#[test]
fn block_replacement_removal_and_switching_off() {
    let doc = parse(SAMPLE).unwrap();
    let sites = doc.sites();
    let old = sites[1];
    let replaced = replace_span(SAMPLE, old.start, old.end, "old.example.com {\n\trespond 404\n}\n");
    let back = parse(&replaced).unwrap();
    assert_eq!(back.sites()[1].raw, "old.example.com {\n\trespond 404\n}");
    assert_eq!(back.sites()[0].raw, sites[0].raw);
    assert_eq!(back.sites()[2].raw, sites[2].raw);
    assert!(replaced.contains("}\n\nstatic.example.com {"));
    let cut = cut_span(SAMPLE, old.start, old.end);
    assert!(cut.contains("\treverse_proxy 127.0.0.1:3000\n}\n\nstatic.example.com {"), "{cut}");
    assert_eq!(parse(&cut).unwrap().sites().len(), 6);
    // off: commented out between the markers, still listed (disabled), back on: the same text
    let off = replace_span(SAMPLE, old.start, old.end, &comment_out(&old.raw));
    let doc_off = parse(&off).unwrap();
    let s_off = doc_off.sites();
    assert_eq!(s_off.len(), 7);
    assert!(s_off[1].disabled && s_off[1].raw == old.raw);
    let (hosts, _) = external_items("/etc/caddy/Caddyfile", &doc_off);
    assert_eq!(hosts[1].get("enabled"), &J::Bool(false));
    assert_eq!(hosts[1].get("id"), external_items("/etc/caddy/Caddyfile", &doc).0[1].get("id"));
    let on = replace_span(&off, s_off[1].start, s_off[1].end, &s_off[1].raw);
    assert_eq!(on, SAMPLE);
    // the access list of an external block: its basic_auth directive is kept when the block is saved in the form
    let plain = sites[4];
    let n = auth_node(plain).unwrap();
    let keep = dedent(&SAMPLE[line_start(SAMPLE, n.start)..n.end]);
    assert_eq!(keep, "basicauth {\n\tbob $2a$14$abcdefghijklmnopqrstuv\n}");
    let (hosts, lists) = external_items("/etc/caddy/Caddyfile", &doc);
    let ph = hosts.iter().find(|h| h.get("domains").strs()[0] == "plain.example.com").unwrap();
    let item = normalize("proxy", ph, Some(ph.get("id").text())).unwrap();
    let none: Vec<J> = vec![];
    let access = |a: &str| none.iter().find(|l| l.get("id").as_str() == a).cloned();
    let text = site_text(&item, &Ctx { dir: "/etc/caddy", access: &access, keep_auth: Some(keep) }).unwrap();
    assert_eq!(text.trim_end(), plain.raw, "a form save of an unchanged block writes the same text");
    assert_eq!(lists[0].get("editable").as_str(), "form");
}

#[test]
fn certificate_storage_listing() {
    use openssl::{asn1::Asn1Time, hash::MessageDigest, pkey::PKey, rsa::Rsa, x509::{extension::SubjectAlternativeName, X509NameBuilder, X509}};
    let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "a.example.com").unwrap();
    let name = name.build();
    let mut b = X509::builder().unwrap();
    b.set_version(2).unwrap();
    b.set_subject_name(&name).unwrap();
    b.set_issuer_name(&name).unwrap();
    b.set_pubkey(&key).unwrap();
    b.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
    b.set_not_after(&Asn1Time::from_unix(1893456000).unwrap()).unwrap();
    let san = SubjectAlternativeName::new().dns("a.example.com").dns("*.a.example.com").build(&b.x509v3_context(None, None)).unwrap();
    b.append_extension(san).unwrap();
    b.sign(&key, MessageDigest::sha256()).unwrap();
    let pem = String::from_utf8(b.build().to_pem().unwrap()).unwrap();
    let data = b64(&pem);
    let listing = format!(
        "@@DIR@@\n/var/lib/caddy/.local/share/caddy\n@@CRT@@\n/var/lib/caddy/.local/share/caddy/certificates/acme-v02.api.letsencrypt.org-directory/a.example.com/a.example.com.crt\n{data}\n@@CRT@@\n/var/lib/caddy/.local/share/caddy/certificates/local/wildcard_.a.example.com/wildcard_.a.example.com.crt\n{data}\n@@CRT@@\n/root/.local/share/caddy/certificates/local/wildcard_.a.example.com/wildcard_.a.example.com.crt\n{data}\n@@CRT@@\ncustom:mine\n{data}\n@@CRT@@\n/nonsense.crt\n{data}\n"
    );
    let certs = parse_cert_listing(&listing);
    assert_eq!(certs.len(), 3, "{certs:?}");
    assert_eq!(certs[0].id, "caddy:acme-v02.api.letsencrypt.org-directory/a.example.com");
    assert_eq!(certs[0].provider, "letsencrypt");
    assert!(!certs[0].managed);
    assert_eq!(certs[0].domains, vec!["a.example.com", "*.a.example.com"]);
    assert_eq!(certs[0].expires, Some(1893456000000));
    assert_eq!((certs[1].name.as_str(), certs[1].provider.as_str()), ("*.a.example.com", "internal"));
    assert_eq!((certs[2].id.as_str(), certs[2].managed), ("custom:mine", true));
    assert_eq!(dirs_in(&listing), vec!["/var/lib/caddy/.local/share/caddy"]);
    assert_eq!(cert_files("/etc/caddy", "custom:mine").unwrap().1, "/etc/caddy/neximus/certs/mine/privkey.pem");
    assert!(cert_files("/etc/caddy", "custom:../x").is_none());
}

#[test]
fn install_urls_and_scripts() {
    assert_eq!(cloudflare_download_url("x86_64").as_deref(), Some("https://caddyserver.com/api/download?os=linux&arch=amd64&p=github.com%2Fcaddy-dns%2Fcloudflare"));
    assert_eq!(cloudflare_download_url("aarch64").as_deref(), Some("https://caddyserver.com/api/download?os=linux&arch=arm64&p=github.com%2Fcaddy-dns%2Fcloudflare"));
    assert_eq!(cloudflare_download_url("armv7l").as_deref(), Some("https://caddyserver.com/api/download?os=linux&arch=arm&arm=7&p=github.com%2Fcaddy-dns%2Fcloudflare"));
    assert_eq!(cloudflare_download_url("mips"), None);
    let cf = cloudflare_script();
    assert!(cf.contains("x86_64|amd64) nx_a='amd64' ;;") && cf.contains("arch=$nx_a&p=github.com%2Fcaddy-dns%2Fcloudflare") && cf.contains("dpkg-divert --divert /usr/bin/caddy.default"));
    let inst = install_script();
    assert!(inst.contains("dl.cloudsmith.io/public/caddy/stable") && inst.contains("copr enable -y @caddy/caddy") && inst.contains("armv7l|armv7) nx_a='armv7' ;;"));
    // both are POSIX sh
    for s in [cf, inst] {
        let out = crate::os::process::Command::new("sh").arg("-n").arg("-c").arg(&s).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(install("nx-nothing", "nginx").is_err());
}

#[test]
fn wrapping_and_messages() {
    let t = Target { engine: super::super::target::Engine::Caddy, place: Place::Container { runtime: "docker".into(), name: "web".into(), image: "caddy:2".into(), mounts: vec![] }, ..Default::default() };
    assert_eq!(wrap_in(&t, "caddy validate", true, true), "'docker' exec -i -e CF_API_TOKEN 'web' sh -c 'caddy validate'");
    assert_eq!(wrap_in(&Target::default(), "caddy validate", true, true), "caddy validate");
    let out = "{\"level\":\"info\",\"msg\":\"using provided configuration\"}\n{\"level\":\"warn\",\"msg\":\"Caddyfile input is not formatted\"}\nError: adapting config using caddyfile: unrecognized directive: bogus";
    assert_eq!(caddy_message(out), "Caddyfile input is not formatted\nError: adapting config using caddyfile: unrecognized directive: bogus");
    assert_eq!(parse_upstream("[::1]:8080"), Some(("http".into(), "[::1]".into(), 8080)));
    assert_eq!(parse_upstream("https://app.internal"), Some(("https".into(), "app.internal".into(), 443)));
    assert_eq!(parse_upstream("h2c://x:1"), None);
    assert_eq!(parse_upstream("{upstream}"), None);
    assert!(safe_path("/etc/caddy/../x").is_err() && safe_path("/etc/caddy/x y").is_err() && safe_path("/etc/caddy/neximus/a.caddy").is_ok());
}
