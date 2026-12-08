//! The text sent to an agent when the user asks it to help debug: selected log lines, or a stopped debug session
//! (why it stopped, the exception, the call stack, the locals and the source around the line).

/// What a stopped session shows, gathered by the screen.
#[derive(Clone, Debug, Default)]
pub struct Stopped {
    pub project: String,
    pub config: String,
    pub adapter: String,
    /// "breakpoint", "exception", "step"...
    pub reason: String,
    pub description: String,
    /// exception id and its message / details (exceptionInfo)
    pub exception: String,
    /// "name (file:line)" from the top
    pub frames: Vec<String>,
    /// (scope, name, type, value)
    pub locals: Vec<(String, String, String, String)>,
    /// the file and line of the selected frame, and the source around it ("  12 | code", the line marked)
    pub location: String,
    pub snippet: String,
    /// the last lines of the program's output
    pub output: Vec<String>,
}

const MAX_VALUE: usize = 300;

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// The prompt for a stopped session.
pub fn stopped(s: &Stopped, ask: &str) -> String {
    let mut out = String::new();
    out.push_str(if ask.trim().is_empty() { "Help me debug this. The program is stopped in the debugger; explain the cause and suggest a fix (show the change)." } else { ask.trim() });
    out.push_str("\n\n");
    out.push_str(&format!("Project: {}\n", s.project));
    if !s.config.is_empty() {
        out.push_str(&format!("Launch configuration: {} ({})\n", s.config, s.adapter));
    }
    let why = if s.description.is_empty() { s.reason.clone() } else { format!("{} — {}", s.reason, s.description) };
    out.push_str(&format!("Stopped: {why}\n"));
    if !s.exception.trim().is_empty() {
        out.push_str(&format!("\nException:\n{}\n", cut(s.exception.trim(), 4000)));
    }
    if !s.location.is_empty() {
        out.push_str(&format!("\nAt {}:\n", s.location));
        if !s.snippet.is_empty() {
            out.push_str(&format!("```\n{}\n```\n", s.snippet.trim_end()));
        }
    }
    if !s.frames.is_empty() {
        out.push_str("\nCall stack (innermost first):\n");
        for (i, f) in s.frames.iter().take(30).enumerate() {
            out.push_str(&format!("  #{i} {f}\n"));
        }
        if s.frames.len() > 30 {
            out.push_str(&format!("  … {} more frames\n", s.frames.len() - 30));
        }
    }
    if !s.locals.is_empty() {
        out.push_str("\nVariables:\n");
        for (scope, name, ty, value) in s.locals.iter().take(60) {
            let ty = if ty.is_empty() { String::new() } else { format!(": {ty}") };
            out.push_str(&format!("  [{scope}] {name}{ty} = {}\n", cut(&value.replace('\n', " "), MAX_VALUE)));
        }
    }
    if !s.output.is_empty() {
        out.push_str("\nLast output of the program:\n```\n");
        for l in s.output.iter().rev().take(40).collect::<Vec<_>>().into_iter().rev() {
            out.push_str(&cut(l, 400));
            out.push('\n');
        }
        out.push_str("```\n");
    }
    out
}

/// The prompt for log lines (as shown: time, source, text).
pub fn log_lines(project: &str, lines: &[String], ask: &str) -> String {
    let mut out = String::new();
    out.push_str(if ask.trim().is_empty() { "Help me debug this. Here are log lines (or a stack trace) from my system; explain what went wrong and how to fix it. Look at the code of this project where it is involved." } else { ask.trim() });
    out.push_str("\n\n");
    if !project.is_empty() {
        out.push_str(&format!("Project: {project}\n\n"));
    }
    out.push_str("```\n");
    let max = 200;
    let skip = lines.len().saturating_sub(max);
    if skip > 0 {
        out.push_str(&format!("… {skip} earlier lines left out\n"));
    }
    for l in &lines[skip..] {
        out.push_str(&cut(l, 1000));
        out.push('\n');
    }
    out.push_str("```\n");
    out
}

/// The source around `line` (1-based) of `text`, the line marked with "→".
pub fn snippet(text: &str, line: usize, around: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if line == 0 || line > lines.len() {
        return String::new();
    }
    let a = line.saturating_sub(around + 1);
    let z = (line + around).min(lines.len());
    let w = z.to_string().len();
    (a..z).map(|i| format!("{} {:>w$} | {}", if i + 1 == line { "→" } else { " " }, i + 1, lines[i])).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_prompt_has_everything() {
        let s = Stopped {
            project: "/p".into(),
            config: "C".into(),
            adapter: "gdb".into(),
            reason: "exception".into(),
            description: "SIGSEGV".into(),
            exception: "Segmentation fault".into(),
            frames: vec!["add (t.c:3)".into(), "main (t.c:8)".into()],
            locals: vec![("Locals".into(), "s".into(), "int".into(), "7".into())],
            location: "/p/t.c:3".into(),
            snippet: snippet("a\nb\nc\nd", 3, 1),
            output: vec!["i=0".into()],
        };
        let p = stopped(&s, "");
        for want in ["Help me debug", "Stopped: exception — SIGSEGV", "Segmentation fault", "#1 main (t.c:8)", "[Locals] s: int = 7", "→ 3 | c", "i=0"] {
            assert!(p.contains(want), "missing {want} in {p}");
        }
        assert!(stopped(&s, "Why?").starts_with("Why?"));
    }

    #[test]
    fn log_prompt_and_snippet() {
        let lines: Vec<String> = (0..250).map(|i| format!("line {i}")).collect();
        let p = log_lines("/p", &lines, "");
        assert!(p.contains("50 earlier lines left out"));
        assert!(p.contains("line 249"));
        assert!(!p.contains("line 49\n"));
        assert_eq!(snippet("a\nb\nc", 1, 1), "→ 1 | a\n  2 | b");
        assert_eq!(snippet("a", 5, 1), "");
    }
}
