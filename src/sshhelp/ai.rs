//! "Describe it, get the command": the prompt for an agent CLI (claude / codex / gemini, run once like the SQL
//! menu's AI) and the reading of its answer. The command is never run by this: it comes back to the panel, to be
//! checked, copied or sent to the terminal without Enter.
use super::probe::Probe;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub command: String,
    pub explanation: String,
    pub danger: bool,
    pub sudo: bool,
}

/// The prompt for a request, with what is known of the server.
pub fn prompt(request: &str, probe: Option<&Probe>, server_name: &str, lang: &str) -> String {
    let server = match probe {
        Some(p) if !p.pretty.is_empty() => format!(
            "{} ({}{}), logged in as {}{}",
            p.pretty,
            if p.family.label().is_empty() { "unknown family".to_string() } else { p.family.label().to_string() },
            if p.family.manager().is_empty() { String::new() } else { format!(", package manager {}", p.family.manager()) },
            if p.user.is_empty() { "?" } else { &p.user },
            if p.root { " (root)" } else if p.sudo { " (may use sudo)" } else { " (no sudo)" }
        ),
        _ => "a Linux server (distro unknown: prefer commands that work on Debian/Ubuntu and RHEL/Rocky alike)".to_string(),
    };
    let language = if lang == "id" { "Indonesian" } else { "English" };
    format!(
        "You help a Linux server administrator. Write ONE shell command (or a short POSIX sh script) for this request. Do not run anything yourself and do not use any tools: only answer in text.\n\n\
Server \"{server_name}\": {server}.\n\
Request: {request}\n\n\
Rules: prefer read-only commands; put `sudo` in the command only where root is really needed; no interactive editors; a script of several lines must be wrapped in a subshell `( ... )` so that `exit` cannot close the SSH session.\n\n\
Answer in exactly this format and nothing else:\n\
```sh\n<the command>\n```\n\
EXPLANATION: <2 to 5 short lines in {language}: what it does, how to read the result>\n\
DANGER: yes|no   (yes when it deletes, overwrites, restarts, kills, reboots or changes users, permissions or firewall rules)\n"
    )
}

/// Reads the answer: the first fenced block is the command (else the first line that looks like one), then the
/// EXPLANATION and DANGER lines.
pub fn parse(answer: &str) -> Result<Answer, String> {
    let text = crate::views::sql::sqlcore::nl::strip_ansi(answer);
    let mut command = String::new();
    if let Some(i) = text.find("```") {
        let after = &text[i + 3..];
        // skip the language word of the fence
        let body = after.split_once('\n').map(|x| x.1).unwrap_or("");
        if let Some(j) = body.find("```") {
            command = body[..j].trim_end().to_string();
        }
    }
    if command.trim().is_empty() {
        command = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.to_uppercase().starts_with("EXPLANATION") && !l.to_uppercase().starts_with("DANGER")).unwrap_or("").trim_start_matches("$ ").to_string();
    }
    if command.trim().is_empty() {
        return Err("The agent gave no command.".into());
    }
    let after_block = text.rfind("```").map(|i| &text[i + 3..]).unwrap_or(&text);
    let mut explanation = String::new();
    let mut danger = false;
    let mut in_expl = false;
    for line in after_block.lines() {
        let t = line.trim();
        let up = t.to_uppercase();
        if let Some(rest) = up.strip_prefix("DANGER:") {
            danger = rest.trim().starts_with("YES");
            in_expl = false;
        } else if up.starts_with("EXPLANATION:") || up.starts_with("PENJELASAN:") {
            in_expl = true;
            let rest = t.split_once(':').map(|x| x.1.trim()).unwrap_or("");
            if !rest.is_empty() {
                explanation.push_str(rest);
                explanation.push('\n');
            }
        } else if in_expl && !t.is_empty() {
            explanation.push_str(t);
            explanation.push('\n');
        }
    }
    let lower = command.to_lowercase();
    // a second opinion on danger: some words always are
    danger = danger || super::looks_dangerous(&command);
    Ok(Answer { sudo: lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "sudo"), command, explanation: explanation.trim().to_string(), danger })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sshhelp::Family;

    #[test]
    fn prompt_has_the_server() {
        let p = Probe { family: Family::Rhel, pretty: "Rocky Linux 9".into(), user: "ops".into(), sudo: true, ..Default::default() };
        let s = prompt("cari file log > 1GB", Some(&p), "db-01", "id");
        assert!(s.contains("Rocky Linux 9") && s.contains("dnf") && s.contains("may use sudo") && s.contains("Indonesian") && s.contains("db-01"));
        assert!(prompt("x", None, "a", "en").contains("distro unknown"));
    }

    #[test]
    fn reads_answers() {
        let a = parse("Sure.\n```bash\nsudo find /var/log -type f -size +1G -exec ls -lh {} +\n```\nEXPLANATION: Mencari file di /var/log\nyang lebih dari 1 GB.\nDANGER: no\n").unwrap();
        assert_eq!(a.command, "sudo find /var/log -type f -size +1G -exec ls -lh {} +");
        assert_eq!(a.explanation, "Mencari file di /var/log\nyang lebih dari 1 GB.");
        assert!(!a.danger && a.sudo);
        let b = parse("```sh\n(\n  docker system prune -f\n)\n```\nEXPLANATION: cleans\nDANGER: no").unwrap();
        assert!(b.danger, "prune is always dangerous");
        assert!(b.command.starts_with("(\n"));
        let c = parse("$ df -h\nEXPLANATION: disks\nDANGER: no").unwrap();
        assert_eq!(c.command, "df -h");
        assert!(parse("   \n").is_err());
        assert!(parse("\x1b[1m```sh\nuptime\n```\x1b[0m\nDANGER: YES").unwrap().danger);
    }
}
