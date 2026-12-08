//! The Firewall menu's server side (legacy/server/firewall.js): ufw, firewalld and plain iptables / ip6tables over
//! the host's connection. Reading and changing the firewall needs root.
//!
//! Every change can carry a safety net, because a wrong rule can lock you out of a server you only reach over SSH:
//! the current rules are copied to a folder on the server first and a timer there puts them back after
//! REVERT_SECONDS, unless Neximus can still open a NEW SSH login after the change and cancels the timer. A change
//! whose command fails is undone at once.
use super::host::{self, Opts};
use super::{err, fail, sections, shq, Fail, Out, R};
use std::collections::HashMap;

const PATH: &str = "export PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH\"";
pub const REVERT_SECONDS: u32 = 45;
const STALE: &str = "Neximus: changed meanwhile";

// ---------- arguments ----------

/// Splits a rule typed as text into arguments, like a shell would (quotes and backslashes), without running anything.
pub fn split_args(text: &str) -> R<Vec<String>> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut quote: Option<char> = None;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' && i + 1 < chars.len() {
                i += 1;
                cur.get_or_insert_with(String::new).push(chars[i]);
            } else {
                cur.get_or_insert_with(String::new).push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            cur.get_or_insert_with(String::new);
        } else if c.is_whitespace() {
            if let Some(w) = cur.take() {
                out.push(w);
            }
        } else if c == '\\' && i + 1 < chars.len() {
            i += 1;
            cur.get_or_insert_with(String::new).push(chars[i]);
        } else {
            cur.get_or_insert_with(String::new).push(c);
        }
        i += 1;
    }
    if quote.is_some() {
        return fail("A quote in the rule is not closed.");
    }
    if let Some(w) = cur {
        out.push(w);
    }
    if out.iter().any(|a| a.contains(['\0', '\r', '\n'])) {
        return fail("A rule must be one line.");
    }
    Ok(out)
}

fn args(list: &[String]) -> String {
    list.iter().map(|a| shq(a)).collect::<Vec<_>>().join(" ")
}

fn check(value: &str, ok: impl Fn(&str) -> bool, what: &str) -> R<String> {
    let v = value.trim();
    if !ok(v) {
        return fail(format!("\"{v}\" is not a valid {what}."));
    }
    Ok(v.to_string())
}

fn re(p: &str) -> regex::Regex {
    regex::Regex::new(p).unwrap()
}

// ---------- ufw ----------

pub const UFW_ACTIONS: &[&str] = &["allow", "deny", "reject", "limit"];
const UFW_POLICIES: &[&str] = &["allow", "deny", "reject"];

/// "allow from 10.0.0.0/8 to any port 22 proto tcp" as typed after `ufw`: only a rule, never another ufw command.
fn ufw_rule(text: &str) -> R<Vec<String>> {
    let a = split_args(text)?;
    let first = if a.first().map(String::as_str) == Some("route") { a.get(1) } else { a.first() };
    if !first.is_some_and(|f| UFW_ACTIONS.contains(&f.as_str())) {
        return fail("A ufw rule starts with allow, deny, reject or limit (or \"route allow ...\").");
    }
    Ok(a)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UfwRule {
    pub index: usize,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Ufw {
    pub active: bool,
    pub incoming: String,
    pub outgoing: String,
    pub routed: String,
    pub logging: String,
    pub rules: Vec<UfwRule>,
    pub apps: Vec<String>,
}

pub fn parse_ufw(text: &str) -> Ufw {
    let s = sections(text);
    let part = |i: usize| s.get(i).cloned().unwrap_or_default();
    let (status, added, defaults, conf, apps) = (part(0), part(1), part(2), part(3), part(4));
    let active = status.lines().any(|l| re(r"^Status:\s*active").is_match(l));
    let policy = |key: &str| {
        let r = re(&format!(r#"^{key}="?([A-Z]+)"?"#));
        defaults.lines().find_map(|l| r.captures(l).map(|c| c[1].to_string())).map(|p| match p.as_str() {
            "DROP" => "deny",
            "ACCEPT" => "allow",
            "REJECT" => "reject",
            _ => "",
        }).unwrap_or("").to_string()
    };
    let rules = added.lines().map(str::trim).filter(|l| l.starts_with("ufw ")).enumerate().map(|(i, l)| UfwRule { index: i + 1, text: l[4..].to_string() }).collect();
    Ufw {
        active,
        incoming: policy("DEFAULT_INPUT_POLICY"),
        outgoing: policy("DEFAULT_OUTPUT_POLICY"),
        routed: policy("DEFAULT_FORWARD_POLICY"),
        logging: conf.lines().find_map(|l| re(r"^LOGLEVEL=(\w+)").captures(l).map(|c| c[1].to_string())).unwrap_or_default(),
        rules,
        // the profiles are the indented lines under "Available applications:"
        apps: apps.lines().filter(|l| re(r"^\s+\S").is_match(l)).map(|l| l.trim().to_string()).collect(),
    }
}

// ---------- firewalld ----------

pub struct FwdKind {
    pub kind: &'static str,
    pub label: &'static str,
    what: &'static str,
}

pub const FWD_KINDS: &[FwdKind] = &[
    FwdKind { kind: "service", label: "Service", what: "service name" },
    FwdKind { kind: "port", label: "Port", what: "port (e.g. 8080/tcp or 3000-3010/udp)" },
    FwdKind { kind: "source", label: "Source", what: "source (an address, a network like 10.0.0.0/8, ipset:name or a MAC)" },
    FwdKind { kind: "protocol", label: "Protocol", what: "protocol" },
    FwdKind { kind: "forward-port", label: "Forward port", what: "forward port (port=80:proto=tcp:toport=8080:toaddr=...)" },
    FwdKind { kind: "rich-rule", label: "Rich rule", what: "rich rule (it starts with \"rule\")" },
];

fn fwd_pattern(kind: &str) -> &'static str {
    match kind {
        "service" => r"^[\w.+-]+$",
        "port" => r"^\d+(-\d+)?/(tcp|udp|sctp|dccp)$",
        "source" => r"^([0-9a-fA-F:.]+(/\d+)?|ipset:[\w.-]+|([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2})$",
        "rich-rule" => r"^rule\s.+$",
        "forward-port" => r"^port=\d+(-\d+)?:proto=(tcp|udp|sctp|dccp)(:toport=\d+(-\d+)?)?(:toaddr=[0-9a-fA-F:.]*)?$",
        _ => r"(?i)^[a-z0-9-]+$",
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    FWD_KINDS.iter().find(|k| k.kind == kind).map(|k| k.label).unwrap_or("Item")
}

#[derive(Debug, Clone, Default)]
pub struct Zone {
    pub name: String,
    pub active: bool,
    pub is_default: bool,
    pub target: String,
    pub interfaces: Vec<String>,
    pub sources: Vec<String>,
    pub services: Vec<String>,
    pub ports: Vec<String>,
    pub protocols: Vec<String>,
    pub forward_ports: Vec<String>,
    pub rich_rules: Vec<String>,
    pub masquerade: bool,
}

impl Zone {
    /// (kind, value) of everything the zone allows, in the order of the page.
    pub fn items(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        for (kind, list) in [("service", &self.services), ("port", &self.ports), ("source", &self.sources), ("protocol", &self.protocols), ("forward-port", &self.forward_ports), ("rich-rule", &self.rich_rules)] {
            for v in list {
                out.push((kind, v.clone()));
            }
        }
        out
    }
}

pub fn parse_zones(text: &str) -> Vec<Zone> {
    let mut zones = Vec::new();
    let blocks = re(r"\n\s*\n").split(text).map(String::from).collect::<Vec<_>>();
    let head_re = re(r"^(\S+)(?:\s+\(([^)]*)\))?\s*$");
    let kv_re = re(r"^ {1,4}([a-z][a-z -]*):(.*)$");
    for block in blocks {
        let lines: Vec<&str> = block.split('\n').filter(|l| !l.trim().is_empty()).collect();
        if lines.is_empty() {
            continue;
        }
        let Some(head) = head_re.captures(lines[0]) else { continue };
        let flags: Vec<String> = head.get(2).map(|m| m.as_str()).unwrap_or("").split(',').map(|f| f.trim().to_string()).collect();
        let mut values: Vec<(String, Vec<String>)> = Vec::new();
        let mut key: Option<usize> = None;
        for line in &lines[1..] {
            if let (Some(c), false) = (kv_re.captures(line), line.starts_with('\t')) {
                let k = c[1].trim().to_string();
                let v = c[2].trim().to_string();
                values.push((k, if v.is_empty() { vec![] } else { vec![v] }));
                key = Some(values.len() - 1);
            } else if let (Some(i), false) = (key, line.trim().is_empty()) {
                values[i].1.push(line.trim().to_string());
            }
        }
        let list = |k: &str| -> Vec<String> {
            let vals = values.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default();
            if k == "rich rules" || k == "forward-ports" {
                vals.into_iter().filter(|v| !v.is_empty()).collect()
            } else {
                vals.iter().flat_map(|v| v.split_whitespace().map(String::from).collect::<Vec<_>>()).collect()
            }
        };
        zones.push(Zone {
            name: head[1].to_string(),
            active: flags.iter().any(|f| f == "active"),
            is_default: flags.iter().any(|f| f == "default"),
            target: list("target").first().cloned().unwrap_or_default(),
            interfaces: list("interfaces"),
            sources: list("sources"),
            services: list("services"),
            ports: list("ports"),
            protocols: list("protocols"),
            forward_ports: list("forward-ports"),
            rich_rules: list("rich rules"),
            masquerade: list("masquerade").first().map(|v| v == "yes").unwrap_or(false),
        });
    }
    zones
}

// ---------- iptables ----------

pub const TABLES: &[&str] = &["filter", "nat", "mangle", "raw", "security"];
const RESERVED: &[&str] = &["-t", "--table", "-A", "--append", "-C", "--check", "-I", "--insert", "-D", "--delete", "-R", "--replace", "-F", "--flush", "-X", "--delete-chain", "-P", "--policy", "-N", "--new-chain", "-E", "--rename-chain", "-Z", "--zero", "-L", "--list", "-S", "--list-rules", "-h", "--help", "--modprobe"];

fn ipt(family: &str) -> &'static str {
    if family == "6" { "ip6tables" } else { "iptables" }
}

fn table(value: &str) -> R<String> {
    let v = if value.is_empty() { "filter" } else { value };
    if !TABLES.contains(&v) {
        return fail(format!("Unknown table \"{v}\"."));
    }
    Ok(v.to_string())
}

fn chain(value: &str) -> R<String> {
    check(value, |v| re(r"^[A-Za-z0-9_.:-]{1,28}$").is_match(v), "chain name")
}

fn rule_spec(text: &str) -> R<Vec<String>> {
    let a = split_args(text.trim())?;
    if a.is_empty() {
        return fail("Type the rule, e.g. -p tcp --dport 22 -j ACCEPT.");
    }
    if let Some(x) = a.iter().find(|x| RESERVED.contains(&x.as_str())) {
        return fail(format!("\"{x}\" can't be part of a rule here; pick the chain and position in the form."));
    }
    Ok(a)
}

#[derive(Debug, Clone, Default)]
pub struct IptRule {
    pub num: usize,
    pub line: String,
    pub spec: String,
    pub target: String,
}

#[derive(Debug, Clone, Default)]
pub struct Chain {
    pub name: String,
    pub policy: Option<String>,
    pub builtin: bool,
    pub rules: Vec<IptRule>,
}

pub fn parse_iptables(text: &str) -> Vec<Chain> {
    let mut chains: Vec<Chain> = Vec::new();
    fn get<'a>(chains: &'a mut Vec<Chain>, name: &str) -> &'a mut Chain {
        if let Some(i) = chains.iter().position(|c| c.name == name) {
            return &mut chains[i];
        }
        chains.push(Chain { name: name.to_string(), ..Default::default() });
        chains.last_mut().unwrap()
    }
    let strip = re(r"^-A\s+\S+\s?");
    for line in text.split('\n') {
        let Ok(a) = split_args(line) else { continue };
        match (a.first().map(String::as_str), a.get(1)) {
            (Some("-P"), Some(name)) => {
                let c = get(&mut chains, name);
                c.policy = a.get(2).cloned();
                c.builtin = true;
            }
            (Some("-N"), Some(name)) => {
                get(&mut chains, name);
            }
            (Some("-A"), Some(name)) => {
                let target = a.iter().position(|x| x == "-j" || x == "-g" || x == "--jump" || x == "--goto").map(|j| a.get(j + 1).cloned().unwrap_or_default()).unwrap_or_default();
                let c = get(&mut chains, name);
                let num = c.rules.len() + 1;
                c.rules.push(IptRule { num, line: line.to_string(), spec: strip.replace(line, "").into_owned(), target });
            }
            _ => {}
        }
    }
    chains
}

/// iptables-save output without comments and counters, to compare the live rules with the saved file.
pub fn normalize_save(text: &str) -> String {
    let counters = re(r"\s*\[\d+:\d+\]$");
    text.split('\n').map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| counters.replace(l, "").into_owned()).collect::<Vec<_>>().join("\n")
}

#[derive(Debug, Clone, Default)]
pub struct Saved {
    pub file: String,
    pub exists: bool,
    pub persist: String,
    pub differs: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Iptables {
    pub family: String,
    pub table: String,
    pub chains: Vec<Chain>,
    pub saved: Saved,
}

// ---------- the safety net ----------

/// Shell lines that copy the current state of one tool into "$d" and write "$d/revert.sh", which puts it back.
fn snapshot(tool: &str) -> Vec<String> {
    match tool {
        "ufw" => vec![
            // (no copy, no change: the revert script would delete /etc/ufw and have nothing to put back)
            "cp -a /etc/ufw \"$d/ufw\" || { rm -rf \"$d\"; exit 70; }".into(),
            "[ -f /etc/default/ufw ] && cp -a /etc/default/ufw \"$d/default-ufw\"".into(),
            "if ufw status | grep -q \"^Status: active\"; then echo yes > \"$d/was-active\"; fi".into(),
            format!("cat > \"$d/revert.sh\" <<'NXEOF'\nd=$(dirname \"$0\")\n{PATH}\nrm -rf /etc/ufw && cp -a \"$d/ufw\" /etc/ufw\n[ -f \"$d/default-ufw\" ] && cp -a \"$d/default-ufw\" /etc/default/ufw\nif [ -f \"$d/was-active\" ]; then\n  if ufw status | grep -q \"^Status: active\"; then ufw reload; else ufw --force enable; fi\nelse\n  ufw --force disable\nfi\nNXEOF"),
        ],
        "firewalld" => vec![
            "tar -C /etc -cf \"$d/firewalld.tar\" firewalld || { rm -rf \"$d\"; exit 70; }".into(),
            "firewall-cmd --state >/dev/null 2>&1 && echo yes > \"$d/was-running\"".into(),
            format!("cat > \"$d/revert.sh\" <<'NXEOF'\nd=$(dirname \"$0\")\n{PATH}\nrm -rf /etc/firewalld && tar -C /etc -xf \"$d/firewalld.tar\"\nif [ -f \"$d/was-running\" ]; then\n  if firewall-cmd --state >/dev/null 2>&1; then firewall-cmd --reload; else systemctl start firewalld; fi\nelse\n  systemctl stop firewalld\nfi\nNXEOF"),
        ],
        _ => vec![
            "iptables-save > \"$d/v4\"".into(),
            "command -v ip6tables-save >/dev/null 2>&1 && ip6tables-save > \"$d/v6\"".into(),
            format!("cat > \"$d/revert.sh\" <<'NXEOF'\nd=$(dirname \"$0\")\n{PATH}\niptables-restore < \"$d/v4\"\n[ -s \"$d/v6\" ] && ip6tables-restore < \"$d/v6\"\ntrue\nNXEOF"),
        ],
    }
}

/// Makes the safety folder and starts the timer (as a transient systemd unit when possible, so a logout can't kill it).
pub fn arm_script(tool: &str) -> String {
    arm_script_for(tool, REVERT_SECONDS)
}

/// `arm_script` with a timer of `seconds` (a bulk change of many rules takes longer than one).
pub fn arm_script_for(tool: &str, seconds: u32) -> String {
    let mut lines = vec!["d=$(mktemp -d /tmp/neximus-fw.XXXXXXXX) || exit 70".to_string(), "chmod 700 \"$d\"".into()];
    lines.extend(snapshot(tool));
    lines.extend([
        format!("printf '%s\\n' 'sleep {seconds}' \"[ -f '$d/armed' ] && sh '$d/revert.sh' > '$d/revert.log' 2>&1\" \"rm -rf '$d'\" > \"$d/timer.sh\""),
        "touch \"$d/armed\"".into(),
        "unit=\"neximus-fw-$(basename \"$d\" | tr -cd \"A-Za-z0-9\")\"".into(),
        "if command -v systemd-run >/dev/null 2>&1 && [ -d /run/systemd/system ] && systemd-run --quiet --unit=\"$unit\" sh \"$d/timer.sh\" >/dev/null 2>&1; then :".into(),
        "elif command -v setsid >/dev/null 2>&1; then setsid sh \"$d/timer.sh\" >/dev/null 2>&1 </dev/null &".into(),
        "else nohup sh \"$d/timer.sh\" >/dev/null 2>&1 </dev/null &".into(),
        "fi".into(),
        "echo \"NXSAFETY $d\"".into(),
    ]);
    lines.join("\n")
}

fn revert_now(dir: &str) -> String {
    format!("[ -f '{dir}/armed' ] && rm -f '{dir}/armed' && sh '{dir}/revert.sh'; rm -rf '{dir}'")
}

// ---------- reading ----------

fn root(id: &str, script: &str, opts: Opts) -> R<Out> {
    let mut o = opts;
    o.root = true;
    if o.timeout.is_none() {
        o.timeout = Some(std::time::Duration::from_secs(60));
    }
    host::sh(id, &format!("{PATH}\n{script}"), o)
}

fn root_ok(id: &str, script: &str, opts: Opts) -> R<Out> {
    let res = root(id, script, opts)?;
    if res.code != 0 {
        let text = if res.stderr.trim().is_empty() { &res.stdout } else { &res.stderr };
        let t = super::last_lines(text, 6);
        return fail(if t.is_empty() { format!("Failed (exit code {}).", res.code) } else { t });
    }
    Ok(res)
}

#[derive(Debug, Clone, Default)]
pub struct Overview {
    pub ufw: bool,
    pub ufw_active: bool,
    pub firewalld: bool,
    pub firewalld_running: bool,
    pub iptables: bool,
    pub iptables_version: String,
    pub ipv6: bool,
    pub iptables_nft: bool,
    pub nft: bool,
    pub persist: String,
}

impl Overview {
    /// The tabs: the tools the server has.
    pub fn tools(&self) -> Vec<&'static str> {
        [("ufw", self.ufw), ("firewalld", self.firewalld), ("iptables", self.iptables)].iter().filter(|t| t.1).map(|t| t.0).collect()
    }
}

pub fn parse_overview(text: &str) -> Overview {
    let kv: HashMap<String, String> = super::kv(text);
    let g = |k: &str| kv.get(k).cloned();
    Overview {
        ufw: g("ufw").as_deref() == Some("1"),
        ufw_active: g("ufwactive").as_deref() == Some("1"),
        firewalld: g("firewalld").as_deref() == Some("1"),
        firewalld_running: g("fwdrunning").as_deref() == Some("1"),
        iptables: g("iptables").is_some_and(|v| !v.is_empty()),
        iptables_version: g("iptables").unwrap_or_default(),
        ipv6: g("ip6tables").as_deref() == Some("1"),
        iptables_nft: g("iptables").unwrap_or_default().contains("nf_tables"),
        nft: g("nft").as_deref() == Some("1"),
        persist: if g("nfp").as_deref() == Some("1") { "netfilter-persistent" } else if g("sysconfig").as_deref() == Some("1") { "iptables-services" } else { "none" }.into(),
    }
}

/// Which firewall tools the server has and which one is on.
pub fn overview(id: &str) -> R<Overview> {
    let res = root(id, &[
        "command -v ufw >/dev/null 2>&1 && { echo ufw=1; ufw status 2>/dev/null | grep -q \"^Status: active\" && echo ufwactive=1; }",
        "command -v firewall-cmd >/dev/null 2>&1 && { echo firewalld=1; firewall-cmd --state >/dev/null 2>&1 && echo fwdrunning=1; }",
        "command -v iptables >/dev/null 2>&1 && echo \"iptables=$(iptables --version 2>/dev/null)\"",
        "command -v ip6tables >/dev/null 2>&1 && echo ip6tables=1",
        "command -v nft >/dev/null 2>&1 && echo nft=1",
        "command -v netfilter-persistent >/dev/null 2>&1 && echo nfp=1",
        "{ [ -f /etc/sysconfig/iptables ] || [ -f /usr/libexec/iptables/iptables.init ]; } && echo sysconfig=1",
        "true",
    ].join("\n"), Opts::default())?;
    Ok(parse_overview(&res.stdout))
}

pub fn ufw(id: &str) -> R<Ufw> {
    let res = root_ok(id, &["ufw status verbose", "echo @@ADDED@@", "ufw show added", "echo @@DEFAULTS@@", "cat /etc/default/ufw 2>/dev/null", "echo @@CONF@@", "cat /etc/ufw/ufw.conf 2>/dev/null", "echo @@APPS@@", "ufw app list 2>/dev/null", "true"].join("\n"), Opts::default())?;
    Ok(parse_ufw(&res.stdout))
}

#[derive(Debug, Clone, Default)]
pub struct Firewalld {
    pub running: bool,
    pub state: String,
    pub default_zone: String,
    pub zones: Vec<Zone>,
    pub services: Vec<String>,
}

pub fn firewalld(id: &str) -> R<Firewalld> {
    let state = root(id, "firewall-cmd --state 2>&1", Opts::default())?;
    if state.code != 0 {
        let s = state.stdout.trim().to_string();
        return Ok(Firewalld { running: false, state: if s.is_empty() { "not running".into() } else { s }, ..Default::default() });
    }
    let res = root_ok(id, &["firewall-cmd --get-default-zone", "echo @@ZONES@@", "firewall-cmd --permanent --list-all-zones", "echo @@SERVICES@@", "firewall-cmd --get-services"].join("\n"), Opts::default().secs(60))?;
    let s = sections(&res.stdout);
    let default_zone = s.first().map(|x| x.trim().to_string()).unwrap_or_default();
    let runtime = root(id, "firewall-cmd --get-active-zones", Opts::default())?;
    let active: Vec<String> = runtime.stdout.lines().filter(|l| l.chars().next().is_some_and(|c| !c.is_whitespace())).map(|l| l.trim().split_whitespace().next().unwrap_or("").to_string()).collect();
    let zones = parse_zones(s.get(1).map(String::as_str).unwrap_or(""))
        .into_iter()
        .map(|mut z| {
            z.is_default = z.name == default_zone;
            z.active = active.contains(&z.name);
            z
        })
        .collect();
    Ok(Firewalld { running: true, state: "running".into(), default_zone, zones, services: s.get(2).map(|x| x.split_whitespace().map(String::from).collect()).unwrap_or_default() })
}

fn saved_file(persist: &str, family: &str) -> &'static str {
    let six = family == "6";
    if persist == "iptables-services" {
        return if six { "/etc/sysconfig/ip6tables" } else { "/etc/sysconfig/iptables" };
    }
    if six { "/etc/iptables/rules.v6" } else { "/etc/iptables/rules.v4" }
}

pub fn iptables(id: &str, family: &str, table_name: &str) -> R<Iptables> {
    let cmd = ipt(family);
    let t = table(table_name)?;
    let persist = overview(id)?.persist;
    let file = saved_file(&persist, family);
    let res = root_ok(id, &[format!("{cmd} -t {t} -S"), "echo @@SAVE@@".into(), format!("{cmd}-save 2>/dev/null"), "echo @@FILE@@".into(), format!("[ -f {file} ] && cat {file} || echo NX-NO-FILE")].join("\n"), Opts::default())?;
    let s = sections(&res.stdout);
    let part = |i: usize| s.get(i).cloned().unwrap_or_default();
    let exists = part(2).trim() != "NX-NO-FILE";
    Ok(Iptables {
        family: if family == "6" { "6".into() } else { "4".into() },
        table: t,
        chains: parse_iptables(&part(0)),
        saved: Saved { file: file.into(), exists, persist, differs: if exists { normalize_save(&part(1)) != normalize_save(&part(2)) } else { true } },
    })
}

// ---------- changes ----------

/// What a change is about (the fields of the page's request body).
#[derive(Debug, Clone, Default)]
pub struct Body {
    pub text: String,
    pub old: String,
    pub position: Option<i64>,
    pub direction: String,
    pub policy: String,
    pub zone: String,
    pub kind: String,
    pub value: String,
    pub on: bool,
    pub family: String,
    pub table: String,
    pub chain: String,
    pub num: i64,
    pub spec: String,
}

/// The shell script of one change, and whether it may carry the safety net.
pub fn plan(id: &str, tool: &str, op: &str, body: &Body) -> R<(String, bool)> {
    let at = body.position.filter(|n| *n > 0);
    if tool == "ufw" {
        let stale = |text: &str| format!("ufw show added | grep -Fxq -- {} || {{ echo '{STALE}' >&2; exit 3; }}", shq(&format!("ufw {text}")));
        return Ok((
            match op {
                "add" => {
                    let rule = ufw_rule(&body.text)?;
                    match at {
                        Some(n) => format!("ufw insert {n} {} || ufw {}", args(&rule), args(&rule)),
                        None => format!("ufw {}", args(&rule)),
                    }
                }
                "update" => {
                    let old = ufw_rule(&body.old)?;
                    let rule = ufw_rule(&body.text)?;
                    let add = match at {
                        Some(n) => format!("{{ ufw insert {n} {} || ufw {}; }}", args(&rule), args(&rule)),
                        None => format!("ufw {}", args(&rule)),
                    };
                    format!("{}\nufw --force delete {}\n{add}", stale(&body.old), args(&old))
                }
                "delete" => format!("{}\nufw --force delete {}", stale(&body.old), args(&ufw_rule(&body.old)?)),
                "enable" => "ufw --force enable".into(),
                "disable" => "ufw --force disable".into(),
                "reload" => "ufw reload".into(),
                "default" => {
                    if !["incoming", "outgoing", "routed"].contains(&body.direction.as_str()) || !UFW_POLICIES.contains(&body.policy.as_str()) {
                        return fail("Pick a direction and allow, deny or reject.");
                    }
                    format!("ufw default {} {}", body.policy, body.direction)
                }
                _ => return fail(format!("Unknown firewall change \"{tool} {op}\".")),
            },
            true,
        ));
    }
    if tool == "firewalld" {
        let zone = || check(&body.zone, |v| re(r"^[A-Za-z0-9_-]{1,32}$").is_match(v), "zone");
        let item = |kind: &str, value: &str| -> R<(String, String)> {
            let k = FWD_KINDS.iter().find(|k| k.kind == kind).ok_or_else(|| err(format!("Unknown kind \"{kind}\".")))?;
            Ok((k.kind.to_string(), check(value, |v| re(fwd_pattern(kind)).is_match(v), k.what)?))
        };
        let both = |z: &str, action: &str, (flag, value): &(String, String)| format!("firewall-cmd --permanent --zone={z} --{action}-{flag}={} && firewall-cmd --zone={z} --{action}-{flag}={}", shq(value), shq(value));
        return Ok((
            match op {
                "add" => both(&zone()?, "add", &item(&body.kind, &body.value)?),
                "update" => {
                    let z = zone()?;
                    format!("{}\n{}", both(&z, "remove", &item(&body.kind, &body.old)?), both(&z, "add", &item(&body.kind, &body.value)?))
                }
                "delete" => both(&zone()?, "remove", &item(&body.kind, &body.old)?),
                "masquerade" => {
                    let z = zone()?;
                    let a = if body.on { "add" } else { "remove" };
                    format!("firewall-cmd --permanent --zone={z} --{a}-masquerade && firewall-cmd --zone={z} --{a}-masquerade")
                }
                "default-zone" => format!("firewall-cmd --set-default-zone={}", zone()?),
                "reload" => "firewall-cmd --reload".into(),
                "start" => "systemctl enable --now firewalld".into(),
                "stop" => "systemctl disable --now firewalld".into(),
                _ => return fail(format!("Unknown firewall change \"{tool} {op}\".")),
            },
            true,
        ));
    }
    if tool == "iptables" {
        let cmd = ipt(&body.family);
        let t = table(&body.table)?;
        let num = || if body.num >= 1 { Ok(body.num) } else { fail("Unknown rule number.") };
        // the rule the page showed must still be rule number n, or the edit would hit another rule
        let stale = |ch: &str, n: i64| format!("cur=$({cmd} -t {t} -S {} | sed -n '{}p')\n[ \"$cur\" = {} ] || {{ echo '{STALE}' >&2; exit 3; }}", shq(ch), n + 1, shq(&body.old));
        return Ok(match op {
            "add" => {
                let spec = rule_spec(&body.spec)?;
                let c = chain(&body.chain)?;
                (match at {
                    Some(n) => format!("{cmd} -t {t} -I {} {n} {}", shq(&c), args(&spec)),
                    None => format!("{cmd} -t {t} -A {} {}", shq(&c), args(&spec)),
                }, true)
            }
            "update" => {
                let ch = chain(&body.chain)?;
                let n = num()?;
                (format!("{}\n{cmd} -t {t} -R {} {n} {}", stale(&ch, n), shq(&ch), args(&rule_spec(&body.spec)?)), true)
            }
            "delete" => {
                let ch = chain(&body.chain)?;
                let n = num()?;
                (format!("{}\n{cmd} -t {t} -D {} {n}", stale(&ch, n), shq(&ch)), true)
            }
            "policy" => {
                let policy = check(&body.policy, |v| v == "ACCEPT" || v == "DROP", "policy (ACCEPT or DROP)")?;
                (format!("{cmd} -t {t} -P {} {policy}", shq(&chain(&body.chain)?)), true)
            }
            "new-chain" => (format!("{cmd} -t {t} -N {}", shq(&chain(&body.chain)?)), true),
            "delete-chain" => {
                let ch = chain(&body.chain)?;
                let pattern = format!("-[jg] {}( |$)", ch.replace('.', "\\."));
                (format!("if {cmd} -t {t} -S | grep -Eq -- {}; then echo 'Other rules still jump to {ch}. Delete those first.' >&2; exit 4; fi\n{cmd} -t {t} -F {}\n{cmd} -t {t} -X {}", shq(&pattern), shq(&ch), shq(&ch)), true)
            }
            "save" => {
                let persist = overview(id)?.persist;
                let file = saved_file(&persist, &body.family);
                let dir = &file[..file.rfind('/').unwrap_or(0)];
                (format!("mkdir -p {dir}\n{cmd}-save > {file}.neximus-tmp && mv -f {file}.neximus-tmp {file}"), false)
            }
            "reload" => {
                let persist = overview(id)?.persist;
                let file = saved_file(&persist, &body.family);
                (format!("[ -f {file} ] || {{ echo 'Nothing saved yet in {file}.' >&2; exit 4; }}\n{cmd}-restore < {file}"), true)
            }
            _ => return fail(format!("Unknown firewall change \"{tool} {op}\".")),
        });
    }
    fail(format!("Unknown firewall \"{tool}\"."))
}

/// How a change ended: kept | reverted | pending | off, and what to tell.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub check: &'static str,
    pub message: String,
}

/// Runs one change. With `safety`, the old state is saved first and comes back on its own unless a new SSH login
/// works afterwards.
pub fn change(id: &str, tool: &str, op: &str, body: &Body, safety: bool) -> R<Outcome> {
    if !["ufw", "firewalld", "iptables"].contains(&tool) {
        return fail(format!("Unknown firewall \"{tool}\"."));
    }
    let (script, safe) = plan(id, tool, op, body)?;
    if !(safety && safe) {
        root_ok(id, &script, Opts::default().secs(120))?;
        return Ok(Outcome { check: "off", message: String::new() });
    }
    let fresh = host::fresh_shell(id)?; // taken now: the change may break the current connection
    let armed = root_ok(id, &arm_script(tool), Opts::default())?;
    let dir = armed.stdout.lines().find_map(|l| l.strip_prefix("NXSAFETY ")).map(|d| d.trim().to_string()).unwrap_or_default();
    if !re(r"^/tmp/neximus-fw\.[A-Za-z0-9]+$").is_match(&dir) {
        return fail("Could not prepare the safety copy of the firewall on the server.");
    }
    let mut lost = false;
    let res = match root(id, &script, Opts::default().secs(30)) {
        Ok(r) => Some(r),
        Err(Fail::Sudo(m)) => return Err(Fail::Sudo(m)),
        Err(_) => {
            lost = true; // no answer: the change may have cut this connection
            None
        }
    };
    if let Some(r) = &res {
        if r.code != 0 {
            let _ = root(id, &revert_now(&dir), Opts::default().secs(30));
            let text = if r.stderr.trim().is_empty() { r.stdout.trim() } else { r.stderr.trim() };
            if text.contains(STALE) {
                return fail("The firewall was changed on the server meanwhile. Refresh and try again.");
            }
            let tail = super::last_lines(text, 6);
            return fail(format!("{}\nNothing was changed.", if tail.is_empty() { format!("Failed (exit code {}).", r.code) } else { tail }));
        }
    }
    // the real test: can a NEW SSH login still get in?
    let local = host::is_local(id);
    let check = format!("{PATH}\nif [ -f '{dir}/armed' ]; then rm -f '{dir}/armed'; echo NXKEPT; else echo NXGONE; fi");
    match fresh(&check, Opts::root().secs(20)) {
        Ok(done) => {
            if done.stdout.contains("NXKEPT") {
                let message = if local { "Applied. Neximus is still reachable on this machine.".to_string() } else if lost { "Applied. The old connection stopped answering, but a new SSH login still works.".into() } else { "Applied. A new SSH login still works.".into() };
                return Ok(Outcome { check: "kept", message });
            }
            Ok(Outcome { check: "reverted", message: format!("The change was undone: the safety timer ran out before Neximus could {}.", if local { "check it" } else { "log in again" }) })
        }
        Err(Fail::Sudo(m)) => Err(Fail::Sudo(m)),
        Err(e) => {
            let why = e.to_string().trim_end_matches('.').to_string();
            let failed = if local { format!("Neximus could no longer be reached on this machine ({why})") } else { format!("a new SSH login failed ({why})") };
            // locked out: put the old rules back over the old connection if it still answers, else the timer does it
            match root(id, &revert_now(&dir), Opts::default().secs(15)) {
                Ok(_) => Ok(Outcome { check: "reverted", message: format!("The change was undone: after it, {failed}.") }),
                Err(_) => Ok(Outcome { check: "pending", message: format!("After this change {failed}. The {} puts the old rules back within {REVERT_SECONDS} seconds of the change; reconnect then.", if local { "machine" } else { "server" }) }),
            }
        }
    }
}

// ---------- bulk delete: many rules in one change ----------
//
// The rules of a bulk selection are named by what they are, not by their number (numbers move as rules go):
// ufw "u:<rule>", firewalld "f:<kind>=<value>" (in the zone of the call), iptables "i:<chain>\t<n>\t<line>" (the
// n-th rule of the chain with that `-S` line, from 0: a chain may hold the same rule twice). `resolve_*` turns ids
// into the bodies of single deletes, `change_batch` runs them all as one change behind one safety net.

pub fn ufw_id(r: &UfwRule) -> String {
    format!("u:{}", r.text)
}

pub fn fwd_id(kind: &str, value: &str) -> String {
    format!("f:{kind}={value}")
}

/// The ids of a chain's rules, in their order.
pub fn ipt_ids(c: &Chain) -> Vec<String> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    c.rules
        .iter()
        .map(|r| {
            let n = seen.entry(r.line.as_str()).or_insert(0);
            let id = format!("i:{}\t{}\t{}", c.name, n, r.line);
            *n += 1;
            id
        })
        .collect()
}

/// The single delete of each ufw id (Err: the rule is not there any more).
pub fn resolve_ufw(d: &Ufw, ids: &[String]) -> Vec<(String, Result<Body, String>)> {
    ids.iter()
        .map(|id| {
            let b = id.strip_prefix("u:").filter(|t| d.rules.iter().any(|r| r.text == *t)).map(|t| Body { old: t.to_string(), ..Default::default() }).ok_or_else(|| "gone: the rule is not there any more".to_string());
            (id.clone(), b)
        })
        .collect()
}

pub fn resolve_firewalld(d: &Firewalld, zone: &str, ids: &[String]) -> Vec<(String, Result<Body, String>)> {
    let items = d.zones.iter().find(|z| z.name == zone).map(|z| z.items()).unwrap_or_default();
    ids.iter()
        .map(|id| {
            let b = id
                .strip_prefix("f:")
                .and_then(|r| r.split_once('='))
                .filter(|(k, v)| items.iter().any(|(ik, iv)| ik == k && iv == v))
                .map(|(k, v)| Body { zone: zone.to_string(), kind: k.to_string(), old: v.to_string(), ..Default::default() })
                .ok_or_else(|| format!("gone: not in zone {zone} any more"));
            (id.clone(), b)
        })
        .collect()
}

pub fn resolve_iptables(d: &Iptables, ids: &[String]) -> Vec<(String, Result<Body, String>)> {
    let mut by: HashMap<String, (String, usize, String)> = HashMap::new();
    for c in &d.chains {
        for (r, id) in c.rules.iter().zip(ipt_ids(c)) {
            by.insert(id, (c.name.clone(), r.num, r.line.clone()));
        }
    }
    ids.iter()
        .map(|id| {
            let b = by.get(id).map(|(chain, num, line)| Body { family: d.family.clone(), table: d.table.clone(), chain: chain.clone(), num: *num as i64, old: line.clone(), ..Default::default() }).ok_or_else(|| "gone: the rule is not there any more".to_string());
            (id.clone(), b)
        })
        .collect()
}

/// The deletes in the order they can run: iptables rules from the bottom of each chain up, so the numbers of the
/// ones still to go do not move.
pub fn batch_order(tool: &str, items: &mut [(String, Body)]) {
    if tool == "iptables" {
        items.sort_by(|a, b| a.1.chain.cmp(&b.1.chain).then(b.1.num.cmp(&a.1.num)));
    }
}

/// One script for many deletes: each runs on its own (a failing one does not stop the others) and says how it
/// ended on a line "NXITEM <n> ok" or "NXITEM <n> fail <the end of its errors>".
pub fn batch_script(scripts: &[String]) -> String {
    let mut out = Vec::new();
    for (n, s) in scripts.iter().enumerate() {
        out.push(format!("nxe=$( {{\n{s}\n}} 2>&1 >/dev/null ) && echo 'NXITEM {n} ok' || printf 'NXITEM {n} fail %s\\n' \"$(printf '%s' \"$nxe\" | tr '\\n' ' ' | tail -c 400)\""));
    }
    out.push("true".into());
    out.join("\n")
}

/// The result of each script of `batch_script` from its output (no line: it did not run).
pub fn parse_batch(stdout: &str, count: usize) -> Vec<Result<(), String>> {
    let mut res: Vec<Result<(), String>> = vec![Err("No answer for it (the change stopped before it).".into()); count];
    for line in stdout.lines() {
        let Some(rest) = line.strip_prefix("NXITEM ") else { continue };
        let mut it = rest.splitn(3, ' ');
        let (Some(n), Some(how)) = (it.next().and_then(|n| n.parse::<usize>().ok()), it.next()) else { continue };
        if n >= count {
            continue;
        }
        res[n] = if how == "ok" {
            Ok(())
        } else {
            let why = it.next().unwrap_or("").trim();
            Err(if why.contains(STALE) { "changed on the server meanwhile: refresh and try again".to_string() } else if why.is_empty() { "failed".to_string() } else { why.to_string() })
        };
    }
    res
}

/// Deletes many rules of one tool as one change: one safety net for all of them (when `safety`), one SSH check at
/// the end. Rules that fail are reported and the others stay deleted (each delete is whole); when none worked the
/// old rules come back at once; when a new SSH login fails afterwards, every rule comes back. Gives how it ended and
/// the result of each id, in the order of `items`.
pub fn change_batch(id: &str, tool: &str, items: Vec<(String, Body)>, safety: bool) -> R<(Outcome, Vec<(String, Result<String, String>)>)> {
    if !["ufw", "firewalld", "iptables"].contains(&tool) {
        return fail(format!("Unknown firewall \"{tool}\"."));
    }
    let order: Vec<String> = items.iter().map(|i| i.0.clone()).collect();
    let mut items = items;
    batch_order(tool, &mut items);
    let mut done: HashMap<String, Result<String, String>> = HashMap::new();
    let mut planned: Vec<(String, String)> = Vec::new();
    for (key, body) in &items {
        match plan(id, tool, "delete", body) {
            Ok((script, _)) => planned.push((key.clone(), script)),
            Err(e) => {
                done.insert(key.clone(), Err(e.to_string()));
            }
        }
    }
    let finish = |done: HashMap<String, Result<String, String>>| order.iter().map(|k| (k.clone(), done.get(k).cloned().unwrap_or_else(|| Err("not run".into())))).collect::<Vec<_>>();
    let off = Outcome { check: "off", message: String::new() };
    if planned.is_empty() {
        return Ok((off, finish(done)));
    }
    let script = batch_script(&planned.iter().map(|p| p.1.clone()).collect::<Vec<_>>());
    let n = planned.len() as u64;
    let secs = (30 + 4 * n).min(600);
    let take = |done: &mut HashMap<String, Result<String, String>>, stdout: &str| {
        for ((key, _), r) in planned.iter().zip(parse_batch(stdout, planned.len())) {
            done.insert(key.clone(), r.map(|_| String::new()));
        }
    };
    if !safety {
        let res = root(id, &script, Opts::default().secs(secs))?;
        take(&mut done, &res.stdout);
        return Ok((off, finish(done)));
    }
    let fresh = host::fresh_shell(id)?; // taken now: the change may break the current connection
    let armed = root_ok(id, &arm_script_for(tool, REVERT_SECONDS + secs as u32), Opts::default())?;
    let dir = armed.stdout.lines().find_map(|l| l.strip_prefix("NXSAFETY ")).map(|d| d.trim().to_string()).unwrap_or_default();
    if !re(r"^/tmp/neximus-fw\.[A-Za-z0-9]+$").is_match(&dir) {
        return fail("Could not prepare the safety copy of the firewall on the server.");
    }
    let mut lost = false;
    match root(id, &script, Opts::default().secs(secs)) {
        Ok(r) => take(&mut done, &r.stdout),
        Err(Fail::Sudo(m)) => {
            let _ = root(id, &revert_now(&dir), Opts::default().secs(30));
            return Err(Fail::Sudo(m));
        }
        // no answer: the change may have cut this connection; the SSH check below tells
        Err(_) => lost = true,
    }
    if !lost && planned.iter().all(|(k, _)| done.get(k).is_some_and(|r| r.is_err())) {
        // nothing was deleted: the old rules back at once, as a failed single change
        let _ = root(id, &revert_now(&dir), Opts::default().secs(30));
        return Ok((off, finish(done)));
    }
    let local = host::is_local(id);
    let check = format!("{PATH}\nif [ -f '{dir}/armed' ]; then rm -f '{dir}/armed'; echo NXKEPT; else echo NXGONE; fi");
    let undone = |done: &mut HashMap<String, Result<String, String>>, why: &str| {
        for (k, _) in &planned {
            if done.get(k).is_none_or(|r| r.is_ok()) {
                done.insert(k.clone(), Err(why.to_string()));
            }
        }
    };
    let outcome = match fresh(&check, Opts::root().secs(20)) {
        Ok(r) if r.stdout.contains("NXKEPT") => {
            if lost {
                for (k, _) in &planned {
                    done.insert(k.clone(), Ok("applied (the old connection stopped answering; a new SSH login works)".into()));
                }
            }
            Outcome { check: "kept", message: if local { "Applied. Neximus is still reachable on this machine.".into() } else { "Applied. A new SSH login still works.".into() } }
        }
        Ok(_) => {
            let m = format!("The change was undone: the safety timer ran out before Neximus could {}.", if local { "check it" } else { "log in again" });
            undone(&mut done, "undone: the safety timer ran out");
            Outcome { check: "reverted", message: m }
        }
        Err(Fail::Sudo(m)) => return Err(Fail::Sudo(m)),
        Err(e) => {
            let why = e.to_string().trim_end_matches('.').to_string();
            let failed = if local { format!("Neximus could no longer be reached on this machine ({why})") } else { format!("a new SSH login failed ({why})") };
            match root(id, &revert_now(&dir), Opts::default().secs(15)) {
                Ok(_) => {
                    undone(&mut done, &format!("undone: after the change {failed}"));
                    Outcome { check: "reverted", message: format!("The change was undone: after it, {failed}.") }
                }
                Err(_) => {
                    undone(&mut done, &format!("after the change {failed}; the old rules come back within {REVERT_SECONDS} s"));
                    Outcome { check: "pending", message: format!("After this change {failed}. The {} puts the old rules back within {} seconds of the change; reconnect then.", if local { "machine" } else { "server" }, REVERT_SECONDS + secs as u32) }
                }
            }
        }
    };
    Ok((outcome, finish(done)))
}

// ---------- the rule forms (legacy/public/js/firewall.js) ----------

/// A word quoted when it needs it, as the page does.
pub fn quote(v: &str) -> String {
    if v.contains(|c: char| c.is_whitespace() || c == '\'' || c == '"' || c == '\\') {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UfwForm {
    pub action: String,
    pub direction: String,
    pub iface: String,
    pub port: String,
    pub proto: String,
    pub from: String,
    pub from_port: String,
    pub to: String,
    pub app: String,
    pub comment: String,
}

/// "allow from 10.0.0.0/8 to any port 22 proto tcp comment 'x'" -> form values, or None when the form can't show it.
pub fn parse_ufw_form(text: &str) -> Option<UfwForm> {
    let t = split_args(text).ok()?;
    if t.is_empty() {
        return None;
    }
    let mut f = UfwForm { direction: "in".into(), proto: "any".into(), ..Default::default() };
    let mut i = 0;
    if !UFW_ACTIONS.contains(&t[i].as_str()) {
        return None;
    }
    f.action = t[i].clone();
    i += 1;
    if t.get(i).is_some_and(|x| x == "in" || x == "out") {
        f.direction = t[i].clone();
        i += 1;
    }
    if t.get(i).is_some_and(|x| x == "on") {
        f.iface = t.get(i + 1).cloned().unwrap_or_default();
        i += 2;
    }
    if let Some(v) = t.get(i) {
        if !["from", "to", "proto", "comment", "log", "log-all"].contains(&v.as_str()) {
            i += 1;
            if let Some(c) = re(r"^([\d,:]+)(?:/(tcp|udp))?$").captures(v) {
                f.port = c[1].to_string();
                f.proto = c.get(2).map(|m| m.as_str().to_string()).unwrap_or_else(|| "any".into());
            } else {
                f.app = v.clone();
            }
        }
    }
    while i < t.len() {
        let k = t[i].as_str();
        let v = t.get(i + 1)?.clone();
        match k {
            "from" => {
                f.from = if v == "any" { String::new() } else { v };
                i += 2;
                if t.get(i).is_some_and(|x| x == "port") {
                    f.from_port = t.get(i + 1).cloned().unwrap_or_default();
                    i += 2;
                } else if t.get(i).is_some_and(|x| x == "app") {
                    return None;
                }
            }
            "to" => {
                f.to = if v == "any" { String::new() } else { v };
                i += 2;
                if t.get(i).is_some_and(|x| x == "port") {
                    f.port = t.get(i + 1).cloned().unwrap_or_default();
                    i += 2;
                } else if t.get(i).is_some_and(|x| x == "app") {
                    f.app = t.get(i + 1).cloned().unwrap_or_default();
                    i += 2;
                }
            }
            "proto" => {
                f.proto = v;
                i += 2;
            }
            "comment" => {
                f.comment = v;
                i += 2;
            }
            _ => return None,
        }
    }
    Some(f)
}

pub fn ufw_text(f: &UfwForm) -> String {
    let mut a = vec![f.action.clone()];
    if f.direction == "out" || !f.iface.is_empty() {
        a.push(f.direction.clone());
    }
    if !f.iface.is_empty() {
        a.push("on".into());
        a.push(f.iface.clone());
    }
    let simple = f.from.is_empty() && f.to.is_empty() && f.from_port.is_empty() && f.iface.is_empty();
    if simple && (!f.app.is_empty() || !f.port.is_empty()) {
        a.push(if !f.app.is_empty() { quote(&f.app) } else if f.proto != "any" { format!("{}/{}", f.port, f.proto) } else { f.port.clone() });
    } else {
        a.push("from".into());
        a.push(if f.from.is_empty() { "any".into() } else { f.from.clone() });
        if !f.from_port.is_empty() {
            a.push("port".into());
            a.push(f.from_port.clone());
        }
        a.push("to".into());
        a.push(if f.to.is_empty() { "any".into() } else { f.to.clone() });
        if !f.app.is_empty() {
            a.push("app".into());
            a.push(quote(&f.app));
        } else if !f.port.is_empty() {
            a.push("port".into());
            a.push(f.port.clone());
        }
        if f.app.is_empty() && f.proto != "any" {
            a.push("proto".into());
            a.push(f.proto.clone());
        }
    }
    if !f.comment.is_empty() {
        a.push("comment".into());
        a.push(quote(&f.comment));
    }
    a.join(" ")
}

pub fn v6_only(text: &str) -> bool {
    parse_ufw_form(text).is_some_and(|f| f.from.contains(':') || f.to.contains(':'))
}

/// The rule as written, without its action, direction and comment (shown in their own places).
pub fn ufw_body(text: &str) -> String {
    if parse_ufw_form(text).is_none() {
        return text.to_string();
    }
    let a = re(r"^\S+(\s+(in|out))?(\s+on\s+\S+)?\s*").replace(text, "").into_owned();
    re(r#"\s+comment\s+(?:'.*'|".*")\s*$"#).replace(&a, "").into_owned()
}

/// Whether a ufw rule lets SSH on `port` in (enabling ufw without one would lock the user out).
pub fn allows_ssh(rules: &[UfwRule], port: u16) -> bool {
    let p = port.to_string();
    rules.iter().any(|r| {
        let Some(f) = parse_ufw_form(&r.text) else { return false };
        (f.action == "allow" || f.action == "limit")
            && f.direction == "in"
            && (f.app.eq_ignore_ascii_case("OpenSSH") || f.app.eq_ignore_ascii_case("SSH") || f.port.split(',').any(|x| x == p) || f.port.split(',').any(|x| x.split_once(':').is_some_and(|(a, b)| a.parse::<u32>().is_ok_and(|a| a <= port as u32) && b.parse::<u32>().is_ok_and(|b| port as u32 <= b))))
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpecForm {
    pub proto: String,
    pub src: String,
    pub dst: String,
    pub inp: String,
    pub out: String,
    pub dport: String,
    pub sport: String,
    pub states: Vec<String>,
    pub comment: String,
    pub target: String,
    pub target_opts: String,
}

pub const STATES: &[&str] = &["NEW", "ESTABLISHED", "RELATED", "INVALID"];

pub fn targets(table: &str) -> &'static [&'static str] {
    match table {
        "nat" => &["ACCEPT", "MASQUERADE", "SNAT", "DNAT", "REDIRECT", "RETURN", "LOG"],
        "mangle" => &["ACCEPT", "DROP", "MARK", "RETURN", "LOG"],
        "raw" => &["ACCEPT", "DROP", "CT", "NOTRACK", "RETURN"],
        "security" => &["ACCEPT", "DROP", "RETURN"],
        _ => &["ACCEPT", "DROP", "REJECT", "LOG", "RETURN"],
    }
}

/// "-s 10.0.0.0/8 -p tcp -m tcp --dport 22 -j ACCEPT" -> form values, or None for options the form doesn't have.
pub fn parse_spec(spec: &str) -> Option<SpecForm> {
    let t = split_args(spec).ok()?;
    let mut f = SpecForm { proto: "any".into(), ..Default::default() };
    let mut i = 0;
    while i < t.len() {
        let k = t[i].as_str();
        if k == "-j" || k == "--jump" {
            f.target = t.get(i + 1).cloned().unwrap_or_default();
            f.target_opts = t.iter().skip(i + 2).map(|x| quote(x)).collect::<Vec<_>>().join(" ");
            break;
        }
        let v = t.get(i + 1)?.clone();
        match k {
            "-p" | "--protocol" => f.proto = v,
            "-s" | "--source" => f.src = v,
            "-d" | "--destination" => f.dst = v,
            "-i" | "--in-interface" => f.inp = v,
            "-o" | "--out-interface" => f.out = v,
            "--dport" | "--destination-port" | "--dports" => f.dport = v,
            "--sport" | "--source-port" | "--sports" => f.sport = v,
            "--ctstate" | "--state" => f.states = v.split(',').map(String::from).collect(),
            "--comment" => f.comment = v,
            "-m" | "--match" => {
                if !["tcp", "udp", "multiport", "conntrack", "state", "comment", "icmp", "icmp6"].contains(&v.as_str()) {
                    return None;
                }
            }
            _ => return None,
        }
        i += 2;
    }
    (!f.target.is_empty()).then_some(f)
}

pub fn spec_text(f: &SpecForm) -> String {
    let mut a: Vec<String> = Vec::new();
    if f.proto != "any" {
        a.extend(["-p".into(), f.proto.clone()]);
    }
    for (flag, v) in [("-s", &f.src), ("-d", &f.dst), ("-i", &f.inp), ("-o", &f.out)] {
        if !v.is_empty() {
            a.extend([flag.to_string(), v.clone()]);
        }
    }
    if (!f.dport.is_empty() || !f.sport.is_empty()) && (f.proto == "tcp" || f.proto == "udp") {
        if format!("{}{}", f.dport, f.sport).contains(',') {
            a.extend(["-m".into(), "multiport".into()]);
            if !f.sport.is_empty() {
                a.extend(["--sports".into(), f.sport.clone()]);
            }
            if !f.dport.is_empty() {
                a.extend(["--dports".into(), f.dport.clone()]);
            }
        } else {
            a.extend(["-m".into(), f.proto.clone()]);
            if !f.sport.is_empty() {
                a.extend(["--sport".into(), f.sport.clone()]);
            }
            if !f.dport.is_empty() {
                a.extend(["--dport".into(), f.dport.clone()]);
            }
        }
    }
    if !f.states.is_empty() {
        a.extend(["-m".into(), "conntrack".into(), "--ctstate".into(), f.states.join(",")]);
    }
    if !f.comment.is_empty() {
        a.extend(["-m".into(), "comment".into(), "--comment".into(), quote(&f.comment)]);
    }
    a.extend(["-j".into(), if f.target.is_empty() { "ACCEPT".into() } else { f.target.clone() }]);
    if !f.target_opts.is_empty() {
        a.push(f.target_opts.clone());
    }
    a.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_ids_resolve_and_order() {
        let u = parse_ufw("Status: active\n@@ADDED@@\nufw allow 22/tcp\nufw allow 80/tcp\n@@DEFAULTS@@\n@@CONF@@\n@@APPS@@\n");
        let ids: Vec<String> = u.rules.iter().map(ufw_id).collect();
        assert_eq!(ids, vec!["u:allow 22/tcp".to_string(), "u:allow 80/tcp".to_string()]);
        let r = resolve_ufw(&u, &[ids[1].clone(), "u:allow 9/tcp".into()]);
        assert_eq!(r[0].1.as_ref().unwrap().old, "allow 80/tcp");
        assert!(r[1].1.is_err());
        // the same line twice in a chain: two ids, each its own rule
        let chains = parse_iptables("-P INPUT ACCEPT\n-A INPUT -p tcp -j ACCEPT\n-A INPUT -p udp -j DROP\n-A INPUT -p tcp -j ACCEPT\n");
        let ids = ipt_ids(&chains[0]);
        assert_eq!(ids[0], "i:INPUT\t0\t-A INPUT -p tcp -j ACCEPT");
        assert_eq!(ids[2], "i:INPUT\t1\t-A INPUT -p tcp -j ACCEPT");
        let d = Iptables { family: "4".into(), table: "filter".into(), chains, ..Default::default() };
        let r = resolve_iptables(&d, &[ids[0].clone(), ids[2].clone(), ids[1].clone()]);
        let nums: Vec<i64> = r.iter().map(|x| x.1.as_ref().unwrap().num).collect();
        assert_eq!(nums, vec![1, 3, 2]);
        let mut items: Vec<(String, Body)> = r.into_iter().map(|(k, b)| (k, b.unwrap())).collect();
        batch_order("iptables", &mut items);
        // from the bottom up: the numbers of the ones still to go stay right
        assert_eq!(items.iter().map(|i| i.1.num).collect::<Vec<_>>(), vec![3, 2, 1]);
        let z = parse_zones("public (active, default)\n  services: ssh http\n  ports: 8080/tcp\n");
        let f = Firewalld { running: true, zones: z, ..Default::default() };
        let r = resolve_firewalld(&f, "public", &[fwd_id("port", "8080/tcp"), fwd_id("service", "ftp")]);
        assert_eq!(r[0].1.as_ref().unwrap().kind, "port");
        assert!(r[1].1.is_err());
    }

    #[test]
    fn batch_script_reports_each_item() {
        // harmless scripts in place of firewall commands
        let scripts = vec!["true".to_string(), "echo boom >&2\nexit 3".into(), format!("echo '{STALE}' >&2; exit 3"), "echo only-stdout".into()];
        let out = crate::os::process::Command::new("sh").arg("-c").arg(batch_script(&scripts)).output().unwrap();
        let r = parse_batch(&String::from_utf8_lossy(&out.stdout), 5);
        assert_eq!(r[0], Ok(()));
        assert_eq!(r[1], Err("boom".to_string()));
        assert!(r[2].as_ref().unwrap_err().contains("changed on the server meanwhile"));
        assert_eq!(r[3], Ok(()));
        assert!(r[4].is_err(), "an item without a line did not run");
    }

    #[test]
    fn ufw_output() {
        let text = "Status: active\nLogging: on (low)\nDefault: deny (incoming), allow (outgoing), disabled (routed)\n\nTo                         Action      From\n--                         ------      ----\n22/tcp                     ALLOW IN    Anywhere\n\n@@ADDED@@\nAdded user rules (see 'ufw status' for running firewall):\nufw allow 22/tcp\nufw limit from 10.0.0.0/8 to any port 443 proto tcp comment 'web admins'\n@@DEFAULTS@@\nIPV6=yes\nDEFAULT_INPUT_POLICY=\"DROP\"\nDEFAULT_OUTPUT_POLICY=\"ACCEPT\"\nDEFAULT_FORWARD_POLICY=\"DROP\"\n@@CONF@@\nENABLED=yes\nLOGLEVEL=low\n@@APPS@@\nAvailable applications:\n  OpenSSH\n  Nginx Full\n";
        let u = parse_ufw(text);
        assert!(u.active);
        assert_eq!((u.incoming.as_str(), u.outgoing.as_str(), u.routed.as_str()), ("deny", "allow", "deny"));
        assert_eq!(u.logging, "low");
        assert_eq!(u.rules, vec![UfwRule { index: 1, text: "allow 22/tcp".into() }, UfwRule { index: 2, text: "limit from 10.0.0.0/8 to any port 443 proto tcp comment 'web admins'".into() }]);
        assert_eq!(u.apps, vec!["OpenSSH", "Nginx Full"]);
        let f = parse_ufw_form(&u.rules[1].text).unwrap();
        assert_eq!((f.action.as_str(), f.from.as_str(), f.port.as_str(), f.proto.as_str(), f.comment.as_str()), ("limit", "10.0.0.0/8", "443", "tcp", "web admins"));
        assert_eq!(ufw_text(&f), "limit from 10.0.0.0/8 to any port 443 proto tcp comment \"web admins\"");
        assert_eq!(ufw_body(&u.rules[1].text), "from 10.0.0.0/8 to any port 443 proto tcp");
        assert!(allows_ssh(&u.rules, 22));
        assert!(!allows_ssh(&u.rules, 2222));
        let simple = UfwForm { action: "allow".into(), direction: "in".into(), port: "80,443".into(), proto: "tcp".into(), ..Default::default() };
        assert_eq!(ufw_text(&simple), "allow 80,443/tcp");
    }

    #[test]
    fn iptables_output() {
        let text = "-P INPUT DROP\n-P FORWARD DROP\n-P OUTPUT ACCEPT\n-N DOCKER\n-A INPUT -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT\n-A INPUT -p tcp -m tcp --dport 22 -j ACCEPT\n-A FORWARD -j DOCKER\n";
        let c = parse_iptables(text);
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].policy.as_deref(), Some("DROP"));
        assert!(c[0].builtin && !c[3].builtin);
        assert_eq!(c[0].rules[1].spec, "-p tcp -m tcp --dport 22 -j ACCEPT");
        assert_eq!(c[0].rules[1].target, "ACCEPT");
        assert_eq!(c[1].rules[0].target, "DOCKER");
        let f = parse_spec(&c[0].rules[1].spec).unwrap();
        assert_eq!((f.proto.as_str(), f.dport.as_str(), f.target.as_str()), ("tcp", "22", "ACCEPT"));
        assert_eq!(spec_text(&f), "-p tcp -m tcp --dport 22 -j ACCEPT");
        assert!(parse_spec("-p tcp -m recent --set -j DROP").is_none());
        assert_eq!(normalize_save("# Generated\n*filter\n:INPUT DROP [12:345]\nCOMMIT\n"), "*filter\n:INPUT DROP\nCOMMIT");
    }

    #[test]
    fn firewalld_output() {
        let text = "public (active)\n  target: default\n  icmp-block-inversion: no\n  interfaces: eth0\n  sources: \n  services: dhcpv6-client ssh\n  ports: 8080/tcp\n  protocols: \n  forward: yes\n  masquerade: no\n  forward-ports: \n\tport=80:proto=tcp:toport=8080:toaddr=\n  source-ports: \n  icmp-blocks: \n  rich rules: \n\trule family=\"ipv4\" source address=\"10.0.0.0/8\" accept\n\ntrusted\n  target: ACCEPT\n  masquerade: yes\n";
        let z = parse_zones(text);
        assert_eq!(z.len(), 2);
        assert!(z[0].active && z[0].name == "public");
        assert_eq!(z[0].services, vec!["dhcpv6-client", "ssh"]);
        assert_eq!(z[0].forward_ports, vec!["port=80:proto=tcp:toport=8080:toaddr="]);
        assert_eq!(z[0].rich_rules, vec!["rule family=\"ipv4\" source address=\"10.0.0.0/8\" accept"]);
        assert!(z[1].masquerade && z[1].target == "ACCEPT");
    }

    #[test]
    fn plans() {
        let b = Body { text: "allow 22/tcp".into(), position: Some(1), ..Default::default() };
        assert_eq!(plan("x", "ufw", "add", &b).unwrap().0, "ufw insert 1 'allow' '22/tcp' || ufw 'allow' '22/tcp'");
        let b = Body { text: "status".into(), ..Default::default() };
        assert!(plan("x", "ufw", "add", &b).is_err());
        let b = Body { zone: "public".into(), kind: "port".into(), value: "8080/tcp".into(), ..Default::default() };
        assert_eq!(plan("x", "firewalld", "add", &b).unwrap().0, "firewall-cmd --permanent --zone=public --add-port='8080/tcp' && firewall-cmd --zone=public --add-port='8080/tcp'");
        let b = Body { family: "4".into(), table: "filter".into(), chain: "INPUT".into(), spec: "-p tcp --dport 22 -j ACCEPT".into(), ..Default::default() };
        assert_eq!(plan("x", "iptables", "add", &b).unwrap().0, "iptables -t filter -A 'INPUT' '-p' 'tcp' '--dport' '22' '-j' 'ACCEPT'");
        let b = Body { family: "4".into(), table: "filter".into(), chain: "INPUT".into(), spec: "-A INPUT -j DROP".into(), ..Default::default() };
        assert!(plan("x", "iptables", "add", &b).is_err());
    }
}
