//! The setup report of a run (Markdown): what succeeded, failed or was skipped, the generated credentials (as
//! references to the encrypted secrets, never their values), rollback commands and the open ports.
use super::runner::{Run, Status};
use super::template::StepKind;

fn cell(t: &str) -> String {
    t.replace('|', "\\|").replace('\n', " ")
}

pub fn markdown(run: &Run) -> String {
    let (ok, failed, skipped, pending) = run.counts();
    let mut s = format!("# VPS setup report: {}\n\n", run.title);
    s.push_str(&format!("- **Server:** {} (before: {})\n", run.target.label(), run.original.label()));
    s.push_str(&format!("- **Distro:** {}{}\n", if run.distro.is_empty() { "unknown" } else { &run.distro }, run.family.map(|f| format!(" ({})", f.short())).unwrap_or_default()));
    s.push_str(&format!("- **Templates:** {}\n", run.template_names.join(", ")));
    s.push_str(&format!("- **Started:** {}{}\n", run.created_at, if run.finished_at.is_empty() { String::new() } else { format!(", finished {}", run.finished_at) }));
    s.push_str(&format!("- **Result:** {ok} done, {failed} failed, {skipped} skipped, {pending} not run\n"));
    if !run.message.is_empty() {
        s.push_str(&format!("- **Note:** {}\n", run.message));
    }
    s.push_str("\n## Steps\n\n| | Step | Result | Note |\n|---|---|---|---|\n");
    for st in &run.steps {
        let note = if !st.error.is_empty() { st.error.clone() } else { st.step.note.clone() };
        s.push_str(&format!("| {} | {} | {} | {} |\n", st.status.icon(), cell(&st.step.name), st.status.label(), cell(&note)));
    }
    s.push_str("\n## Credentials\n\n");
    if run.secrets.is_empty() {
        s.push_str("No passwords were generated or given.\n");
    } else {
        s.push_str("The values are stored encrypted in Neximus (VPS Setup run ");
        s.push_str(&run.id);
        s.push_str("); reveal them in the report panel. They are not written here.\n\n");
        for k in run.secrets.keys() {
            s.push_str(&format!("- **{}** (`{k}`): stored, hidden\n", run.secret_labels.get(k).cloned().unwrap_or_else(|| k.clone())));
        }
    }
    let ports = run.open_ports();
    s.push_str("\n## Open ports\n\n");
    let firewall = run.steps.iter().any(|x| (x.step.id == "firewall") && matches!(x.status, Status::Done | Status::AlreadyDone));
    if ports.is_empty() {
        s.push_str("No firewall rules were added by this run.\n");
    } else {
        s.push_str(&format!("{}\n", ports.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ")));
        if !firewall {
            s.push_str("\nNo firewall was set up by this run: every listening port is reachable.\n");
        }
    }
    if run.uses("docker") {
        s.push_str("\nDocker publishes container ports past ufw/firewalld: limit them in your provider's firewall too.\n");
    }
    let rollbacks: Vec<_> = run.steps.iter().filter(|x| matches!(x.status, Status::Done) && !x.step.rollback.trim().is_empty()).collect();
    s.push_str("\n## Rollback commands\n\n");
    if rollbacks.is_empty() {
        s.push_str("None of the steps that ran has a rollback.\n");
    } else {
        s.push_str("Run them as root, newest first.\n\n");
        for x in rollbacks.iter().rev() {
            s.push_str(&format!("**{}**\n\n```bash\n{}\n```\n\n", x.step.name, x.step.rollback.trim()));
        }
    }
    if let Some(l) = &run.new_login {
        if run.steps.iter().any(|x| x.step.kind == StepKind::Lockdown && matches!(x.status, Status::Done | Status::AlreadyDone)) {
            s.push_str(&format!("\n## Login now\n\n`ssh -p {} {}{}@{}`\n", l.port, if l.private_key.is_empty() { String::new() } else { format!("-i {} ", l.private_key) }, l.user, run.target.host));
        }
    }
    if !run.after.is_empty() {
        s.push_str("\n## In Neximus\n\n");
        for a in &run.after {
            s.push_str(&format!("- {a}\n"));
        }
    }
    let failed_logs: Vec<_> = run.steps.iter().filter(|x| x.status == Status::Failed && !x.log.is_empty()).collect();
    if !failed_logs.is_empty() {
        s.push_str("\n## Output of the failed steps\n\n");
        for x in failed_logs {
            let tail: Vec<&str> = x.log.lines().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect();
            s.push_str(&format!("**{}**\n\n```\n{}\n```\n\n", x.step.name, tail.join("\n")));
        }
    }
    s
}
