//! Templates + the values of the form + a distro family -> the steps to run, with the variables filled in. Secrets
//! stay `{{key}}` placeholders in a plan: they are filled in only in the script sent to the server.
use super::distro::Family;
use super::template::{self, eval_when, subst, SecretMode, StepKind, Template, Var, VarKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Where the plan runs (for the variables Neximus fills in).
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub host: String,
    pub current_port: u16,
    pub login_user: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlannedStep {
    /// the step id, with "#n" for the n-th line of a foreach
    pub uid: String,
    pub id: String,
    pub template: String,
    pub name: String,
    pub kind: StepKind,
    pub cmd: String,
    pub check: String,
    pub rollback: String,
    pub ports: Vec<String>,
    pub note: String,
    #[serde(default)]
    pub ansible: String,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub family: Option<Family>,
    pub steps: Vec<PlannedStep>,
    /// every value (form, defaults, derived), secrets excluded
    pub values: BTreeMap<String, String>,
    pub secrets: BTreeSet<String>,
    /// steps that do not apply to this family
    pub not_applicable: Vec<String>,
    pub warnings: Vec<String>,
}

/// The variables of the chosen templates, each once (the first template that declares a key wins).
pub fn merged_vars(templates: &[Template]) -> Vec<(String, Var)> {
    let mut out: Vec<(String, Var)> = Vec::new();
    for t in templates {
        for v in &t.vars {
            if !out.iter().any(|(_, x)| x.key == v.key) {
                out.push((t.id.clone(), v.clone()));
            }
        }
    }
    out
}

/// A line of a `lines` variable as its fields.
pub fn line_items(var: &Var, text: &str) -> Vec<BTreeMap<String, String>> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let parts: Vec<&str> = l.split_whitespace().collect();
            let mut m = BTreeMap::new();
            for (i, f) in var.fields.iter().enumerate() {
                m.insert(f.clone(), parts.get(i).map(|s| s.to_string()).unwrap_or_default());
            }
            if var.fields.is_empty() {
                m.insert("item".into(), l.to_string());
            }
            m
        })
        .collect()
}

fn re(p: &str) -> regex::Regex {
    regex::Regex::new(p).unwrap()
}

/// "80 443/tcp 51820/udp" -> "80/tcp 443/tcp 51820/udp"; None when a token is not a port.
pub fn normalize_ports(text: &str) -> Option<String> {
    let r = re(r"^(\d{1,5})(?::(\d{1,5}))?(?:/(tcp|udp))?$");
    let mut out: Vec<String> = Vec::new();
    for t in text.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()) {
        let c = r.captures(t)?;
        let a: u32 = c[1].parse().ok()?;
        if !(1..=65535).contains(&a) {
            return None;
        }
        let range = c.get(2).map(|b| format!(":{}", b.as_str())).unwrap_or_default();
        let p = format!("{a}{range}/{}", c.get(3).map(|m| m.as_str()).unwrap_or("tcp"));
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Some(out.join(" "))
}

const UNSAFE: &[char] = &['\'', '"', '`', '$', '\\', ';', '&', '|', '<', '>', '(', ')', '{', '}'];

/// Checks one value. Returns it normalized.
pub fn check_value(var: &Var, value: &str) -> Result<String, String> {
    let label = if var.label.is_empty() { &var.key } else { &var.label };
    let v = value.trim();
    if var.kind == VarKind::Secret {
        if let Some(c) = value.chars().find(|c| "'\"`$\\\n".contains(*c)) {
            return Err(format!("{label}: the character {c:?} is not allowed (leave it empty to generate a password)."));
        }
        return Ok(value.to_string());
    }
    if var.kind == VarKind::File {
        return Ok(v.to_string());
    }
    if var.kind == VarKind::Key {
        if v.is_empty() {
            return Ok(String::new());
        }
        let ok = re(r"^(ssh-(ed25519|rsa|dss)|ecdsa-sha2-nistp(256|384|521)|sk-(ssh-ed25519|ecdsa-sha2-nistp256)@openssh\.com) [A-Za-z0-9+/=]+( [A-Za-z0-9@._+:=,-]*)?$").is_match(v);
        return if ok { Ok(v.to_string()) } else { Err(format!("{label}: not an SSH public key line (ssh-ed25519 AAAA... comment), or its comment has quotes.")) };
    }
    if var.kind == VarKind::Bool {
        return Ok(if template::truthy(v) { "true" } else { "false" }.into());
    }
    if var.kind != VarKind::Lines && v.contains('\n') {
        return Err(format!("{label}: one line only."));
    }
    if let Some(c) = v.chars().find(|c| UNSAFE.contains(c)) {
        return Err(format!("{label}: the character {c:?} is not allowed."));
    }
    if var.kind == VarKind::Choice && !var.options.iter().any(|o| o == v) {
        return Err(format!("{label}: pick one of {}.", var.options.join(", ")));
    }
    if var.kind == VarKind::Number && !v.is_empty() && !v.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("{label}: a number."));
    }
    if v.is_empty() {
        return Ok(String::new());
    }
    let ok = |p: &str| re(p).is_match(v);
    let host_re = r"^([a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)*[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?$";
    match var.check.as_str() {
        "user" if !ok(r"^[a-z_][a-z0-9_-]{0,31}$") => Err(format!("{label}: lowercase letters, digits, - and _ (up to 32).")),
        "user" if v == "root" => Err(format!("{label}: pick a user other than root.")),
        "port" => match v.parse::<u32>() {
            Ok(p) if (1..=65535).contains(&p) => Ok(p.to_string()),
            _ => Err(format!("{label}: a port from 1 to 65535.")),
        },
        "ports" => normalize_ports(v).ok_or_else(|| format!("{label}: ports such as 80/tcp 443/tcp 51820/udp.")),
        "email" if !ok(r"^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$") => Err(format!("{label}: an e-mail address.")),
        "number" if !ok(r"^\d{1,7}$") => Err(format!("{label}: a number.")),
        "timezone" if !ok(r"^[A-Za-z0-9_+-]+(/[A-Za-z0-9_+-]+)*$") => Err(format!("{label}: a timezone such as UTC or Europe/Berlin.")),
        "locale" if !ok(r"^[A-Za-z]{2,3}(_[A-Z]{2})?(\.[A-Za-z0-9-]+)?(@[a-z]+)?$|^C\.UTF-8$") => Err(format!("{label}: a locale such as en_US.UTF-8.")),
        "hostname" | "domain" if !ok(host_re) => Err(format!("{label}: a host name (letters, digits, - and dots).")),
        "ident" if !ok(r"^[A-Za-z_][A-Za-z0-9_]{0,62}$") => Err(format!("{label}: letters, digits and _ only.")),
        "path" if !ok(r"^/[A-Za-z0-9_./-]*$") => Err(format!("{label}: an absolute path such as /opt/stack.")),
        "sites" => check_sites(v, label, host_re),
        _ => Ok(v.to_string()),
    }
}

/// "domain runtime [port]" lines: runtimes php, node, python; ports default to 3000 / 8000 and count up.
fn check_sites(v: &str, label: &str, host_re: &str) -> Result<String, String> {
    let host = re(host_re);
    let mut out = Vec::new();
    let mut used: BTreeSet<u32> = BTreeSet::new();
    let mut domains = BTreeSet::new();
    for (n, l) in v.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).enumerate() {
        let p: Vec<&str> = l.split_whitespace().collect();
        let domain = p[0].to_lowercase();
        if !host.is_match(&domain) || !domain.contains('.') {
            return Err(format!("{label}, line {}: \"{}\" is not a domain.", n + 1, p[0]));
        }
        if !domains.insert(domain.clone()) {
            return Err(format!("{label}: {domain} is there twice."));
        }
        let runtime = p.get(1).copied().unwrap_or("php").to_lowercase();
        if !["php", "node", "python"].contains(&runtime.as_str()) {
            return Err(format!("{label}, line {}: the runtime is php, node or python.", n + 1));
        }
        if runtime == "php" {
            out.push(format!("{domain} php"));
            continue;
        }
        let port = match p.get(2) {
            Some(x) => x.parse::<u32>().ok().filter(|x| (1024..=65535).contains(x)).ok_or_else(|| format!("{label}, line {}: the app port is a number from 1024 to 65535.", n + 1))?,
            None => {
                let mut x = if runtime == "node" { 3000 } else { 8000 };
                while used.contains(&x) {
                    x += 1;
                }
                x
            }
        };
        if !used.insert(port) {
            return Err(format!("{label}: port {port} is used by two apps."));
        }
        out.push(format!("{domain} {runtime} {port}"));
    }
    Ok(out.join("\n"))
}

/// The values of the form checked and completed with the defaults. Errors are listed one per variable.
pub fn normalize_values(vars: &[(String, Var)], given: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, Vec<String>> {
    let mut out = BTreeMap::new();
    let mut errors = Vec::new();
    for (_, v) in vars {
        if v.kind == VarKind::Secret {
            continue;
        }
        let raw = given.get(&v.key).cloned().unwrap_or_else(|| v.default.clone());
        match check_value(v, &raw) {
            Ok(x) => {
                out.insert(v.key.clone(), x);
            }
            Err(e) => errors.push(e),
        }
    }
    // the content of `file` variables (read by the caller)
    for (_, v) in vars.iter().filter(|(_, v)| v.kind == VarKind::File) {
        let k = format!("{}_b64", v.key);
        if let Some(b) = given.get(&k) {
            if b.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)) {
                out.insert(k, b.clone());
            } else {
                errors.push(format!("{}: the file could not be read.", v.label));
            }
        } else if out.get(&v.key).is_some_and(|p| !p.is_empty()) {
            errors.push(format!("{}: the file could not be read.", v.label));
        }
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors)
    }
}

/// Adds what Neximus knows itself: host, ports, sudo group, the joined fields of `lines` variables.
pub fn derive(values: &mut BTreeMap<String, String>, vars: &[(String, Var)], ctx: &Context, family: Option<Family>) {
    let cur = if ctx.current_port == 0 { 22 } else { ctx.current_port };
    values.insert("host".into(), ctx.host.clone());
    values.insert("current_ssh_port".into(), cur.to_string());
    values.insert("login_user".into(), if ctx.login_user.is_empty() { "root".into() } else { ctx.login_user.clone() });
    values.insert("family".into(), family.map(|f| f.key()).unwrap_or("").into());
    values.insert("sudo_group".into(), if family == Some(Family::Debian) { "sudo" } else { "wheel" }.into());
    let ssh = values.get("ssh_port").filter(|p| !p.is_empty()).cloned().unwrap_or_else(|| cur.to_string());
    values.insert("ssh_port".into(), ssh.clone());
    values.insert("ssh_ports".into(), if ssh == cur.to_string() { ssh } else { format!("{cur},{ssh}") });
    for (_, v) in vars {
        if v.kind != VarKind::Lines {
            continue;
        }
        let items = line_items(v, values.get(&v.key).map(String::as_str).unwrap_or(""));
        for f in &v.fields {
            let joined: Vec<String> = items.iter().filter_map(|i| i.get(f)).filter(|x| !x.is_empty()).cloned().collect();
            values.insert(format!("{}.{f}", v.key), joined.join(" "));
        }
    }
}

/// Checks across variables (the built-in templates' rules).
pub fn cross_check(values: &BTreeMap<String, String>, secrets_given: &BTreeSet<String>) -> (Vec<String>, Vec<String>) {
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    let get = |k: &str| values.get(k).map(String::as_str).unwrap_or("");
    let on = |k: &str| template::truthy(get(k));
    if values.contains_key("ssh_lockdown") && on("ssh_lockdown") && get("pubkey").is_empty() {
        errors.push("Key-only SSH needs the public key of the new user (or turn key-only SSH off).".into());
    }
    if values.contains_key("ssh_lockdown") && !on("ssh_lockdown") && get("pubkey").is_empty() && get("ssh_port") != get("current_ssh_port") && !secrets_given.contains("user_password") {
        warnings.push("The new SSH port is tested with the new user's password: type it in the form so Neximus can log in with it.".into());
    }
    if get("web_server") == "caddy" && get("le_email").is_empty() {
        errors.push("Caddy needs the Let's Encrypt e-mail.".into());
    }
    if values.contains_key("web_server") && on("traefik") {
        warnings.push("Traefik and the web server both want ports 80 and 443: keep only one of them.".into());
    }
    if values.contains_key("sites") && get("sites").is_empty() {
        warnings.push("No site is listed: the web server is installed without sites.".into());
    }
    if values.contains_key("web_server") && get("web_server") == "nginx" && get("le_email").is_empty() {
        warnings.push("No Let's Encrypt e-mail: the sites are served over HTTP only.".into());
    }
    (errors, warnings)
}

/// The steps for one family (None: every step, with its Debian command, only for listing).
pub fn build(templates: &[Template], values: &BTreeMap<String, String>, family: Family) -> Result<Plan, String> {
    let vars = merged_vars(templates);
    let secrets: BTreeSet<String> = vars.iter().filter(|(_, v)| v.kind == VarKind::Secret).map(|(_, v)| v.key.clone()).collect();
    let mut list = Vec::new();
    let mut seen = BTreeSet::new();
    for (ti, t) in templates.iter().enumerate() {
        for (si, s) in t.steps.iter().enumerate() {
            if seen.insert(s.id.clone()) {
                list.push((s.order, ti, si, t.id.clone(), s.clone()));
            }
        }
    }
    list.sort_by_key(|x| (x.0, x.1, x.2));
    let mut plan = Plan { family: Some(family), values: values.clone(), secrets: secrets.clone(), ..Default::default() };
    let mut missing = BTreeSet::new();
    for (_, _, _, tid, s) in list {
        let items: Vec<BTreeMap<String, String>> = if s.foreach.is_empty() {
            vec![BTreeMap::new()]
        } else {
            let Some((_, var)) = vars.iter().find(|(_, v)| v.key == s.foreach) else { return Err(format!("Step \"{}\" repeats over \"{}\", which is not a variable.", s.name, s.foreach)) };
            line_items(var, values.get(&s.foreach).map(String::as_str).unwrap_or(""))
        };
        for (n, item) in items.iter().enumerate() {
            let mut ctx = values.clone();
            ctx.extend(item.clone());
            if !eval_when(&s.when, &ctx) {
                continue;
            }
            let mut miss = BTreeSet::new();
            let name = subst(&s.name, &ctx, &secrets, SecretMode::Mask, &mut miss);
            let cmd = s.cmd.get(family);
            if cmd.trim().is_empty() && s.kind != StepKind::TestLogin {
                plan.not_applicable.push(name);
                continue;
            }
            let sub = |t: &str, m: &mut BTreeSet<String>| subst(t, &ctx, &secrets, SecretMode::Keep, m);
            let step = PlannedStep {
                uid: if s.foreach.is_empty() { s.id.clone() } else { format!("{}#{}", s.id, n + 1) },
                id: s.id.clone(),
                template: tid.clone(),
                name,
                kind: s.kind,
                cmd: sub(cmd, &mut miss),
                check: sub(s.check.get(family), &mut miss),
                rollback: sub(s.rollback.get(family), &mut miss),
                ports: normalize_ports(&sub(&s.ports, &mut miss)).unwrap_or_default().split_whitespace().map(String::from).collect(),
                note: sub(&s.note, &mut miss),
                ansible: sub(&s.ansible, &mut BTreeSet::new()),
            };
            for m in miss {
                missing.insert((m, s.name.clone()));
            }
            plan.steps.push(step);
        }
    }
    if !missing.is_empty() {
        let list: Vec<String> = missing.into_iter().map(|(k, step)| format!("{{{{{k}}}}} in \"{step}\"")).collect();
        return Err(format!("No value for {}.", list.join(", ")));
    }
    Ok(plan)
}

/// Everything at once: the form's values checked, derived values added, cross checks, the plan for `family`.
pub fn prepare(templates: &[Template], given: &BTreeMap<String, String>, secrets_given: &BTreeSet<String>, ctx: &Context, family: Family) -> Result<Plan, Vec<String>> {
    let vars = merged_vars(templates);
    let mut values = normalize_values(&vars, given)?;
    derive(&mut values, &vars, ctx, Some(family));
    let (errors, warnings) = cross_check(&values, secrets_given);
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut plan = build(templates, &values, family).map_err(|e| vec![e])?;
    plan.warnings = warnings;
    Ok(plan)
}

/// A step's command with the secrets masked, for previews.
pub fn masked(text: &str, secrets: &BTreeSet<String>) -> String {
    template::fill_secrets(text, secrets, &|_| template::MASK.to_string())
}
