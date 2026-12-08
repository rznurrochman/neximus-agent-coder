//! The Help panel of the SSH menu, without its widgets: the catalogue of commands, scripts and runbooks for
//! maintaining servers (ui/ssh-help/catalog.json, bilingual), the user's own snippets (collection "sshSnippets", synced
//! like the other saved things, exported and imported as JSON), favourites, history, per-server variables, what a
//! server has (one probe: distro, programs, root / sudo), the health report, and the prompt that asks an agent CLI to
//! write a command. The panel itself is src/views/sshhelp.rs.
pub mod ai;
pub mod catalog;
pub mod health;
pub mod probe;

pub use catalog::{Category, Param, Snippet, Text};

use serde_json::{json, Value};
use std::collections::HashMap;

/// The user's own snippets.
pub const COLLECTION: &str = "sshSnippets";
/// What was sent from the panel (this machine only: the "local" prefix keeps it out of Sync).
pub const HISTORY: &str = "localSshHelpHistory";
/// The steps ticked in a runbook, per server (this machine only).
pub const RUNBOOKS: &str = "localSshRunbooks";
/// The favourite snippets (a setting: a list of ids).
pub const FAVORITES: &str = "sshHelpFavorites";
/// The field of a saved server that holds its variables ({name: value}).
pub const VARS: &str = "helpVars";
/// The category of the user's own snippets.
pub const MINE: &str = "mine";
/// How many history lines are kept.
pub const HISTORY_MAX: usize = 300;

/// The distro family of a server, for the commands that differ (package manager, firewall, log files).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Family {
    /// Debian, Ubuntu...: apt, ufw, /var/log/auth.log
    Debian,
    /// RHEL, Rocky, Alma, Fedora, CentOS: dnf, firewalld, /var/log/secure
    Rhel,
    /// not known yet (or another family): both variants are shown
    #[default]
    Unknown,
}

impl Family {
    pub fn from_os_release(text: &str) -> Family {
        match crate::views::help::helpcore::distro::parse(text).family {
            crate::views::help::helpcore::distro::Family::Debian => Family::Debian,
            crate::views::help::helpcore::distro::Family::Fedora => Family::Rhel,
            _ => Family::Unknown,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Family::Debian => "Debian / Ubuntu",
            Family::Rhel => "RHEL / Rocky / Alma",
            Family::Unknown => "",
        }
    }
    pub fn manager(self) -> &'static str {
        match self {
            Family::Debian => "apt",
            Family::Rhel => "dnf",
            Family::Unknown => "",
        }
    }
}

/// The command lines of a snippet (or a runbook step) for a family: (label of the variant, command). One line when
/// the family is known or the command is the same everywhere; both variants, labelled, when the family is unknown.
pub fn variants(cmd: &str, debian: &str, rhel: &str, family: Family) -> Vec<(&'static str, String)> {
    let (cmd, debian, rhel) = (cmd.trim(), debian.trim(), rhel.trim());
    match family {
        Family::Debian if !debian.is_empty() => return vec![("", debian.to_string())],
        Family::Rhel if !rhel.is_empty() => return vec![("", rhel.to_string())],
        _ => {}
    }
    if !cmd.is_empty() {
        return vec![("", cmd.to_string())];
    }
    let mut out = Vec::new();
    if !debian.is_empty() {
        out.push((Family::Debian.label(), debian.to_string()));
    }
    if !rhel.is_empty() {
        out.push((Family::Rhel.label(), rhel.to_string()));
    }
    out
}

/// The `{{name}}` marks of a command, in order, each once.
pub fn placeholders(cmd: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = cmd;
    while let Some(i) = rest.find("{{") {
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else { break };
        // strict: lowercase letters, digits and _ only, no spaces, so Go templates ({{.Names}}, {{ end }}) are not marks
        let name = &after[..j];
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
        rest = &after[j + 2..];
    }
    out
}

/// The command with each `{{name}}` replaced by its value (a mark without a value stays as it is).
pub fn fill(cmd: &str, values: &HashMap<String, String>) -> String {
    let mut s = cmd.to_string();
    for (k, v) in values {
        s = s.replace(&format!("{{{{{k}}}}}"), v);
    }
    s
}

/// The command with `sudo ` removed where it starts a command (for a run that is already root).
pub fn strip_sudo(cmd: &str) -> String {
    let mut out = String::with_capacity(cmd.len());
    let mut at_start = true;
    let mut rest = cmd;
    while !rest.is_empty() {
        if at_start {
            let trimmed = rest.trim_start_matches([' ', '\t']);
            out.push_str(&rest[..rest.len() - trimmed.len()]);
            rest = trimmed;
            if let Some(r) = rest.strip_prefix("sudo ") {
                rest = r.trim_start_matches(' ');
            }
            at_start = false;
            continue;
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        rest = &rest[c.len_utf8()..];
        // a new command starts after these
        at_start = matches!(c, '|' | ';' | '\n' | '&' | '(');
    }
    out
}

/// Words that make a command dangerous whatever its card says (deleting, overwriting, restarting, killing...).
const RISKY: &[&str] = &[
    "rm -", "rm /", " mkfs", "dd if=", "reboot", "shutdown", "poweroff", "halt", "kill ", "pkill", "killall", "iptables -f", "nft flush", "ufw reset",
    "ufw delete", "chmod -r", "chown -r", "userdel", "deluser", "passwd", "truncate", "> /etc", "prune", "drop database", "drop table", "systemctl restart",
    "systemctl stop", "systemctl disable", "apt remove", "apt purge", "apt-get remove", "dnf remove", "yum remove", "docker rm", "docker compose down", "crontab -r", "find / -delete", "-delete",
];

/// True when a command does something hard to undo (a second opinion beside the "danger" flag of a card).
pub fn looks_dangerous(cmd: &str) -> bool {
    let lower = format!(" {}", cmd.to_lowercase());
    RISKY.iter().any(|w| lower.contains(w))
}

/// True when the text (a word list) matches every word of the query.
pub fn matches(hay: &str, query: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

// ---------- the user's own snippets ----------

/// A new id for a snippet of the user's.
pub fn new_id() -> String {
    format!("{MINE}.{}", crate::agents::uuid())
}

/// Checks and tidies a snippet of the user's before it is saved.
pub fn clean_custom(mut s: Snippet, categories: &[Category]) -> Result<Snippet, String> {
    s.title.en = s.title.en.trim().chars().take(80).collect();
    s.title.id = s.title.id.trim().chars().take(80).collect();
    if s.title.en.is_empty() && s.title.id.is_empty() {
        return Err("Give it a title.".into());
    }
    if s.cmd.trim().is_empty() && s.debian.trim().is_empty() && s.rhel.trim().is_empty() {
        return Err("Write the command.".into());
    }
    if s.id.is_empty() || !s.id.starts_with(&format!("{MINE}.")) {
        s.id = new_id();
    }
    if s.cat != MINE && !categories.iter().any(|c| c.key == s.cat) {
        s.cat = MINE.into();
    }
    s.needs = s.needs.iter().map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))).collect();
    // parameters: the marks of the command, with the labels and defaults given (or the name)
    let mut names = placeholders(&s.cmd);
    for n in placeholders(&s.debian).into_iter().chain(placeholders(&s.rhel)) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let old = std::mem::take(&mut s.params);
    s.params = names
        .into_iter()
        .map(|n| old.iter().find(|p| p.name == n).cloned().unwrap_or(Param { label: Text { en: n.replace('_', " "), id: n.replace('_', " ") }, name: n, default: String::new() }))
        .collect();
    s.custom = true;
    Ok(s)
}

/// The export file of the user's snippets.
pub fn export(snippets: &[Snippet]) -> String {
    let list: Vec<Value> = snippets.iter().map(|s| serde_json::to_value(s).unwrap_or(Value::Null)).collect();
    serde_json::to_string_pretty(&json!({ "kind": "neximus-ssh-snippets", "version": 1, "snippets": list })).unwrap_or_default()
}

/// Reads an export file (or a bare list of snippets). Each comes back cleaned, with a new id when it has none.
pub fn import(text: &str, categories: &[Category]) -> Result<Vec<Snippet>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("Not a JSON file: {e}"))?;
    let list = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.get("snippets").and_then(Value::as_array).cloned().ok_or("The file has no \"snippets\" list.")?,
        _ => return Err("The file has no \"snippets\" list.".into()),
    };
    let mut out = Vec::new();
    for item in list {
        let s: Snippet = serde_json::from_value(item).map_err(|e| format!("A snippet could not be read: {e}"))?;
        out.push(clean_custom(s, categories)?);
    }
    if out.is_empty() {
        return Err("The file has no snippets.".into());
    }
    Ok(out)
}

/// The history line of a command sent from the panel.
pub fn history_entry(server: &str, title: &str, cmd: &str, now_ms: i64) -> Value {
    json!({ "id": format!("{now_ms}-{}", crate::agents::uuid().chars().take(8).collect::<String>()), "server": server, "title": title, "cmd": cmd, "at": now_ms })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_by_family() {
        assert_eq!(variants("df -h", "", "", Family::Unknown), vec![("", "df -h".to_string())]);
        assert_eq!(variants("", "apt list --upgradable", "dnf check-update", Family::Debian), vec![("", "apt list --upgradable".to_string())]);
        assert_eq!(variants("", "apt list --upgradable", "dnf check-update", Family::Rhel), vec![("", "dnf check-update".to_string())]);
        let both = variants("", "apt x", "dnf x", Family::Unknown);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].0, "Debian / Ubuntu");
        // a generic command with a variant for one family only
        assert_eq!(variants("tail /var/log/syslog", "", "tail /var/log/messages", Family::Debian), vec![("", "tail /var/log/syslog".to_string())]);
        assert_eq!(variants("tail /var/log/syslog", "", "tail /var/log/messages", Family::Rhel), vec![("", "tail /var/log/messages".to_string())]);
    }

    #[test]
    fn marks() {
        assert_eq!(placeholders("journalctl -u {{service}} -n {{lines}} | grep {{service}}"), vec!["service", "lines"]);
        assert!(placeholders("echo {{ bad name }} {{}} {{ end }} {{.Names}} {{range $n, $c := .X}}").is_empty());
        let mut v = HashMap::new();
        v.insert("service".to_string(), "nginx".to_string());
        assert_eq!(fill("systemctl status {{service}} {{other}}", &v), "systemctl status nginx {{other}}");
    }

    #[test]
    fn sudo_removed() {
        assert_eq!(strip_sudo("sudo systemctl restart nginx && sudo journalctl -n 5"), "systemctl restart nginx && journalctl -n 5");
        assert_eq!(strip_sudo("ls | sudo tee /x"), "ls | tee /x");
        assert_eq!(strip_sudo("echo pseudo sudo"), "echo pseudo sudo");
        assert_eq!(strip_sudo("(\n  sudo df -h\n)"), "(\n  df -h\n)");
    }

    #[test]
    fn families() {
        assert_eq!(Family::from_os_release("ID=ubuntu\nID_LIKE=debian\n"), Family::Debian);
        assert_eq!(Family::from_os_release("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n"), Family::Rhel);
        assert_eq!(Family::from_os_release("ID=almalinux\n"), Family::Rhel);
        assert_eq!(Family::from_os_release("ID=alpine\n"), Family::Unknown);
    }

    #[test]
    fn custom_and_import() {
        let cats = vec![Category { key: "health".into(), icon: String::new(), title: Text::default() }];
        let s = Snippet { title: Text { en: "Restart".into(), id: String::new() }, cmd: "sudo systemctl restart {{service}}".into(), cat: "nope".into(), needs: vec!["systemctl".into(), "bad name".into()], ..Default::default() };
        let c = clean_custom(s, &cats).unwrap();
        assert!(c.id.starts_with("mine."));
        assert_eq!(c.cat, MINE);
        assert_eq!(c.needs, vec!["systemctl"]);
        assert_eq!(c.params.len(), 1);
        assert_eq!(c.params[0].name, "service");
        assert!(clean_custom(Snippet::default(), &cats).is_err());
        let text = export(&[c.clone()]);
        let back = import(&text, &cats).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].cmd, c.cmd);
        assert!(import("[]", &cats).is_err());
        assert!(import("{", &cats).is_err());
        assert_eq!(import(r#"[{"title":{"en":"x"},"cmd":"uptime"}]"#, &cats).unwrap()[0].cmd, "uptime");
    }

    #[test]
    fn danger_words() {
        assert!(looks_dangerous("sudo rm -rf /var/tmp/x"));
        assert!(looks_dangerous("docker system prune -af"));
        assert!(looks_dangerous("sudo systemctl restart nginx"));
        assert!(!looks_dangerous("df -h && free -m"));
        assert!(!looks_dangerous("systemctl status nginx"));
    }

    #[test]
    fn query() {
        assert!(matches("Disk usage df -h disk penuh", "DISK penuh"));
        assert!(!matches("Disk usage", "memory"));
    }
}
