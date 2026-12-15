//! GitHub Actions through the `gh` CLI: the workflows of the repository, its recent runs, a run's jobs and steps,
//! its logs (the failed steps first), rerun / rerun the failed jobs / cancel, and `workflow_dispatch` with the
//! inputs the workflow file declares. `act` runs a workflow on this machine (in a terminal of the menu).
use super::{iso_secs, run, which, Out};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const T: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub enum Gh {
    Missing,
    /// installed, not logged in (what gh said)
    LoggedOut(String),
    /// logged in: the account line of `gh auth status`
    Ready(String),
}

/// Whether gh is installed and logged in (blocking).
pub fn gh_state() -> Gh {
    if which("gh").is_none() {
        return Gh::Missing;
    }
    match run("/", "gh", &["auth", "status"], &[], Duration::from_secs(20), None) {
        Ok(o) => {
            let text = o.both();
            if o.ok() {
                let who = text.lines().map(str::trim).find(|l| l.contains("Logged in to")).map(|l| l.trim_start_matches(['✓', ' ', '-']).to_string()).unwrap_or_default();
                Gh::Ready(who)
            } else {
                Gh::LoggedOut(text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("not logged in").to_string())
            }
        }
        Err(e) => Gh::LoggedOut(e),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workflow {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub state: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub id: u64,
    pub number: u64,
    pub attempt: u64,
    pub title: String,
    pub workflow: String,
    pub branch: String,
    pub event: String,
    /// queued, in_progress, completed, waiting, requested, pending
    pub status: String,
    /// success, failure, cancelled, skipped, timed_out, action_required, neutral ("" while it runs)
    pub conclusion: String,
    pub created: String,
    pub started: String,
    pub updated: String,
    pub url: String,
}

impl Run {
    pub fn active(&self) -> bool {
        self.status != "completed"
    }
    /// Seconds it took (or has taken so far, given `now`).
    pub fn duration(&self, now: i64) -> Option<i64> {
        let start = iso_secs(&self.started).or_else(|| iso_secs(&self.created))?;
        let end = if self.active() { now } else { iso_secs(&self.updated)? };
        Some((end - start).max(0))
    }
    /// One word for the state: the conclusion once completed.
    pub fn state(&self) -> &str {
        if self.active() || self.conclusion.is_empty() { &self.status } else { &self.conclusion }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub number: u64,
    pub name: String,
    pub status: String,
    pub conclusion: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Job {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: String,
    pub started: String,
    pub completed: String,
    pub url: String,
    pub steps: Vec<Step>,
}

impl Job {
    pub fn duration(&self, now: i64) -> Option<i64> {
        let start = iso_secs(&self.started)?;
        let end = iso_secs(&self.completed).unwrap_or(now);
        Some((end - start).max(0))
    }
    pub fn state(&self) -> &str {
        if self.status != "completed" || self.conclusion.is_empty() { &self.status } else { &self.conclusion }
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

pub const WORKFLOW_FIELDS: &str = "id,name,path,state";
pub const RUN_FIELDS: &str = "databaseId,number,attempt,displayTitle,workflowName,headBranch,event,status,conclusion,createdAt,startedAt,updatedAt,url";

/// `gh workflow list --json id,name,path,state`.
pub fn parse_workflows(json: &str) -> Vec<Workflow> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    a.iter().map(|w| Workflow { id: w["id"].as_u64().unwrap_or(0), name: s(w, "name"), path: s(w, "path"), state: s(w, "state") }).collect()
}

/// `gh run list --json <RUN_FIELDS>`.
pub fn parse_runs(json: &str) -> Vec<Run> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    a.iter().map(parse_run).collect()
}

fn parse_run(r: &Value) -> Run {
    Run {
        id: r["databaseId"].as_u64().unwrap_or(0),
        number: r["number"].as_u64().unwrap_or(0),
        attempt: r["attempt"].as_u64().unwrap_or(1),
        title: s(r, "displayTitle"),
        workflow: s(r, "workflowName"),
        branch: s(r, "headBranch"),
        event: s(r, "event"),
        status: s(r, "status"),
        conclusion: s(r, "conclusion"),
        created: s(r, "createdAt"),
        started: s(r, "startedAt"),
        updated: s(r, "updatedAt"),
        url: s(r, "url"),
    }
}

/// `gh run view ID --json jobs,<RUN_FIELDS>`: the run and its jobs with their steps.
pub fn parse_run_view(json: &str) -> Option<(Run, Vec<Job>)> {
    let v: Value = serde_json::from_str(json.trim()).ok()?;
    let run = parse_run(&v);
    let jobs = v["jobs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|j| Job {
                    id: j["databaseId"].as_u64().unwrap_or(0),
                    name: s(j, "name"),
                    status: s(j, "status"),
                    conclusion: s(j, "conclusion"),
                    started: s(j, "startedAt"),
                    completed: s(j, "completedAt"),
                    url: s(j, "url"),
                    steps: j["steps"]
                        .as_array()
                        .map(|st| st.iter().map(|x| Step { number: x["number"].as_u64().unwrap_or(0), name: s(x, "name"), status: s(x, "status"), conclusion: s(x, "conclusion") }).collect())
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    Some((run, jobs))
}

/// The lines of `gh run view --log` ("job<TAB>step<TAB>time line") as a readable text: a header per job and step,
/// the time stamps and the ANSI colours removed.
pub fn tidy_log(raw: &str) -> String {
    let mut out = String::new();
    let (mut job, mut step) = (String::new(), String::new());
    for l in raw.lines() {
        let mut parts = l.splitn(3, '\t');
        let (Some(j), Some(st), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
            out.push_str(&strip_ansi(l));
            out.push('\n');
            continue;
        };
        if j != job || st != step {
            job = j.to_string();
            step = st.to_string();
            out.push_str(&format!("\n━━ {j} › {st}\n"));
        }
        // "2024-05-01T10:02:03.1234567Z text"
        let text = match rest.split_once(' ') {
            Some((ts, t)) if ts.len() >= 20 && ts.as_bytes().get(4) == Some(&b'-') && ts.ends_with('Z') => t,
            _ => rest,
        };
        out.push_str(&strip_ansi(text.trim_start_matches('\u{feff}')));
        out.push('\n');
    }
    out.trim_start().to_string()
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for x in it.by_ref() {
                    if x.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// An input of `workflow_dispatch`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub default: String,
    /// string, boolean, choice, number, environment
    pub kind: String,
    pub options: Vec<String>,
}

/// Whether a workflow file can be dispatched, and its inputs.
pub fn dispatch_inputs(yaml: &str) -> Option<Vec<Input>> {
    let doc: serde_yaml::Value = serde_yaml::from_str(yaml).ok()?;
    let map = doc.as_mapping()?;
    // `on` is a string in YAML 1.2; a YAML 1.1 reader would make it `true`
    let on = map.get("on").or_else(|| map.get(serde_yaml::Value::Bool(true)))?;
    let wd = match on {
        serde_yaml::Value::String(s) => return (s == "workflow_dispatch").then(Vec::new),
        serde_yaml::Value::Sequence(seq) => return seq.iter().any(|x| x.as_str() == Some("workflow_dispatch")).then(Vec::new),
        serde_yaml::Value::Mapping(m) => m.get("workflow_dispatch")?,
        _ => return None,
    };
    let mut out = Vec::new();
    if let Some(inputs) = wd.get("inputs").and_then(|i| i.as_mapping()) {
        for (k, v) in inputs {
            let text = |key: &str| -> String {
                match v.get(key) {
                    Some(serde_yaml::Value::String(s)) => s.clone(),
                    Some(serde_yaml::Value::Bool(b)) => b.to_string(),
                    Some(serde_yaml::Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                }
            };
            out.push(Input {
                name: k.as_str().unwrap_or("").to_string(),
                description: text("description"),
                required: v.get("required").and_then(|r| r.as_bool()).unwrap_or(false),
                default: text("default"),
                kind: if text("type").is_empty() { "string".into() } else { text("type") },
                options: v.get("options").and_then(|o| o.as_sequence()).map(|s| s.iter().filter_map(|x| x.as_str().map(String::from).or_else(|| x.as_i64().map(|n| n.to_string()))).collect()).unwrap_or_default(),
            });
        }
    }
    Some(out)
}

/// The arguments of `gh workflow run` for a dispatch.
pub fn dispatch_args(workflow: &str, git_ref: &str, values: &[(String, String)]) -> Vec<String> {
    let mut a = vec!["workflow".to_string(), "run".into(), workflow.to_string()];
    if !git_ref.is_empty() {
        a.push("--ref".into());
        a.push(git_ref.to_string());
    }
    for (k, v) in values {
        a.push("-f".into());
        a.push(format!("{k}={v}"));
    }
    a
}

// ---------- running gh (blocking) ----------

pub fn gh(dir: &str, args: &[&str]) -> Result<Out, String> {
    let o = run(dir, "gh", args, &[("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1")], T, None)?;
    if o.ok() {
        Ok(o)
    } else {
        Err(o.both().lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("gh failed").to_string())
    }
}

pub fn workflows(dir: &str) -> Result<Vec<Workflow>, String> {
    gh(dir, &["workflow", "list", "--all", "--json", WORKFLOW_FIELDS]).map(|o| parse_workflows(&o.stdout))
}

pub fn runs(dir: &str, workflow: Option<&str>, branch: &str, limit: usize) -> Result<Vec<Run>, String> {
    let lim = limit.to_string();
    let mut args = vec!["run", "list", "-L", lim.as_str(), "--json", RUN_FIELDS];
    if let Some(w) = workflow {
        args.push("-w");
        args.push(w);
    }
    if !branch.is_empty() {
        args.push("-b");
        args.push(branch);
    }
    gh(dir, &args).map(|o| parse_runs(&o.stdout))
}

pub fn run_view(dir: &str, id: u64) -> Result<(Run, Vec<Job>), String> {
    let fields = format!("jobs,{RUN_FIELDS}");
    let o = gh(dir, &["run", "view", &id.to_string(), "--json", &fields])?;
    parse_run_view(&o.stdout).ok_or_else(|| "gh: unexpected answer".to_string())
}

/// The log of a run: the failed steps first (`--log-failed`), then, when `full`, the whole log.
pub fn logs(dir: &str, id: u64, full: bool) -> Result<String, String> {
    let ids = id.to_string();
    let failed = gh(dir, &["run", "view", &ids, "--log-failed"]).map(|o| tidy_log(&o.stdout)).unwrap_or_default();
    let mut out = String::new();
    if !failed.trim().is_empty() {
        out.push_str("════ Failed steps ════\n\n");
        out.push_str(&failed);
    }
    if full || failed.trim().is_empty() {
        match gh(dir, &["run", "view", &ids, "--log"]) {
            Ok(o) => {
                if !out.is_empty() {
                    out.push_str("\n\n════ Full log ════\n\n");
                }
                out.push_str(&tidy_log(&o.stdout));
            }
            Err(e) if out.is_empty() => return Err(e),
            Err(_) => {}
        }
    }
    Ok(super::cap(&out, 4 * 1024 * 1024))
}

/// The workflow files of the repository (.github/workflows/*.yml|yaml).
pub fn workflow_files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(dir.join(".github/workflows"))
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".yml") || n.ends_with(".yaml")).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNS: &str = r#"[
 {"attempt":1,"conclusion":"","createdAt":"2024-05-01T10:00:00Z","databaseId":9001,"displayTitle":"Add parser","event":"push","headBranch":"main","number":42,"startedAt":"2024-05-01T10:00:05Z","status":"in_progress","updatedAt":"2024-05-01T10:01:00Z","url":"https://github.com/o/r/actions/runs/9001","workflowName":"CI"},
 {"attempt":2,"conclusion":"failure","createdAt":"2024-04-30T09:00:00Z","databaseId":9000,"displayTitle":"Fix","event":"pull_request","headBranch":"fix","number":41,"startedAt":"2024-04-30T09:00:10Z","status":"completed","updatedAt":"2024-04-30T09:03:15Z","url":"https://github.com/o/r/actions/runs/9000","workflowName":"CI"}
]"#;

    #[test]
    fn runs_and_durations() {
        let v = parse_runs(RUNS);
        assert_eq!(v.len(), 2);
        assert!(v[0].active());
        assert_eq!(v[0].state(), "in_progress");
        let now = iso_secs("2024-05-01T10:02:05Z").unwrap();
        assert_eq!(v[0].duration(now), Some(120));
        assert_eq!(v[1].state(), "failure");
        assert_eq!(v[1].duration(now), Some(185));
        assert_eq!((v[1].attempt, v[1].branch.as_str(), v[1].event.as_str()), (2, "fix", "pull_request"));
        assert!(parse_runs("no").is_empty());
        let w = parse_workflows(r#"[{"id":161335,"name":"CI","path":".github/workflows/ci.yml","state":"active"}]"#);
        assert_eq!(w[0].path, ".github/workflows/ci.yml");
    }

    #[test]
    fn run_view_jobs() {
        let j = r#"{"databaseId":9000,"status":"completed","conclusion":"failure","displayTitle":"Fix","headBranch":"fix","event":"push","createdAt":"2024-04-30T09:00:00Z","startedAt":"2024-04-30T09:00:10Z","updatedAt":"2024-04-30T09:03:15Z","url":"u","workflowName":"CI","number":41,"attempt":1,
          "jobs":[{"databaseId":1,"name":"build","status":"completed","conclusion":"failure","startedAt":"2024-04-30T09:00:12Z","completedAt":"2024-04-30T09:02:12Z","url":"ju",
                   "steps":[{"name":"Set up job","status":"completed","conclusion":"success","number":1},{"name":"Run tests","status":"completed","conclusion":"failure","number":2}]},
                  {"databaseId":2,"name":"lint","status":"in_progress","conclusion":"","startedAt":"2024-04-30T09:00:12Z","completedAt":"0001-01-01T00:00:00Z","steps":[]}]}"#;
        let (run, jobs) = parse_run_view(j).unwrap();
        assert_eq!(run.id, 9000);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].steps[1].conclusion, "failure");
        assert_eq!(jobs[0].duration(0), Some(120));
        assert_eq!(jobs[1].state(), "in_progress");
        let now = iso_secs("2024-04-30T09:01:12Z").unwrap();
        assert_eq!(jobs[1].duration(now), Some(60));
    }

    #[test]
    fn logs_are_tidied() {
        let raw = "build\tRun tests\t2024-04-30T09:01:00.1234567Z \u{1b}[31mFAIL\u{1b}[0m test_a\nbuild\tRun tests\t2024-04-30T09:01:01.0000000Z done\nbuild\tPost\t2024-04-30T09:01:02.0000000Z cleanup\n";
        let t = tidy_log(raw);
        assert_eq!(t, "━━ build › Run tests\nFAIL test_a\ndone\n\n━━ build › Post\ncleanup\n");
    }

    #[test]
    fn dispatch() {
        let y = r#"
name: Deploy
on:
  push:
    branches: [main]
  workflow_dispatch:
    inputs:
      environment:
        description: Where to deploy
        required: true
        type: choice
        options: [staging, production]
        default: staging
      dry_run:
        type: boolean
        default: true
      note:
        description: A note
jobs: {}
"#;
        let i = dispatch_inputs(y).unwrap();
        assert_eq!(i.len(), 3);
        assert_eq!(i[0].name, "environment");
        assert!(i[0].required);
        assert_eq!(i[0].options, ["staging", "production"]);
        assert_eq!(i[1].kind, "boolean");
        assert_eq!(i[1].default, "true");
        assert_eq!(i[2].kind, "string");
        assert_eq!(dispatch_inputs("on: workflow_dispatch\njobs: {}\n"), Some(vec![]));
        assert_eq!(dispatch_inputs("on: [push, workflow_dispatch]\n"), Some(vec![]));
        assert_eq!(dispatch_inputs("on: push\n"), None);
        assert_eq!(dispatch_inputs("on:\n  push: {}\n"), None);
        assert_eq!(
            dispatch_args("deploy.yml", "main", &[("environment".into(), "staging".into())]),
            ["workflow", "run", "deploy.yml", "--ref", "main", "-f", "environment=staging"]
        );
    }

    /// A fake gh on PATH: what the menu runs gets the fixture outputs.
    #[test]
    fn fake_gh() {
        let d = std::env::temp_dir().join(format!("nxq-gh-{}", std::process::id()));
        crate::os::fs::create_dir_all(&d).unwrap();
        let script = format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n  'run list') cat <<'EOF'\n{RUNS}\nEOF\n;;\n  'workflow list') echo '[{{\"id\":1,\"name\":\"CI\",\"path\":\".github/workflows/ci.yml\",\"state\":\"active\"}}]';;\n  'run view') if [ \"$4\" = --log-failed ]; then printf 'build\\tRun tests\\t2024-04-30T09:01:00.0Z boom\\n'; else echo 'no' >&2; exit 1; fi;;\n  *) echo \"unknown command $1\" >&2; exit 1;;\nesac\n"
        );
        let gh_path = d.join("gh");
        crate::os::fs::write(&gh_path, script).unwrap();
        use crate::os::posix::fs::PermissionsExt;
        crate::os::fs::set_permissions(&gh_path, crate::os::fs::Permissions::from_mode(0o755)).unwrap();
        // run the fake by its path (PATH is the process's, shared by the tests)
        let dir = d.to_string_lossy().into_owned();
        let o = run(&dir, &gh_path.to_string_lossy(), &["run", "list", "-L", "5"], &[], T, None).unwrap();
        assert_eq!(parse_runs(&o.stdout).len(), 2);
        let o = run(&dir, &gh_path.to_string_lossy(), &["workflow", "list"], &[], T, None).unwrap();
        assert_eq!(parse_workflows(&o.stdout)[0].name, "CI");
        let o = run(&dir, &gh_path.to_string_lossy(), &["run", "view", "1", "--log-failed"], &[], T, None).unwrap();
        assert_eq!(tidy_log(&o.stdout), "━━ build › Run tests\nboom\n");
        let o = run(&dir, &gh_path.to_string_lossy(), &["pr", "x"], &[], T, None).unwrap();
        assert!(!o.ok());
        crate::os::fs::remove_dir_all(&d).unwrap();
    }
}
