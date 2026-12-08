//! AI suggestions for the editors of the agent window (ghost text, only when asked: Alt+\ or the right-click
//! menu). The provider is chosen in Settings › Editor: the Anthropic API (a key of the user's, kept encrypted), the
//! CLI of an account that is already logged in (Claude Code, Codex), or a local Ollama model. Off until chosen.
//!
//! Everything here runs on a worker thread: `suggest` blocks until the answer (or an error) is there.
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const SETTING: &str = "aiSuggest";
pub const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-haiku-5-5";
pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_OLLAMA_MODEL: &str = "qwen2.5-coder:7b";

#[derive(Clone, Debug, PartialEq)]
pub enum Provider {
    Off,
    Anthropic,
    /// "claude" or "codex"
    Cli(String),
    Ollama,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub provider: Provider,
    pub anthropic_model: String,
    /// the API key, encrypted with the app's key (secrets::protect); empty: none
    pub anthropic_key: String,
    pub anthropic_url: String,
    pub cli_model: String,
    pub ollama_url: String,
    pub ollama_model: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            provider: Provider::Off,
            anthropic_model: DEFAULT_ANTHROPIC_MODEL.into(),
            anthropic_key: String::new(),
            anthropic_url: ANTHROPIC_URL.into(),
            cli_model: String::new(),
            ollama_url: DEFAULT_OLLAMA_URL.into(),
            ollama_model: DEFAULT_OLLAMA_MODEL.into(),
        }
    }
}

fn s(v: &Value, k: &str, d: &str) -> String {
    v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).unwrap_or(d).to_string()
}

impl Settings {
    pub fn from_json(v: &Value) -> Settings {
        let d = Settings::default();
        let provider = match v.get("provider").and_then(Value::as_str).unwrap_or("off") {
            "anthropic" => Provider::Anthropic,
            "claude" => Provider::Cli("claude".into()),
            "codex" => Provider::Cli("codex".into()),
            "ollama" => Provider::Ollama,
            _ => Provider::Off,
        };
        Settings {
            provider,
            anthropic_model: s(v, "anthropicModel", &d.anthropic_model),
            anthropic_key: s(v, "anthropicKey", ""),
            anthropic_url: s(v, "anthropicUrl", &d.anthropic_url),
            cli_model: s(v, "cliModel", ""),
            ollama_url: s(v, "ollamaUrl", &d.ollama_url),
            ollama_model: s(v, "ollamaModel", &d.ollama_model),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "provider": self.provider_key(),
            "anthropicModel": self.anthropic_model,
            "anthropicKey": self.anthropic_key,
            "anthropicUrl": if self.anthropic_url == ANTHROPIC_URL { "" } else { self.anthropic_url.as_str() },
            "cliModel": self.cli_model,
            "ollamaUrl": self.ollama_url,
            "ollamaModel": self.ollama_model,
        })
    }

    pub fn provider_key(&self) -> &str {
        match &self.provider {
            Provider::Off => "off",
            Provider::Anthropic => "anthropic",
            Provider::Cli(c) => c.as_str(),
            Provider::Ollama => "ollama",
        }
    }

    /// What the menu says the suggestion comes from.
    pub fn label(&self) -> String {
        match &self.provider {
            Provider::Off => "off".into(),
            Provider::Anthropic => format!("Anthropic API · {}", self.anthropic_model),
            Provider::Cli(c) => format!("{} CLI (your logged-in account)", if c == "codex" { "Codex" } else { "Claude Code" }),
            Provider::Ollama => format!("Ollama · {}", self.ollama_model),
        }
    }
}

/// What the model is given: the file, the text around the cursor and names of the project that may be used.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// the path shown to the model (relative to the project)
    pub path: String,
    pub language: String,
    /// the text before the cursor (its end is the cursor) and after it
    pub prefix: String,
    pub suffix: String,
    /// "name — kind — file" lines of the project index near what is typed
    pub context: Vec<String>,
}

/// The last `lines` lines of a text (a prefix: what the model needs most is right before the cursor).
pub fn tail_lines(text: &str, lines: usize) -> &str {
    let mut n = 0;
    for (i, c) in text.char_indices().rev() {
        if c == '\n' {
            n += 1;
            if n > lines {
                return &text[i + 1..];
            }
        }
    }
    text
}

/// The first `lines` lines of a text.
pub fn head_lines(text: &str, lines: usize) -> &str {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if c == '\n' {
            n += 1;
            if n >= lines {
                return &text[..i];
            }
        }
    }
    text
}

pub const SYSTEM: &str = "You complete code inside an editor. You are given a file with the marker <CURSOR> where the \
user's cursor is. Write only the text to insert at the cursor: the rest of the current statement or line, or a small \
block (at most about 15 lines) when the context clearly calls for it. Match the file's language, indentation and style, \
use names that exist in the file or in the listed project symbols, and never repeat the text that already follows the \
cursor. Answer with the inserted text between <completion> and </completion> and nothing else. If nothing sensible \
can be inserted, answer <completion></completion>.";

/// The user message: the file around the cursor, with the marker.
pub fn user_prompt(r: &Request) -> String {
    let mut out = format!("File: {}\nLanguage: {}\n", r.path, if r.language.is_empty() { "unknown" } else { &r.language });
    if !r.context.is_empty() {
        out.push_str("\nSymbols of the project that may be relevant:\n");
        for c in r.context.iter().take(40) {
            out.push_str("- ");
            out.push_str(c);
            out.push('\n');
        }
    }
    out.push_str("\n<file>\n");
    out.push_str(tail_lines(&r.prefix, 150));
    out.push_str("<CURSOR>");
    out.push_str(head_lines(&r.suffix, 60));
    out.push_str("\n</file>");
    out
}

/// The inserted text of an answer: what is between the completion tags (or a fenced block, or the whole answer),
/// with the start of the text after the cursor that it repeats cut off.
pub fn parse_completion(answer: &str, suffix: &str) -> String {
    let mut t = match (answer.rfind("<completion>"), answer.rfind("</completion>")) {
        (Some(a), Some(b)) if b >= a + 12 => answer[a + 12..b].to_string(),
        (Some(a), None) => answer[a + 12..].to_string(),
        _ => {
            let a = answer.trim();
            // a fenced block: its body
            if let Some(rest) = a.strip_prefix("```") {
                let body = rest.split_once('\n').map(|x| x.1).unwrap_or("");
                body.rsplit_once("```").map(|x| x.0).unwrap_or(body).to_string()
            } else {
                a.to_string()
            }
        }
    };
    // a model sometimes starts with a newline that is not there in the file's flow
    if t.starts_with('\n') && !answer.contains("<completion>\n\n") && answer.contains("<completion>\n") {
        t.remove(0);
    }
    while t.ends_with('\n') && suffix.starts_with('\n') {
        t.pop();
    }
    // the answer ends with what already follows the cursor (a closing bracket, the rest of the line): cut it
    let rest_of_line = suffix.split('\n').next().unwrap_or("").trim_end();
    if !rest_of_line.is_empty() && t.trim_end().ends_with(rest_of_line) {
        let cut = t.trim_end().len() - rest_of_line.len();
        t.truncate(cut);
    }
    t
}

/// Asks the provider for a completion: the text to insert at the cursor ("" when it has none).
pub fn suggest(settings: &Settings, req: &Request, key: Option<String>) -> Result<String, String> {
    match &settings.provider {
        Provider::Off => Err("AI suggestions are off: choose a provider in Settings › Editor".into()),
        Provider::Anthropic => {
            let key = key.filter(|k| !k.trim().is_empty()).ok_or("No Anthropic API key: add it in Settings › Editor")?;
            let answer = anthropic(&settings.anthropic_url, &key, &settings.anthropic_model, &user_prompt(req))?;
            Ok(parse_completion(&answer, &req.suffix))
        }
        Provider::Cli(cli) => {
            let answer = cli_answer(cli, &settings.cli_model, &user_prompt(req))?;
            Ok(parse_completion(&answer, &req.suffix))
        }
        Provider::Ollama => {
            let answer = ollama(&settings.ollama_url, &settings.ollama_model, req)?;
            // a fill-in-the-middle answer is the inserted text itself
            Ok(parse_completion(&answer, &req.suffix))
        }
    }
}

/// The request body of the Anthropic Messages API: a short, fast answer (thinking off, low effort).
pub fn anthropic_body(model: &str, user: &str) -> Value {
    json!({
        "model": model,
        "max_tokens": 1024,
        "thinking": { "type": "disabled" },
        "output_config": { "effort": "low" },
        "system": SYSTEM,
        "messages": [{ "role": "user", "content": user }],
    })
}

/// The text of a Messages API answer, or why there is none.
pub fn anthropic_text(status: u16, body: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| format!("The Anthropic API answered {status} with something that is not JSON"))?;
    if status != 200 {
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("no message");
        return Err(match status {
            401 => "The Anthropic API refused the key (401): check it in Settings › Editor".to_string(),
            429 => format!("The Anthropic API is rate limited (429): {msg}"),
            _ => format!("The Anthropic API answered {status}: {msg}"),
        });
    }
    if v["stop_reason"] == "refusal" {
        return Err("The model declined to complete this code".into());
    }
    Ok(v["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(""))
}

fn anthropic(url: &str, key: &str, model: &str, user: &str) -> Result<String, String> {
    use crate::views::api::apicore::client;
    let body = anthropic_body(model, user).to_string().into_bytes();
    let req = client::HttpReq {
        method: "POST".into(),
        url: url.into(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("x-api-key".into(), key.trim().into()),
            ("anthropic-version".into(), "2026-10-21".into()),
        ],
        body,
        timeout_ms: 30_000,
        follow: false,
        verify: true,
    };
    let r = client::send(&req, None).map_err(|e| format!("Anthropic API: {}", e.msg))?;
    anthropic_text(r.status, &r.text())
}

/// The request body of Ollama's /api/generate: fill in the middle (prompt + suffix) when the model can.
pub fn ollama_body(model: &str, req: &Request) -> Value {
    json!({
        "model": model,
        "prompt": tail_lines(&req.prefix, 150),
        "suffix": head_lines(&req.suffix, 60),
        "stream": false,
        "options": { "num_predict": 256, "temperature": 0.2 },
    })
}

fn ollama(base: &str, model: &str, req: &Request) -> Result<String, String> {
    use crate::views::api::apicore::client;
    let url = format!("{}/api/generate", base.trim_end_matches('/'));
    let r = client::send(
        &client::HttpReq {
            method: "POST".into(),
            url,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: ollama_body(model, req).to_string().into_bytes(),
            timeout_ms: 60_000,
            follow: false,
            verify: true,
        },
        None,
    )
    .map_err(|e| format!("Ollama at {base}: {} (is it running? `ollama serve`)", e.msg))?;
    let v: Value = serde_json::from_str(&r.text()).map_err(|_| format!("Ollama answered {} with something that is not JSON", r.status))?;
    if r.status != 200 {
        return Err(format!("Ollama: {}", v["error"].as_str().unwrap_or("error")));
    }
    Ok(v["response"].as_str().unwrap_or("").to_string())
}

/// The command line of a CLI asked once, without a session: (program, arguments). The prompt goes to its stdin.
pub fn cli_command(cli: &str, model: &str) -> (String, Vec<String>) {
    if cli == "codex" {
        let mut a = vec!["exec".to_string(), "--skip-git-repo-check".into()];
        if !model.is_empty() {
            a.extend(["-m".into(), model.into()]);
        }
        a.push("-".into());
        ("codex".into(), a)
    } else {
        let mut a = vec!["-p".to_string(), "--output-format".into(), "text".into()];
        a.extend(["--model".into(), if model.is_empty() { "haiku".into() } else { model.into() }]);
        ("claude".into(), a)
    }
}

fn cli_answer(cli: &str, model: &str, user: &str) -> Result<String, String> {
    let (prog, args) = cli_command(cli, model);
    let path = crate::agents::which(&prog).ok_or_else(|| format!("{prog} is not installed"))?;
    let prompt = format!("{SYSTEM}\n\n{user}");
    run_cli(&prog, &path, &args, &prompt, Duration::from_secs(90), "<completion>")
}

/// Runs a CLI once with the prompt on its stdin, in a folder of its own; its stdout. A failed run is an error
/// unless its output still holds `good` (an answer printed before a failing exit).
fn run_cli(prog: &str, path: &str, args: &[String], prompt: &str, limit: Duration, good: &str) -> Result<String, String> {
    // a folder of its own: the CLI must not read or touch the project for this
    let dir = std::env::temp_dir().join("neximus-ai-suggest");
    let _ = std::fs::create_dir_all(&dir);
    let mut child = Command::new(path).args(args).current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{prog}: {e}"))?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(prompt.as_bytes());
    }
    let mut out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let text = reader.join().unwrap_or_default();
                if !st.success() && (good.is_empty() || !text.contains(good)) {
                    let mut err = String::new();
                    if let Some(mut e) = child.stderr.take() {
                        let _ = e.read_to_string(&mut err);
                    }
                    let line = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it failed").trim().chars().take(200).collect::<String>();
                    return Err(format!("{prog}: {line}"));
                }
                return Ok(text);
            }
            Ok(None) if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{prog} took more than {} s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

// ---------- one question with other instructions (other screens: generated data, …) ----------

/// The Anthropic Messages API body of a question with its own instructions.
pub fn ask_anthropic_body(model: &str, system: &str, user: &str, max_tokens: u32) -> Value {
    json!({
        "model": model,
        "max_tokens": max_tokens,
        "thinking": { "type": "disabled" },
        "system": system,
        "messages": [{ "role": "user", "content": user }],
    })
}

/// Ollama's /api/chat body: the instructions as the system message; `json`: the answer is a JSON document.
pub fn ask_ollama_body(model: &str, system: &str, user: &str, json_answer: bool, max_tokens: u32) -> Value {
    let mut b = json!({
        "model": model,
        "messages": [{ "role": "system", "content": system }, { "role": "user", "content": user }],
        "stream": false,
        "options": { "num_predict": max_tokens, "temperature": 0.7 },
    });
    if json_answer {
        b["format"] = json!("json");
    }
    b
}

fn post_json(url: &str, headers: Vec<(String, String)>, body: &Value, timeout_ms: u64) -> Result<(u16, String), String> {
    use crate::views::api::apicore::client;
    let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
    h.extend(headers);
    let r = client::send(&client::HttpReq { method: "POST".into(), url: url.into(), headers: h, body: body.to_string().into_bytes(), timeout_ms, follow: false, verify: true }, None).map_err(|e| e.msg)?;
    Ok((r.status, r.text()))
}

/// Asks the provider of Settings one question with its own instructions (`system`), not the completion prompt:
/// the text of the answer. `json_answer`: ask for a JSON document (Ollama's format mode; the others are told so in
/// the instructions). `key`: the decrypted Anthropic key.
pub fn ask(settings: &Settings, key: Option<String>, system: &str, user: &str, json_answer: bool, max_tokens: u32) -> Result<String, String> {
    match &settings.provider {
        Provider::Off => Err("No AI provider is chosen: pick one in Settings › Editor (AI suggestions)".into()),
        Provider::Anthropic => {
            let key = key.filter(|k| !k.trim().is_empty()).ok_or("No Anthropic API key: add it in Settings › Editor")?;
            let headers = vec![("x-api-key".to_string(), key.trim().to_string()), ("anthropic-version".to_string(), "2026-10-21".to_string())];
            let (status, body) = post_json(&settings.anthropic_url, headers, &ask_anthropic_body(&settings.anthropic_model, system, user, max_tokens), 120_000).map_err(|e| format!("Anthropic API: {e}"))?;
            anthropic_text(status, &body)
        }
        Provider::Ollama => {
            let base = settings.ollama_url.trim_end_matches('/');
            let (status, body) = post_json(&format!("{base}/api/chat"), vec![], &ask_ollama_body(&settings.ollama_model, system, user, json_answer, max_tokens), 300_000).map_err(|e| format!("Ollama at {base}: {e} (is it running? `ollama serve`)"))?;
            let v: Value = serde_json::from_str(&body).map_err(|_| format!("Ollama answered {status} with something that is not JSON"))?;
            if status != 200 {
                return Err(format!("Ollama: {}", v["error"].as_str().unwrap_or("error")));
            }
            Ok(v.pointer("/message/content").and_then(Value::as_str).unwrap_or("").to_string())
        }
        Provider::Cli(cli) => {
            let (prog, args) = cli_command(cli, &settings.cli_model);
            let path = crate::agents::which(&prog).ok_or_else(|| format!("{prog} is not installed"))?;
            run_cli(&prog, &path, &args, &format!("{system}\n\n{user}"), Duration::from_secs(240), "")
        }
    }
}

/// The CLI path of `ask` with a given program (tests: a script that stands in for the agent).
#[cfg(test)]
pub fn ask_with_program(path: &str, system: &str, user: &str) -> Result<String, String> {
    run_cli("test", path, &[], &format!("{system}\n\n{user}"), Duration::from_secs(30), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let mut s = Settings::default();
        assert_eq!(s.provider, Provider::Off);
        s.provider = Provider::Cli("codex".into());
        s.anthropic_key = "nx1:abc".into();
        let back = Settings::from_json(&s.to_json());
        assert_eq!(back.provider, Provider::Cli("codex".into()));
        assert_eq!(back.anthropic_key, "nx1:abc");
        assert_eq!(back.anthropic_url, ANTHROPIC_URL);
        assert_eq!(Settings::from_json(&json!({})).anthropic_model, DEFAULT_ANTHROPIC_MODEL);
    }

    #[test]
    fn prompt_has_the_cursor_and_bounded_context() {
        let prefix: String = (0..400).map(|i| format!("line{i}\n")).collect::<String>() + "let x = ";
        let r = Request { path: "src/a.rs".into(), language: "rust".into(), prefix, suffix: ";\nfn b() {}\n".into(), context: vec!["foo — function — src/b.rs".into()] };
        let p = user_prompt(&r);
        assert!(p.contains("let x = <CURSOR>;\nfn b() {}"));
        assert!(!p.contains("line200\n"));
        assert!(p.contains("line399\n"));
        assert!(p.contains("- foo — function — src/b.rs"));
    }

    #[test]
    fn completions_are_parsed() {
        assert_eq!(parse_completion("<completion>foo(1)</completion>", ";\n"), "foo(1)");
        assert_eq!(parse_completion("Sure:\n<completion>a + b</completion>", ""), "a + b");
        assert_eq!(parse_completion("```rust\nlet y = 2;\n```", "\n"), "let y = 2;");
        assert_eq!(parse_completion("<completion></completion>", ""), "");
        // the text after the cursor is not repeated
        assert_eq!(parse_completion("<completion>bar(x));</completion>", "));\n"), "bar(x");
        assert_eq!(parse_completion("<completion>\n    return 1;\n</completion>", "\n}"), "    return 1;");
    }

    #[test]
    fn anthropic_body_and_answers() {
        let b = anthropic_body("claude-haiku-5-5", "hi");
        assert_eq!(b["model"], "claude-haiku-5-5");
        assert_eq!(b["thinking"]["type"], "disabled");
        assert_eq!(b["output_config"]["effort"], "low");
        assert!(b.get("temperature").is_none());
        let ok = r#"{"content":[{"type":"text","text":"<completion>x</completion>"}],"stop_reason":"end_turn"}"#;
        assert_eq!(anthropic_text(200, ok).unwrap(), "<completion>x</completion>");
        assert!(anthropic_text(200, r#"{"content":[],"stop_reason":"refusal"}"#).is_err());
        assert!(anthropic_text(401, r#"{"error":{"message":"invalid x-api-key"}}"#).unwrap_err().contains("401"));
    }

    #[test]
    fn anthropic_request_over_http() {
        // a fake API on 127.0.0.1: the request it gets, and a canned answer
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 65536];
            let mut got = Vec::new();
            loop {
                let n = c.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got).to_string();
                if let Some(i) = t.find("\r\n\r\n") {
                    let len: usize = t.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if got.len() >= i + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let body = r#"{"content":[{"type":"text","text":"<completion>42</completion>"}],"stop_reason":"end_turn"}"#;
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&got).to_string()
        });
        let s = Settings { provider: Provider::Anthropic, anthropic_url: format!("http://127.0.0.1:{port}/v1/messages"), ..Settings::default() };
        let r = Request { path: "a.py".into(), language: "python".into(), prefix: "x = ".into(), suffix: "\n".into(), context: vec![] };
        assert_eq!(suggest(&s, &r, Some("test-key".into())).unwrap(), "42");
        let sent = h.join().unwrap();
        assert!(sent.contains("x-api-key: test-key"));
        assert!(sent.contains("anthropic-version: 2026-10-21"));
        assert!(sent.contains("x = <CURSOR>"));
        // no key: a clear error, nothing sent
        assert!(suggest(&s, &r, None).unwrap_err().contains("API key"));
    }

    #[test]
    fn cli_commands() {
        assert_eq!(cli_command("claude", "").1, vec!["-p", "--output-format", "text", "--model", "haiku"]);
        assert_eq!(cli_command("codex", "o4").1, vec!["exec", "--skip-git-repo-check", "-m", "o4", "-"]);
    }
}
