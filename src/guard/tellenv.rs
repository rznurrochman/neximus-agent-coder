//! Telling the agents: new sessions get variables that size builds to the machine (fewer jobs while memory is
//! short), and, when chosen, a one-line notice typed into the agent's prompt without ever pressing Enter.

/// How many parallel jobs a build may use: a core is kept free for the desktop, and each job is given about 1.5 GB
/// of the memory that is free now; half of that when memory is short, one when it is critical.
pub fn jobs(cores: usize, available_bytes: u64, level: super::levels::Level) -> usize {
    let by_cores = cores.saturating_sub(1).max(1);
    let by_mem = ((available_bytes as f64) / (1.5 * 1024.0 * 1024.0 * 1024.0)).floor() as usize;
    let n = by_cores.min(by_mem.max(1));
    match level {
        super::levels::Level::Ok => n,
        super::levels::Level::Warn => (n / 2).max(1),
        super::levels::Level::Critical => 1,
    }
}

/// The heap node may grow to: a quarter of the free memory, between 1 and 8 GB.
pub fn node_heap_mb(available_bytes: u64) -> u64 {
    (available_bytes / 4 / (1024 * 1024)).clamp(1024, 8192)
}

/// The variables for a new agent session. `node_options`: what NODE_OPTIONS already holds.
pub fn vars(jobs: usize, heap_mb: u64, node_options: Option<&str>) -> Vec<(String, String)> {
    let mut node = node_options.unwrap_or("").split_whitespace().filter(|o| !o.starts_with("--max-old-space-size")).collect::<Vec<_>>().join(" ");
    if !node.is_empty() {
        node.push(' ');
    }
    node.push_str(&format!("--max-old-space-size={heap_mb}"));
    vec![
        ("CARGO_BUILD_JOBS".into(), jobs.to_string()),
        ("MAKEFLAGS".into(), format!("-j{jobs}")),
        ("CMAKE_BUILD_PARALLEL_LEVEL".into(), jobs.to_string()),
        // ninja reads no variable of its own; CMake's build tool line and meson pass this on
        ("NINJA_JOBS".into(), jobs.to_string()),
        ("GOFLAGS".into(), format!("-p={jobs}")),
        ("NODE_OPTIONS".into(), node),
        ("NEXIMUS_GUARD_JOBS".into(), jobs.to_string()),
    ]
}

/// A notice that can be typed into a prompt: one line of printable text, no control character of any kind (no
/// Enter, no Escape, no terminal sequence), at most `max` characters.
pub fn safe_notice(text: &str, max: usize) -> String {
    let clean: String = text.chars().map(|c| if c.is_control() || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c }).collect();
    let squeezed = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    squeezed.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::levels::Level;

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn job_counts() {
        assert_eq!(jobs(14, 9 * GB, Level::Ok), 6);
        assert_eq!(jobs(14, 40 * GB, Level::Ok), 13);
        assert_eq!(jobs(14, 9 * GB, Level::Warn), 3);
        assert_eq!(jobs(14, 9 * GB, Level::Critical), 1);
        assert_eq!(jobs(1, 0, Level::Ok), 1);
        assert_eq!(jobs(4, GB / 2, Level::Warn), 1);
    }

    #[test]
    fn variables() {
        let v = vars(3, 2048, Some("--enable-source-maps --max-old-space-size=99"));
        let get = |k: &str| v.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone()).unwrap();
        assert_eq!(get("CARGO_BUILD_JOBS"), "3");
        assert_eq!(get("MAKEFLAGS"), "-j3");
        assert_eq!(get("NODE_OPTIONS"), "--enable-source-maps --max-old-space-size=2048");
        assert_eq!(vars(1, 1024, None).iter().find(|(k, _)| k == "NODE_OPTIONS").unwrap().1, "--max-old-space-size=1024");
        assert_eq!(node_heap_mb(64 * GB), 8192);
        assert_eq!(node_heap_mb(GB), 1024);
        assert_eq!(node_heap_mb(8 * GB), 2048);
    }

    #[test]
    fn notices_never_submit() {
        let s = safe_notice("[Neximus Guard] RAM 97%\r\npaused cargo\n\x1b[31m\x1b]0;x\x07 \u{85}ok\u{2028}", 200);
        assert!(!s.chars().any(|c| c.is_control()), "{s:?}");
        assert!(!s.contains('\n') && !s.contains('\r') && !s.contains('\x1b'));
        assert_eq!(s, "[Neximus Guard] RAM 97% paused cargo [31m ]0;x ok");
        assert_eq!(safe_notice("abcdef", 3), "abc");
    }
}
