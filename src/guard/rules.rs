//! Which processes the priority rules name: a glob on the process name (the 15 letters of /proc/<pid>/comm) or on
//! the file name of its program (argv[0], for longer names), and words of the command line.
use super::config::Rule;

/// `*` (any run of characters) and `?` (one character); everything else is literal. An empty pattern matches nothing.
pub fn glob(pattern: &str, text: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// The file name of argv[0] (`/usr/lib/gcc/x86_64-pc-linux-gnu/14/cc1plus` → `cc1plus`).
pub fn program_name(argv: &[String]) -> String {
    argv.first().map(|a| a.rsplit('/').next().unwrap_or(a).to_string()).unwrap_or_default()
}

fn matches(rule: &Rule, comm: &str, argv: &[String]) -> bool {
    if !rule.on {
        return false;
    }
    let pattern = rule.pattern.trim();
    let prog = program_name(argv);
    // a name of 15 letters or more is cut in comm: the program file has it whole
    let named = glob(pattern, comm) || (!prog.is_empty() && glob(pattern, &prog));
    if !named {
        return false;
    }
    let words: Vec<&str> = rule.args.split(',').map(str::trim).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return true;
    }
    // the arguments after the program
    let line = argv.iter().skip(1).cloned().collect::<Vec<_>>().join(" ");
    words.iter().any(|w| line.contains(w))
}

/// The first rule that names this process.
pub fn find(rules: &[Rule], comm: &str, argv: &[String]) -> Option<usize> {
    rules.iter().position(|r| matches(r, comm, argv))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::config::default_rules;

    fn argv(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn globs() {
        assert!(glob("rustc", "rustc"));
        assert!(!glob("rustc", "rustcx"));
        assert!(glob("ld.*", "ld.lld"));
        assert!(glob("*cc1*", "cc1plus"));
        assert!(glob("c?", "cc"));
        assert!(!glob("c?", "c"));
        assert!(glob("*", "anything"));
        assert!(!glob("", "x"));
        assert!(glob("a*b*c", "aXXbYYc"));
        assert!(!glob("a*b*c", "aXXbYY"));
        // dots and plus signs are literal
        assert!(glob("c++", "c++"));
        assert!(!glob("ld.lld", "ldXlld"));
    }

    #[test]
    fn default_rules_match() {
        let r = default_rules();
        let name = |i: Option<usize>| i.map(|i| r[i].pattern.clone());
        assert_eq!(name(find(&r, "rustc", &argv("/home/u/.rustup/toolchains/x/bin/rustc --crate-name foo"))), Some("rustc".into()));
        assert_eq!(name(find(&r, "cc1plus", &argv("/usr/lib/gcc/x86_64-pc-linux-gnu/14/cc1plus -quiet"))), Some("cc1plus".into()));
        // comm is cut to 15 letters; argv[0] is whole
        assert_eq!(name(find(&r, "build-script-bu", &argv("/t/debug/build/x-1/build-script-build"))), Some("build-script-build".into()));
        assert_eq!(name(find(&r, "ld.lld", &argv("ld.lld -o x"))), Some("ld.lld".into()));
        // node only for builds and language servers
        let tsc = find(&r, "node", &argv("node /p/node_modules/.bin/tsc -b")).unwrap();
        assert!(r[tsc].pause);
        let vite = find(&r, "node", &argv("node /p/node_modules/.bin/vite build"));
        assert!(vite.is_some());
        assert_eq!(find(&r, "node", &argv("node /p/node_modules/.bin/vite")), None, "vite dev server is not a build");
        let ts = find(&r, "node", &argv("node /x/tsserver.js --serverMode")).unwrap();
        assert!(!r[ts].pause, "language servers are never paused");
        assert_eq!(find(&r, "claude", &argv("claude --continue")), None);
        assert_eq!(find(&r, "node", &argv("node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js")), None);
        assert_eq!(find(&r, "bash", &argv("bash -l -i")), None);
        assert_eq!(name(find(&r, "docker", &argv("docker build -t x ."))), Some("docker".into()));
        assert_eq!(find(&r, "docker", &argv("docker ps")), None);
        let ra = find(&r, "rust-analyzer", &argv("/home/u/.cargo/bin/rust-analyzer")).unwrap();
        assert!(!r[ra].pause);
    }

    #[test]
    fn off_rules_and_custom() {
        let mut r = vec![Rule { pattern: "python*".into(), args: "train.py, -m pytest".into(), ..Rule::default() }];
        assert!(find(&r, "python3", &argv("python3 train.py")).is_some());
        assert!(find(&r, "python3.12", &argv("python3.12 -m pytest -x")).is_some());
        assert!(find(&r, "python3", &argv("python3 manage.py")).is_none());
        r[0].on = false;
        assert!(find(&r, "python3", &argv("python3 train.py")).is_none());
    }
}
