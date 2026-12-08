//! Tests of the pure logic: os-release, the commands of every built-in step per family, substitution and masking,
//! template JSON, the plan, the run's markers and the bash / cloud-init / Ansible generators (`bash -n` on the
//! scripts when bash is there).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::builtin;
use super::distro::{self, Family, FAMILIES};
use super::export;
use super::plan::{self, Context};
use super::runner;
use super::template::{self, PerFamily, SecretMode, Step, StepKind, Template, Var, VarKind};
use std::collections::{BTreeMap, BTreeSet};

fn os(text: &str) -> distro::OsRelease {
    distro::parse_os_release(text)
}

#[test]
fn os_release() {
    let u = os("PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\nID_LIKE=debian\nUBUNTU_CODENAME=noble\nVERSION_CODENAME=noble\n");
    assert_eq!(u.id, "ubuntu");
    assert_eq!(u.id_like, vec!["debian"]);
    assert_eq!(u.version_id, "24.04");
    assert_eq!(u.codename, "noble");
    assert_eq!(u.label(), "Ubuntu 24.04.1 LTS");
    assert_eq!(distro::family_of(&u), Ok(Family::Debian));
    let alma = os("NAME=\"AlmaLinux\"\nVERSION=\"9.4 (Seafoam Ocelot)\"\nID=\"almalinux\"\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=\"9.4\"\n# a comment\n");
    assert_eq!(alma.id_like, vec!["rhel", "centos", "fedora"]);
    assert_eq!(distro::family_of(&alma), Ok(Family::Rhel));
    assert_eq!(distro::family_of(&os("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=\"8.10\"")), Ok(Family::Rhel));
    assert_eq!(distro::family_of(&os("ID=\"rhel\"\nID_LIKE=\"fedora\"\nVERSION_ID=\"9.4\"")), Ok(Family::Rhel));
    assert_eq!(distro::family_of(&os("ID=debian\nVERSION_ID=\"12\"\nVERSION_CODENAME=bookworm")), Ok(Family::Debian));
    assert_eq!(distro::family_of(&os("NAME=\"Arch Linux\"\nID=arch\nBUILD_ID=rolling")), Ok(Family::Arch));
    assert_eq!(distro::family_of(&os("NAME=\"CachyOS Linux\"\nID=cachyos\nID_LIKE=arch")), Ok(Family::Arch));
    assert_eq!(distro::family_of(&os("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nVERSION_ID=\"22\"")), Ok(Family::Debian));
    assert!(distro::family_of(&os("ID=fedora\nVERSION_ID=40")).unwrap_err().contains("not supported"));
    assert!(distro::family_of(&os("ID=centos\nID_LIKE=\"rhel fedora\"\nVERSION_ID=\"7\"")).unwrap_err().contains("too old"));
    assert!(distro::family_of(&os("ID=ubuntu\nVERSION_ID=\"18.04\"")).unwrap_err().contains("too old"));
    assert!(distro::family_of(&os("ID=alpine\nVERSION_ID=3.20.0")).unwrap_err().contains("not supported"));
    // escapes and single quotes
    assert_eq!(os("PRETTY_NAME=\"A \\\"quoted\\\" name\"").pretty_name, "A \"quoted\" name");
    assert_eq!(os("ID='opensuse-leap'").id, "opensuse-leap");
}

#[test]
fn bash_detect_matches_rust() {
    let Some(bash) = crate::agents::which("bash") else { return };
    let dir = std::env::temp_dir().join(format!("nx-vps-detect-{}", std::process::id()));
    crate::os::fs::create_dir_all(&dir).unwrap();
    for (text, want) in [("ID=ubuntu\nID_LIKE=debian", "debian"), ("ID=almalinux\nID_LIKE=\"rhel centos fedora\"", "rhel"), ("ID=cachyos\nID_LIKE=arch", "arch"), ("ID=fedora", "unknown"), ("ID=alpine", "unknown"), ("ID=debian", "debian")] {
        let f = dir.join("os-release");
        crate::os::fs::write(&f, text).unwrap();
        let script = format!("{}\nnx_family", distro::BASH_DETECT.replace("/etc/os-release", &f.to_string_lossy()));
        let out = crate::os::process::Command::new(&bash).args(["-c", &script]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), want, "{text}");
    }
    let _ = crate::os::fs::remove_dir_all(dir);
}

fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@laptop";

/// Values that turn every step of the built-in templates on.
fn everything() -> BTreeMap<String, String> {
    values(&[
        ("user", "deploy"),
        ("pubkey", KEY),
        ("ssh_port", "2222"),
        ("extra_ports", "8080 51820/udp"),
        ("hostname", "web1"),
        ("sudo_nopasswd", "true"),
        ("sites", "example.com php\napi.example.com node\nml.example.com python 8100"),
        ("le_email", "ops@example.com"),
        ("sql_db", "mariadb"),
        ("redis", "true"),
        ("portainer", "true"),
        ("traefik", "true"),
        ("traefik_email", "ops@example.com"),
        ("compose_file", "/tmp/x.yml"),
        ("compose_file_b64", "c2VydmljZXM6IHt9Cg=="),
    ])
}

fn ctx() -> Context {
    Context { host: "203.0.113.7".into(), current_port: 22, login_user: "root".into() }
}

fn secrets_given() -> BTreeSet<String> {
    BTreeSet::new()
}

#[test]
fn every_step_has_a_command_per_family() {
    for t in builtin::all() {
        template::validate(&t).unwrap();
        assert!(t.undeclared().is_empty(), "{}: undeclared {:?}", t.id, t.undeclared());
        for s in &t.steps {
            if s.kind == StepKind::TestLogin {
                assert!(s.cmd.is_empty());
                continue;
            }
            // the SELinux port label is the only RHEL-only step
            for f in FAMILIES {
                let c = s.cmd.get(f);
                if s.id == "selinux-port" && f != Family::Rhel {
                    assert!(c.is_empty());
                    continue;
                }
                assert!(!c.trim().is_empty(), "{} has no {} command", s.id, f.key());
            }
        }
    }
    // the package and service names of each family
    let w = builtin::web();
    let cmd = |t: &Template, id: &str, f: Family| t.steps.iter().find(|s| s.id == id).unwrap().cmd.get(f).to_string();
    assert!(cmd(&w, "certbot", Family::Debian).contains("python3-certbot-nginx"));
    assert!(cmd(&w, "certbot", Family::Rhel).contains("epel-release") && cmd(&w, "certbot", Family::Rhel).contains("python3-certbot-nginx"));
    assert!(cmd(&w, "certbot", Family::Arch).contains("certbot-nginx") && !cmd(&w, "certbot", Family::Arch).contains("python3-"));
    assert!(cmd(&w, "php", Family::Debian).contains("systemctl enable --now php$PHPV-fpm"));
    assert!(cmd(&w, "php", Family::Rhel).contains("systemctl enable --now php-fpm"));
    assert!(cmd(&w, "mysql", Family::Debian).contains("mariadb-server"));
    assert!(cmd(&w, "mysql", Family::Rhel).contains("mariadb-server") && cmd(&w, "mysql", Family::Rhel).contains("mysqld"));
    assert!(cmd(&w, "mysql", Family::Arch).contains("mariadb-install-db"));
    assert!(cmd(&w, "postgres", Family::Rhel).contains("postgresql-setup --initdb"));
    assert!(cmd(&w, "postgres", Family::Arch).contains("initdb"));
    assert!(cmd(&w, "redis", Family::Debian).contains("redis-server"));
    assert!(cmd(&w, "redis", Family::Rhel).contains("dnf -y install redis"));
    assert!(cmd(&w, "redis", Family::Arch).contains("valkey"));
    let h = builtin::hardening();
    assert!(cmd(&h, "fail2ban", Family::Rhel).contains("epel-release"));
    assert!(cmd(&h, "firewall", Family::Debian).contains("ufw --force enable"));
    assert!(cmd(&h, "firewall", Family::Rhel).contains("firewall-cmd --reload"));
    assert!(cmd(&h, "firewall", Family::Arch).contains("pacman -S --needed --noconfirm ufw"));
    assert!(cmd(&h, "auto-updates", Family::Debian).contains("unattended-upgrades"));
    assert!(cmd(&h, "auto-updates", Family::Rhel).contains("dnf-automatic.timer"));
    assert!(cmd(&h, "auto-updates", Family::Arch).starts_with("echo"));
    assert!(cmd(&h, "selinux-port", Family::Rhel).contains("semanage port -a -t ssh_port_t"));
    assert!(cmd(&h, "user", Family::Debian).contains("usermod -aG sudo"));
    assert!(cmd(&h, "user", Family::Rhel).contains("usermod -aG wheel"));
    let d = builtin::docker();
    assert!(cmd(&d, "docker", Family::Debian).contains("download.docker.com/linux/$D"));
    assert!(cmd(&d, "docker", Family::Rhel).contains("docker-ce.repo"));
    assert!(cmd(&d, "docker", Family::Arch).contains("pacman -S --needed --noconfirm docker docker-compose"));
    let v = builtin::dev();
    assert!(cmd(&v, "agent-claude", Family::Debian).contains("@anthropic-ai/claude-code"));
    assert!(cmd(&v, "agent-codex", Family::Rhel).contains("@openai/codex"));
    assert!(cmd(&v, "agent-gemini", Family::Arch).contains("@google/gemini-cli"));
    assert!(cmd(&v, "agent-opencode", Family::Arch).contains("opencode-ai"));
}

#[test]
fn substitution_and_masking() {
    let v = values(&[("user", "deploy"), ("domain", "a.com")]);
    let secrets: BTreeSet<String> = ["db_password".to_string()].into();
    let mut missing = BTreeSet::new();
    let t = "useradd {{user}} && echo '{{ db_password }}' {{domain}} {{nope}} {{.Names}}";
    assert_eq!(template::subst(t, &v, &secrets, SecretMode::Mask, &mut missing), "useradd deploy && echo '••••••••' a.com {{nope}} {{.Names}}");
    assert_eq!(missing.into_iter().collect::<Vec<_>>(), vec!["nope"]);
    let kept = template::subst(t, &v, &secrets, SecretMode::Keep, &mut BTreeSet::new());
    assert!(kept.contains("{{db_password}}"));
    let filled = template::fill_secrets(&kept, &secrets, &|_| "s3cretValue".into());
    assert!(filled.contains("echo 's3cretValue'"));
    assert_eq!(template::mask_values("pw is s3cretValue!", &["s3cretValue".into()]), "pw is ••••••••!");
    assert_eq!(template::mask_values("short ab", &["ab".into()]), "short ab");
    // conditions
    let c = values(&[("a", "true"), ("b", "false"), ("w", "nginx"), ("rt", "php node")]);
    assert!(template::eval_when("", &c));
    assert!(template::eval_when("a", &c));
    assert!(!template::eval_when("b", &c));
    assert!(template::eval_when("!b && w == nginx", &c));
    assert!(template::eval_when("b || w != caddy", &c));
    assert!(template::eval_when("rt has node", &c));
    assert!(template::eval_when("a == {{a}} && w != {{a}}", &c));
    assert!(!template::eval_when("rt has python", &c));
    assert!(!template::eval_when("missing", &c));
    assert!(template::parse_when("a && && b").is_err());
}

#[test]
fn template_json_round_trip() {
    let mut t = builtin::hardening();
    t.id = "custom-1".into();
    t.name = "My hardening".into();
    t.based_on = "hardening".into();
    let json = template::to_json(&t);
    assert!(json.contains("\"neximusVpsTemplate\": 1"));
    assert!(!json.contains("\"builtin\""));
    let back = template::from_json(&json).unwrap();
    assert_eq!(back.len(), 1);
    let mut want = t.clone();
    want.builtin = false;
    assert_eq!(back[0], want);
    // a list, and errors
    let two = format!("[{json},{json}]");
    assert_eq!(template::from_json(&two).unwrap().len(), 2);
    assert!(template::from_json("{\"name\": \"x\", \"steps\": [{\"id\": \"a\", \"name\": \"A\"}, {\"id\": \"a\", \"name\": \"B\"}]}").is_err());
    assert!(template::from_json("not json").is_err());
    assert!(template::from_json("{\"name\": \"\"}").is_err());
    // a per-family text written for one family only
    let s: Step = serde_json::from_str("{\"id\":\"x\",\"name\":\"X\",\"cmd\":{\"debian\":\"apt-get install -y x\"}}").unwrap();
    assert_eq!(s.cmd.get(Family::Debian), "apt-get install -y x");
    assert_eq!(s.cmd.get(Family::Arch), "");
    // the variables' text format
    let text = template::vars_to_text(&builtin::web().vars);
    let vars = template::vars_from_text(&text, &builtin::web().vars).unwrap();
    assert_eq!(vars, builtin::web().vars);
    assert!(template::vars_from_text("1bad | text", &[]).is_err());
    assert!(template::vars_from_text("a | choice | A", &[]).is_err());
}

#[test]
fn values_are_checked() {
    let vars = plan::merged_vars(&[builtin::hardening(), builtin::web()]);
    let bad = values(&[("user", "Root;rm"), ("ssh_port", "99999"), ("le_email", "nope"), ("sites", "bad_domain php")]);
    let errs = plan::normalize_values(&vars, &bad).unwrap_err();
    assert_eq!(errs.len(), 4, "{errs:?}");
    let ok = plan::normalize_values(&vars, &values(&[("extra_ports", "80, 443/tcp 51820/udp 80"), ("sites", "Example.com\napi.example.com node\nb.example.com node")])).unwrap();
    assert_eq!(ok["extra_ports"], "80/tcp 443/tcp 51820/udp");
    assert_eq!(ok["sites"], "example.com php\napi.example.com node 3000\nb.example.com node 3001");
    assert_eq!(ok["user"], "deploy");
    let key = Var { key: "k".into(), kind: VarKind::Key, ..Default::default() };
    assert_eq!(plan::check_value(&key, KEY).unwrap(), KEY);
    assert!(plan::check_value(&key, "ssh-ed25519 AAAA 'x'").is_err());
    assert!(plan::check_value(&Var { key: "p".into(), kind: VarKind::Secret, ..Default::default() }, "a$b").is_err());
    assert!(plan::check_value(&Var { key: "u".into(), check: "user".into(), ..Default::default() }, "root").is_err());
}

#[test]
fn plan_orders_and_expands() {
    let ts = vec![builtin::web(), builtin::hardening(), builtin::docker(), builtin::dev()];
    let p = plan::prepare(&ts, &everything(), &secrets_given(), &ctx(), Family::Debian).unwrap();
    let ids: Vec<&str> = p.steps.iter().map(|s| s.uid.as_str()).collect();
    // hardening's lock-down last, after the test
    assert_eq!(&ids[ids.len() - 3..], &["ssh-port", "test-login", "ssh-lockdown"]);
    assert_eq!(ids[0], "update");
    // a step per site, node only once (web and dev both have it)
    assert_eq!(ids.iter().filter(|i| i.starts_with("site-nginx#")).count(), 3);
    assert_eq!(ids.iter().filter(|i| **i == "node").count(), 1);
    assert!(ids.contains(&"site-python#3") && !ids.contains(&"site-python#1"));
    assert!(!ids.contains(&"selinux-port"), "Debian has no SELinux step");
    assert!(p.not_applicable.iter().any(|n| n.contains("SELinux")));
    let nginx = p.steps.iter().find(|s| s.uid == "site-nginx#3").unwrap();
    assert!(nginx.cmd.contains("server_name ml.example.com;") && nginx.cmd.contains("proxy_pass http://127.0.0.1:8100;"));
    // secrets stay placeholders in the plan
    let db = p.steps.iter().find(|s| s.uid == "mysql-db").unwrap();
    assert!(db.cmd.contains("IDENTIFIED BY '{{db_password}}'"));
    assert!(plan::masked(&db.cmd, &p.secrets).contains("IDENTIFIED BY '••••••••'"));
    // derived
    assert_eq!(p.values["ssh_ports"], "22,2222");
    assert_eq!(p.values["sites.runtime"], "php node python");
    let fw = p.steps.iter().find(|s| s.uid == "firewall").unwrap();
    assert_eq!(fw.ports, vec!["22/tcp", "2222/tcp", "8080/tcp", "51820/udp"]);
    assert!(p.warnings.iter().any(|w| w.contains("Traefik")));
    // RHEL gets the SELinux step and EPEL
    let r = plan::prepare(&ts, &everything(), &secrets_given(), &ctx(), Family::Rhel).unwrap();
    assert!(r.steps.iter().any(|s| s.uid == "selinux-port" && s.cmd.contains("-p tcp 2222")));
    // key-only SSH without a key is refused; Caddy needs an e-mail
    let mut v = everything();
    v.insert("pubkey".into(), String::new());
    assert!(plan::prepare(&ts, &v, &secrets_given(), &ctx(), Family::Debian).unwrap_err()[0].contains("public key"));
    let mut v = everything();
    v.insert("web_server".into(), "caddy".into());
    v.insert("le_email".into(), String::new());
    assert!(plan::prepare(&ts, &v, &secrets_given(), &ctx(), Family::Debian).unwrap_err()[0].contains("Caddy"));
    // everything off in the hardening: no step
    let off = values(&[("update", "false"), ("user", ""), ("ssh_lockdown", "false"), ("firewall", "false"), ("fail2ban", "false"), ("auto_updates", "false"), ("swap_mb", "0"), ("timezone", ""), ("locale", "")]);
    let few = plan::prepare(&[builtin::hardening()], &off, &secrets_given(), &ctx(), Family::Arch).unwrap();
    assert!(few.steps.is_empty(), "{:?}", few.steps.iter().map(|s| &s.uid).collect::<Vec<_>>());
}

#[test]
fn step_script_and_markers() {
    let s = runner::step_script("abc123", 4, "Install x", "apt-get install -y x", "command -v x");
    assert!(s.starts_with("#!/bin/bash\n"));
    assert!(s.contains("set -eo pipefail\napt-get install -y x\n"));
    assert!(!s.contains("__NX:abc123:4:RC"), "the marker is never in the script whole");
    let term = "$ sudo bash /root/.neximus-vps/abc123-4.sh\n\n__NX:abc123:4:START__\nReading lists...\nDone\n\n__NX:abc123:4:RC=0__\n$ ";
    assert_eq!(runner::find_outcome(term, "abc123", 4), Some(runner::Outcome::Code(0)));
    assert_eq!(runner::find_outcome(term, "abc123", 3), None);
    assert_eq!(runner::extract_log(term, "abc123", 4), "Reading lists...\nDone");
    assert_eq!(runner::find_outcome("__NX:abc123:4:START__\n__NX:abc123:4:SKIP__", "abc123", 4), Some(runner::Outcome::Skip));
    assert_eq!(runner::find_outcome("__NX:n:1:RC=100__", "n", 1), Some(runner::Outcome::Code(100)));
    let pw = runner::generate_password();
    assert_eq!(pw.len(), 24);
    assert!(pw.chars().all(|c| c.is_ascii_alphanumeric()));
    // the script runs: skip, success and failure
    let Some(bash) = crate::agents::which("bash") else { return };
    let dir = std::env::temp_dir().join(format!("nx-vps-step-{}", std::process::id()));
    crate::os::fs::create_dir_all(&dir).unwrap();
    let run = |cmd: &str, check: &str| {
        let f = dir.join("s.sh");
        crate::os::fs::write(&f, runner::step_script("n1", 0, "t", cmd, check)).unwrap();
        let out = crate::os::process::Command::new(&bash).arg(&f).output().unwrap();
        assert!(!f.nx_exists(), "the script deletes itself");
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string())
    };
    let (code, out) = run("echo hi", "false");
    assert_eq!((code, runner::find_outcome(&out, "n1", 0)), (Some(0), Some(runner::Outcome::Code(0))));
    assert_eq!(runner::extract_log(&out, "n1", 0), "hi");
    let (_, out) = run("echo hi", "true");
    assert_eq!(runner::find_outcome(&out, "n1", 0), Some(runner::Outcome::Skip));
    let (code, out) = run("false\necho never", "");
    assert_eq!((code, runner::find_outcome(&out, "n1", 0)), (Some(1), Some(runner::Outcome::Code(1))));
    assert!(!out.contains("never"));
    let _ = crate::os::fs::remove_dir_all(dir);
}

fn meta() -> export::Meta {
    export::Meta { title: "VPS setup: Custom".into(), generated_at: "2026-11-16 10:00".into(), host: "203.0.113.7".into(), port: 22, user: "root".into(), secret_labels: [("pw".to_string(), "The password".to_string())].into() }
}

fn tiny() -> Template {
    Template {
        id: "t".into(),
        name: "Tiny".into(),
        vars: vec![Var { key: "name".into(), default: "world".into(), ..Default::default() }, Var { key: "pw".into(), kind: VarKind::Secret, ..Default::default() }],
        steps: vec![
            Step { id: "hello".into(), name: "Hello {{name}}".into(), order: 1, cmd: PerFamily::all("echo hello {{name}}"), check: PerFamily::all("[ -f /tmp/{{name}} ]"), ..Default::default() },
            Step { id: "pkg".into(), name: "Package".into(), order: 2, cmd: PerFamily::of("apt-get install -y x", "dnf -y install x", ""), rollback: PerFamily::of("apt-get remove -y x", "", ""), ..Default::default() },
            Step { id: "pw".into(), name: "Password".into(), order: 3, cmd: PerFamily::all("echo \"u:{{pw}}\" | chpasswd"), ..Default::default() },
        ],
        ..Default::default()
    }
}

fn plans(ts: &[Template], v: &BTreeMap<String, String>) -> Vec<(Family, plan::Plan)> {
    FAMILIES.into_iter().map(|f| (f, plan::prepare(ts, v, &secrets_given(), &ctx(), f).unwrap())).collect()
}

#[test]
fn bash_golden() {
    let p = plans(&[tiny()], &BTreeMap::new());
    let s = export::bash(&p, &meta(), None);
    let want_steps = "check_1() {\n:\n[ -f /tmp/world ]\n}\n# 1. Hello world\nstep_1() {\n:\necho hello world\n}\n\n# 2. Package\nstep_2() {\n:\ncase \"$NX_FAMILY\" in\ndebian)\napt-get install -y x\n;;\nrhel)\ndnf -y install x\n;;\nesac\n}\n# Rollback of step 2:\n# [debian]\n# apt-get remove -y x\n\n# 3. Password\nstep_3() {\n:\necho \"u:${NX_PW}\" | chpasswd\n}\n\nnx_step 'Hello world' 'debian rhel arch' check_1 step_1\nnx_step 'Package' 'debian rhel' '' step_2\nnx_step 'Password' 'debian rhel arch' '' step_3\n";
    assert!(s.contains(want_steps), "{s}");
    assert!(s.contains("set -euo pipefail"));
    assert!(s.contains("if [ -z \"${NX_PW:-}\" ]; then\n  NX_PW=$(nx_secret)\n  (umask 077; printf '%s=%s  # %s\\n' 'pw' \"$NX_PW\" 'The password' >> /root/neximus-credentials)\nfi"));
    // revealed only when asked
    let reveal: BTreeMap<String, String> = [("pw".to_string(), "hunter22".to_string())].into();
    assert!(!s.contains("hunter22"));
    assert!(export::bash(&p, &meta(), Some(&reveal)).contains("echo \"u:hunter22\" | chpasswd"));
}

fn bash_n(script: &str, label: &str) {
    let Some(bash) = crate::agents::which("bash") else { return };
    let f = std::env::temp_dir().join(format!("nx-vps-{}-{label}.sh", std::process::id()));
    crate::os::fs::write(&f, script).unwrap();
    let out = crate::os::process::Command::new(bash).arg("-n").arg(&f).output().unwrap();
    let _ = crate::os::fs::remove_file(&f);
    assert!(out.status.success(), "bash -n {label}: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn generated_scripts_parse() {
    let ts = vec![builtin::hardening(), builtin::web(), builtin::docker(), builtin::dev()];
    for sql in ["mariadb", "mysql", "postgresql", "none"] {
        for web in ["nginx", "caddy"] {
            let mut v = everything();
            v.insert("sql_db".into(), sql.into());
            v.insert("web_server".into(), web.into());
            let p = plans(&ts, &v);
            bash_n(&export::bash(&p, &meta(), None), &format!("all-{sql}-{web}"));
            // every step alone, as the live runner sends it, for every family
            for (f, pl) in &p {
                for (i, st) in pl.steps.iter().enumerate() {
                    let secrets: BTreeMap<String, String> = [("db_password", "x1"), ("redis_password", "x2"), ("user_password", "x3")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
                    let (cmd, check, _) = runner::fill(st, &secrets);
                    bash_n(&runner::step_script("n", i, &st.name, &cmd, &check), &format!("{}-{}-{sql}-{web}", f.key(), st.uid.replace('#', "_")));
                    assert!(!cmd.contains("{{") || cmd.contains("{{.Names}}"), "{} has an unfilled variable: {cmd}", st.uid);
                }
            }
        }
    }
    bash_n(&export::bash(&plans(&[tiny()], &BTreeMap::new()), &meta(), None), "tiny");
}

#[test]
fn cloud_init_and_ansible() {
    let ts = vec![builtin::hardening(), builtin::docker()];
    let p = plans(&ts, &everything());
    let ci = export::cloud_init(&p, &meta(), None);
    assert!(ci.starts_with("#cloud-config\n"));
    assert!(ci.contains("package_update: true\npackage_upgrade: true\n"));
    assert!(ci.contains("hostname: \"web1\""));
    assert!(ci.contains(&format!("    ssh_authorized_keys:\n      - \"{KEY}\"")));
    assert!(ci.contains("    sudo: \"ALL=(ALL) NOPASSWD:ALL\""));
    assert!(ci.contains("runcmd:\n  - [bash, /root/neximus-setup.sh]\n"));
    use base64::Engine;
    let b64 = ci.split("content: ").nth(1).unwrap().lines().next().unwrap();
    let script = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b64).unwrap()).unwrap();
    bash_n(&script, "cloud-init");
    let a = export::ansible(&p, &meta(), None);
    let pb = &a.playbook;
    assert!(pb.contains("  hosts: vps\n  become: true\n"));
    assert!(pb.contains("    - name: user_password\n      prompt: \"user_password\"\n      private: true"));
    assert!(pb.contains("ansible.builtin.apt: { update_cache: true, upgrade: dist }"));
    assert!(pb.contains("ansible.posix.authorized_key: { user: \"deploy\", key: \""));
    assert!(pb.contains("ansible.builtin.blockinfile:"));
    assert!(pb.contains("delegate_to: localhost"), "the login test runs from the controller");
    assert!(pb.contains("ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new -p 2222 deploy@{{ ansible_host }} true"));
    // docker formats are kept literal; a family-specific shell task with its guard
    assert!(pb.contains("{% raw %}docker ps -a --format '{{.Names}}' | grep -qx portainer{% endraw %}"));
    assert!(pb.contains("when:\n        - ansible_os_family == \"Debian\"\n        - nx_check_"));
    assert!(pb.contains("  handlers:\n    - name: reload sshd\n"));
    assert!(!pb.contains('\t'), "no tabs in YAML");
    assert_eq!(a.inventory.lines().nth(2).unwrap(), "203.0.113.7 ansible_host=203.0.113.7 ansible_port=22 ansible_user=root");
    // secrets: Jinja variables, raw blocks around literal braces
    assert_eq!(export::jinja_safe("a '{{pw}}' {{.X}}", &["pw".into()], None), "a '{{ pw }}{% raw %}' {{.X}}{% endraw %}");
}

#[test]
fn run_state_and_report() {
    let p = plan::prepare(&[builtin::hardening()], &everything(), &secrets_given(), &ctx(), Family::Debian).unwrap();
    let mut run = runner::Run {
        id: "r1".into(),
        title: "Setup of web1".into(),
        template_names: vec!["Basic hardening".into()],
        family: Some(Family::Debian),
        distro: "Ubuntu 24.04 LTS".into(),
        target: runner::Target { host: "203.0.113.7".into(), port: 22, user: "root".into(), ..Default::default() },
        values: p.values.clone(),
        secrets: [("user_password".to_string(), "nx1:xxxx".to_string())].into(),
        secret_labels: [("user_password".to_string(), "Password of the new user".to_string())].into(),
        steps: p.steps.iter().map(|s| runner::RunStep { step: s.clone(), ..Default::default() }).collect(),
        ..Default::default()
    };
    run.original = run.target.clone();
    run.steps[0].status = runner::Status::Running;
    run.status = runner::RunStatus::Running;
    let back = runner::Run::from_json(&run.to_json()).unwrap();
    assert_eq!(back.steps[0].status, runner::Status::Pending, "a running step starts over after a restart");
    assert_eq!(back.status, runner::RunStatus::Paused);
    assert!(!back.login_tested(back.steps.len()));
    for s in &mut run.steps {
        s.status = runner::Status::Done;
    }
    run.steps[1].status = runner::Status::Failed;
    run.steps[1].error = "boom".into();
    run.steps[1].log = "E: something".into();
    assert_eq!(run.next_index(), Some(1));
    let ports = run.open_ports();
    assert!(ports.contains(&"2222/tcp".to_string()) && !ports.contains(&"22/tcp".to_string()), "{ports:?}");
    let md = super::report::markdown(&run);
    assert!(md.starts_with("# VPS setup report: Setup of web1\n"));
    assert!(md.contains("| ✗ |") && md.contains("boom"));
    assert!(md.contains("**Password of the new user** (`user_password`): stored, hidden"));
    assert!(!md.contains("nx1:xxxx"));
    assert!(md.contains("```bash\nswapoff /swapfile"));
    assert!(md.contains("E: something"));
}

/// The live runner end to end against a throwaway sshd of this user on 127.0.0.1 (temporary keys, HOME and
/// known_hosts; no sudo, no package): `NEXIMUS_SSHD_TEST=1 cargo test vps_live -- --nocapture`.
#[test]
fn vps_live() {
    use crate::os::process::{Command, Stdio};
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    if std::env::var("NEXIMUS_SSHD_TEST").is_err() || !std::path::Path::new("/usr/bin/sshd").nx_exists() {
        return;
    }
    let _env = crate::remote::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join(format!("nx-vps-sshd-{}", std::process::id()));
    let home = tmp.join("home");
    let ssh_dir = tmp.join("ssh");
    crate::os::fs::create_dir_all(&home).unwrap();
    crate::os::fs::create_dir_all(&ssh_dir).unwrap();
    std::env::set_var("NEXIMUS_SSH_DIR", &ssh_dir);
    let host_key = tmp.join("host_ed25519");
    assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&host_key).status().unwrap().success());
    let key = ssh_dir.join("id_vps");
    assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", "vps-test", "-f"]).arg(&key).status().unwrap().success());
    let auth = tmp.join("authorized_keys");
    crate::os::fs::copy(key.with_extension("pub"), &auth).unwrap();
    let port = 24000 + (std::process::id() % 2000) as u16;
    let mut sshd = Command::new("/usr/bin/sshd")
        .args(["-D", "-e", "-f", "/dev/null"])
        .arg("-o").arg(format!("Port={port}"))
        .arg("-o").arg("ListenAddress=127.0.0.1")
        .arg("-o").arg(format!("HostKey={}", host_key.display()))
        .arg("-o").arg(format!("AuthorizedKeysFile={}", auth.display()))
        .arg("-o").arg("StrictModes=no")
        .arg("-o").arg("UsePAM=no")
        .arg("-o").arg("MaxAuthTries=30")
        .arg("-o").arg(format!("SetEnv=HOME={}", home.display()))
        .arg("-o").arg(format!("PidFile={}", tmp.join("pid").display()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let user = std::env::var("USER").unwrap();
    let mut target = runner::Target { host: "127.0.0.1".into(), port, user: user.clone(), identity_file: key.to_string_lossy().into(), ..Default::default() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // the host key question, then the distro of this machine
        let fp = match runner::detect(&target, None) {
            Err(crate::remote::ssh::ConnectError::HostKey(k)) => k.fingerprint,
            other => panic!("expected a host key question, got {:?}", other.map(|d| d.os)),
        };
        let d = runner::detect(&target, Some(fp.clone())).unwrap();
        let local = distro::parse_os_release(&crate::os::fs::read_to_string("/etc/os-release").unwrap());
        assert_eq!(d.os, local);
        assert_eq!(d.user, user);
        assert_eq!(d.fingerprint, fp);
        target.known_host_key = fp;
        // the terminal: the system's ssh, as the panel starts it (its own known_hosts, no config)
        let mut srv = target.server_json();
        srv["args"] = serde_json::json!(format!("-F /dev/null -o UserKnownHostsFile={} -o StrictHostKeyChecking=accept-new -o IdentitiesOnly=yes", tmp.join("known_hosts").display()));
        let (program, args, env) = crate::remote::ssh::terminal_launch(&srv, None).unwrap();
        let session = crate::term::Session::spawn(crate::term::Launch { program, args, cwd: tmp.to_string_lossy().into(), env, banner: String::new() }, 120, 32).unwrap();
        let cancel = AtomicBool::new(false);
        let marker = home.join("done-marker");
        let step = |idx: usize, cmd: &str, check: &str| {
            let nonce = runner::nonce();
            let script = runner::step_script(&nonce, idx, "test", cmd, check);
            let path = runner::upload(&target, &format!("{nonce}-{idx}.sh"), &script).unwrap();
            assert!(path.starts_with(&home.to_string_lossy().to_string()), "the script goes to the session's HOME: {path}");
            runner::run_in_terminal(session.as_ref(), &path, true, &nonce, idx, &cancel).unwrap()
        };
        let check = format!("[ -f {} ]", marker.display());
        let (o, log) = step(0, &format!("echo making it\ntouch {}", marker.display()), &check);
        assert_eq!(o, runner::Outcome::Code(0));
        assert!(log.contains("making it"), "{log}");
        assert!(marker.nx_exists());
        // idempotent: the check skips it now
        let (o, _) = step(1, "echo again", &check);
        assert_eq!(o, runner::Outcome::Skip);
        // a failure stops the step with its code
        let (o, log) = step(2, "echo before\nexit 7\necho after", "");
        assert_eq!(o, runner::Outcome::Code(7));
        assert!(log.contains("before") && !log.contains("after"), "{log}");
        // the scripts deleted themselves
        assert_eq!(crate::os::fs::read_dir(home.join(".neximus-vps")).unwrap().count(), 0);
        // the safety check: a NEW login with the key (this user is in wheel or not: both answers are handled)
        let new = runner::NewLogin { user: user.clone(), port, private_key: key.to_string_lossy().into() };
        let groups = String::from_utf8_lossy(&Command::new("id").arg("-nG").output().unwrap().stdout).to_string();
        let r = runner::test_login(&target, &new, None);
        if groups.split_whitespace().any(|g| g == "wheel" || g == "sudo") {
            assert!(r.as_ref().unwrap().contains("Logged in as"), "{r:?}");
        } else {
            assert!(r.unwrap_err().contains("not in the sudo"));
        }
        // a wrong port or key fails, so a lock-down would not run
        assert!(runner::test_login(&target, &runner::NewLogin { port: port + 1, ..new.clone() }, None).is_err());
        assert!(runner::test_login(&target, &runner::NewLogin { private_key: host_key.to_string_lossy().into(), ..new }, None).is_err());
        session.stop();
    }));
    let _ = sshd.kill();
    let _ = sshd.wait();
    std::env::remove_var("NEXIMUS_SSH_DIR");
    let _ = crate::os::fs::remove_dir_all(&tmp);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}
