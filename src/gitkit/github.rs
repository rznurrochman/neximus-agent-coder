//! GitHub for the Git menu (legacy/server/github.ts): a personal access token pasted in once, kept encrypted
//! (crate::secrets) in the "github" setting as legacy keeps it, and the few REST calls the menu needs: who the token
//! belongs to, the pull requests of a repository, one pull request with its checks and reviews, and opening a new one.
//! The same token lets git push / pull / fetch over HTTPS to github.com (see `net` in mod.rs).
//!
//! The calls go through the system's curl; the token is handed to it on stdin (a curl config), never on the
//! command line.
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Write;
use crate::os::process::{Command, Stdio};

const API: &str = "https://api.github.com";
pub const SETTING: &str = "github";

static TOKEN: Mutex<Option<String>> = Mutex::new(None);

/// owner/repo of a GitHub remote URL (https, ssh or git@), or None for any other host.
pub fn slug(url: &str) -> Option<(String, String)> {
    let u = url.trim();
    let lower = u.to_lowercase();
    let rest = if let Some(i) = ["https://", "http://"].iter().find_map(|p| lower.strip_prefix(p).map(|_| p.len())) {
        let after = &u[i..];
        let after = after.split_once('@').filter(|(user, _)| !user.contains('/')).map(|x| x.1).unwrap_or(after);
        after.strip_prefix("github.com/").or_else(|| after.strip_prefix("GitHub.com/"))?
    } else if lower.starts_with("ssh://git@github.com") {
        let after = &u["ssh://git@github.com".len()..];
        match after.strip_prefix(':') {
            Some(port) => port.split_once('/').map(|x| x.1)?,
            None => after.strip_prefix('/')?,
        }
    } else if lower.starts_with("git@github.com:") {
        &u["git@github.com:".len()..]
    } else {
        return None;
    };
    let rest = rest.trim_end_matches('/');
    let (owner, repo) = rest.split_once('/')?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

fn valid_part(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub connected: bool,
    pub login: String,
    pub name: String,
}

pub fn status_of(saved: &Value) -> Status {
    if saved["tokenEnc"].as_str().is_some_and(|t| !t.is_empty()) {
        Status { connected: true, login: saved["login"].as_str().unwrap_or("").into(), name: saved["name"].as_str().unwrap_or("").into() }
    } else {
        Status::default()
    }
}

/// The status from the settings (UI thread), decrypting the token once into memory for the git commands.
pub fn load() -> Status {
    let saved = crate::app::with(|a| a.store.setting(SETTING)).unwrap_or(Value::Null);
    let st = status_of(&saved);
    if st.connected && TOKEN.lock().is_none() {
        if let Some(enc) = saved["tokenEnc"].as_str() {
            *TOKEN.lock() = crate::secrets::unprotect(enc).ok();
        }
    }
    if !st.connected {
        *TOKEN.lock() = None;
    }
    st
}

/// The token in memory (any thread), or None.
pub fn token() -> Option<String> {
    TOKEN.lock().clone()
}

/// Escapes a value for a curl config file ("..." with backslash escapes).
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub struct Reply {
    pub headers: String,
    pub data: Value,
}

/// One REST call. Blocks (call it off the UI thread).
pub fn call(method: &str, path: &str, body: Option<&Value>, token: Option<&str>) -> Result<Reply, String> {
    let auth = token.map(String::from).or_else(self::token).ok_or("Connect GitHub first: paste a token in Git > GitHub.")?;
    let mut config = String::new();
    config += &format!("url = {}\n", quote(&format!("{API}{path}")));
    config += &format!("request = {}\n", quote(method));
    config += &format!("header = {}\n", quote("Accept: application/vnd.github+json"));
    config += &format!("header = {}\n", quote(&format!("Authorization: Bearer {auth}")));
    config += &format!("header = {}\n", quote("X-GitHub-Api-Version: 2022-11-28"));
    config += &format!("header = {}\n", quote("User-Agent: Neximus-Agent-Coder"));
    if let Some(b) = body {
        config += &format!("header = {}\n", quote("Content-Type: application/json"));
        config += &format!("data-binary = {}\n", quote(&b.to_string()));
    }
    let mut child = Command::new("curl")
        .args(["-sS", "-i", "--max-time", "20", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not reach GitHub: curl: {e}"))?;
    if let Some(mut s) = child.stdin.take() {
        let _ = s.write_all(config.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("Could not reach GitHub: {e}"))?;
    if !out.status.success() {
        return Err(format!("Could not reach GitHub: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    // -i: the headers come first (several blocks after a 100 Continue or a redirect)
    let mut rest = text.as_str();
    let mut headers = String::new();
    let mut status = 0;
    while rest.starts_with("HTTP/") {
        let (head, body) = rest.split_once("\n\n").unwrap_or((rest, ""));
        status = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).unwrap_or(0);
        headers = head.to_string();
        rest = body;
    }
    let data: Value = if status == 204 { Value::Null } else { serde_json::from_str(rest).unwrap_or(Value::Null) };
    if !(200..300).contains(&status) {
        let msg = data["message"].as_str().unwrap_or("").to_string();
        let detail: Vec<String> = data["errors"].as_array().map(|a| a.iter().filter_map(|e| e["message"].as_str().map(String::from)).collect()).unwrap_or_default();
        if status == 401 {
            return Err("GitHub refused the token (expired or revoked). Connect again with a new one.".into());
        }
        if status == 404 {
            return Err("GitHub did not find it. Is the token allowed to see this repository?".into());
        }
        let detail = if detail.is_empty() { String::new() } else { format!(" ({})", detail.join("; ")) };
        return Err(format!("GitHub: {}{detail}", if msg.is_empty() { format!("HTTP {status}") } else { msg }));
    }
    Ok(Reply { headers, data })
}

fn header(headers: &str, name: &str) -> String {
    headers.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string())).unwrap_or_default()
}

/// Checks the token with GitHub (who is it?): the setting to save (UI thread saves it).
pub fn connect(token: &str) -> Result<Value, String> {
    let value = token.trim();
    if value.is_empty() {
        return Err("Paste a GitHub token.".into());
    }
    if value.chars().any(char::is_whitespace) || value.len() > 400 {
        return Err("That does not look like a GitHub token.".into());
    }
    let r = call("GET", "/user", None, Some(value))?;
    let enc = crate::secrets::protect(value)?;
    *TOKEN.lock() = Some(value.to_string());
    Ok(json!({
        "tokenEnc": enc,
        "login": r.data["login"].as_str().unwrap_or(""),
        "name": r.data["name"].as_str().unwrap_or(""),
        "avatar": r.data["avatar_url"].as_str().unwrap_or(""),
        "scopes": header(&r.headers, "x-oauth-scopes"),
    }))
}

pub fn forget() {
    *TOKEN.lock() = None;
}

fn slug_path(owner: &str, repo: &str) -> Result<String, String> {
    if !valid_part(owner) || !valid_part(repo) {
        return Err("Not a GitHub repository.".into());
    }
    Ok(format!("{owner}/{repo}"))
}

#[derive(Clone, Debug, Default)]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub user: String,
    pub head: String,
    pub head_repo: String,
    pub base: String,
    pub base_repo: String,
    pub url: String,
}

pub fn pull_view(pr: &Value) -> Pull {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    Pull {
        number: pr["number"].as_u64().unwrap_or(0),
        title: s(&pr["title"]),
        state: if pr["merged_at"].is_string() { "merged".into() } else { s(&pr["state"]) },
        draft: pr["draft"].as_bool().unwrap_or(false),
        user: s(&pr["user"]["login"]),
        head: s(&pr["head"]["ref"]),
        head_repo: s(&pr["head"]["repo"]["full_name"]),
        base: s(&pr["base"]["ref"]),
        base_repo: s(&pr["base"]["repo"]["full_name"]),
        url: s(&pr["html_url"]),
    }
}

pub fn pulls(owner: &str, repo: &str) -> Result<Vec<Pull>, String> {
    let r = call("GET", &format!("/repos/{}/pulls?state=open&per_page=50&sort=updated&direction=desc", slug_path(owner, repo)?), None, None)?;
    Ok(r.data.as_array().map(|a| a.iter().map(pull_view).collect()).unwrap_or_default())
}

#[derive(Clone, Debug, Default)]
pub struct Check {
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub url: String,
}

#[derive(Clone, Debug, Default)]
pub struct PullDetail {
    pub pull: Pull,
    pub body: String,
    pub mergeable_state: String,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub commits: u64,
    pub checks: Vec<Check>,
    /// (user, state)
    pub reviews: Vec<(String, String)>,
}

pub fn pull(owner: &str, repo: &str, number: u64) -> Result<PullDetail, String> {
    if number < 1 {
        return Err("Which pull request?".into());
    }
    let slug = slug_path(owner, repo)?;
    let pr = call("GET", &format!("/repos/{slug}/pulls/{number}"), None, None)?.data;
    let head = pr["head"]["sha"].as_str().unwrap_or("").to_string();
    let checks = call("GET", &format!("/repos/{slug}/commits/{head}/check-runs?per_page=50"), None, None).map(|r| r.data).unwrap_or(Value::Null);
    let reviews = call("GET", &format!("/repos/{slug}/pulls/{number}/reviews?per_page=50"), None, None).map(|r| r.data).unwrap_or(Value::Null);
    let statuses = call("GET", &format!("/repos/{slug}/commits/{head}/status"), None, None).map(|r| r.data).unwrap_or(Value::Null);
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut list = Vec::new();
    for c in checks["check_runs"].as_array().into_iter().flatten() {
        list.push(Check { name: s(&c["name"]), status: s(&c["status"]), conclusion: c["conclusion"].as_str().map(String::from), url: s(&c["html_url"]) });
    }
    for c in statuses["statuses"].as_array().into_iter().flatten() {
        let state = s(&c["state"]);
        list.push(Check { name: s(&c["context"]), status: "completed".into(), conclusion: if state == "pending" { None } else { Some(state) }, url: s(&c["target_url"]) });
    }
    Ok(PullDetail {
        pull: pull_view(&pr),
        body: s(&pr["body"]),
        mergeable_state: s(&pr["mergeable_state"]),
        additions: pr["additions"].as_u64().unwrap_or(0),
        deletions: pr["deletions"].as_u64().unwrap_or(0),
        changed_files: pr["changed_files"].as_u64().unwrap_or(0),
        commits: pr["commits"].as_u64().unwrap_or(0),
        checks: list,
        reviews: reviews.as_array().map(|a| a.iter().map(|r| (s(&r["user"]["login"]), s(&r["state"]))).collect()).unwrap_or_default(),
    })
}

pub fn create_pull(owner: &str, repo: &str, title: &str, head: &str, base: &str, body: &str, draft: bool) -> Result<Pull, String> {
    if title.trim().is_empty() {
        return Err("Give the pull request a title.".into());
    }
    if head.trim().is_empty() || base.trim().is_empty() {
        return Err("Choose the branch to merge and the branch to merge into.".into());
    }
    let b = json!({ "title": title.trim(), "head": head.trim(), "base": base.trim(), "body": body, "draft": draft });
    let r = call("POST", &format!("/repos/{}/pulls", slug_path(owner, repo)?), Some(&b), None)?;
    Ok(pull_view(&r.data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        let s = |u: &str| slug(u).map(|(o, r)| format!("{o}/{r}"));
        assert_eq!(s("https://github.com/me/app.git").as_deref(), Some("me/app"));
        assert_eq!(s("https://user@github.com/me/app").as_deref(), Some("me/app"));
        assert_eq!(s("git@github.com:me/app.git").as_deref(), Some("me/app"));
        assert_eq!(s("ssh://git@github.com/me/app.git").as_deref(), Some("me/app"));
        assert_eq!(s("ssh://git@github.com:22/me/app.git").as_deref(), Some("me/app"));
        assert_eq!(s("https://gitlab.com/me/app.git"), None);
        assert_eq!(s("https://github.com/me"), None);
    }

    #[test]
    fn curl_config_quotes() {
        assert_eq!(quote("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(header("HTTP/2 200\nx-oauth-scopes: repo, gist\n", "X-OAuth-Scopes"), "repo, gist");
    }

    #[test]
    fn pull_views() {
        let p = pull_view(&json!({"number": 3, "title": "T", "state": "closed", "merged_at": "2024", "user": {"login": "me"}, "head": {"ref": "f", "sha": "s", "repo": {"full_name": "a/b"}}, "base": {"ref": "main", "repo": {"full_name": "a/b"}}}));
        assert_eq!((p.number, p.state.as_str(), p.head.as_str(), p.head_repo.as_str()), (3, "merged", "f", "a/b"));
    }
}
