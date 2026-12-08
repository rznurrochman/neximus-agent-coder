//! The tasks of a project (test, build, run...) found in its files: package.json scripts, Cargo, Makefile targets,
//! justfile recipes, composer scripts, deno tasks, pytest, go, Gradle, Maven and docker compose.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    /// shown on the button and kept in the history ("test", "build", "make lint")
    pub name: String,
    /// the shell line that runs it
    pub command: String,
    /// where it was found ("npm", "Cargo", "Makefile"...)
    pub source: String,
}

fn task(name: &str, command: &str, source: &str) -> Task {
    Task { name: name.to_string(), command: command.to_string(), source: source.to_string() }
}

/// The package manager of a JavaScript project, from its lockfile.
pub fn js_runner(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").nx_exists() {
        "pnpm"
    } else if dir.join("yarn.lock").nx_exists() {
        "yarn"
    } else if dir.join("bun.lockb").nx_exists() || dir.join("bun.lock").nx_exists() {
        "bun"
    } else {
        "npm"
    }
}

/// The keys of the object `field` of a JSON document, in the order of the file (serde_json sorts them).
pub fn json_object_keys(text: &str, field: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return Vec::new() };
    let Some(obj) = v.get(field).and_then(|s| s.as_object()) else { return Vec::new() };
    // where the object starts in the text, then where each key appears after it
    let start = text.find(&format!("\"{field}\"")).unwrap_or(0);
    let mut keys: Vec<(usize, String)> = obj
        .keys()
        .map(|k| {
            let quoted = serde_json::to_string(k).unwrap_or_default();
            // the first `"key"` followed by a colon: a key, not the same text inside a value
            let pos = text[start..]
                .match_indices(quoted.as_str())
                .map(|(p, _)| p + start)
                .find(|p| text[p + quoted.len()..].trim_start().starts_with(':'))
                .unwrap_or(usize::MAX);
            (pos, k.clone())
        })
        .collect();
    keys.sort();
    keys.into_iter().map(|k| k.1).collect()
}

pub fn package_scripts(text: &str, runner: &str) -> Vec<Task> {
    json_object_keys(text, "scripts").into_iter().map(|k| task(&k, &format!("{runner} run {}", sh_word(&k)), runner)).collect()
}

/// The targets of a Makefile that can be asked for: no special (.PHONY), pattern (%) or variable lines.
pub fn make_targets(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with('\t') || line.starts_with(' ') || line.starts_with('#') {
            continue;
        }
        let Some(colon) = line.find(':') else { continue };
        let after = &line[colon + 1..];
        if after.starts_with('=') || after.starts_with(":=") {
            continue; // VAR := x, VAR ::= x
        }
        let head = &line[..colon];
        if head.contains('=') || head.contains('$') || head.contains('%') {
            continue;
        }
        for name in head.split_whitespace() {
            if name.starts_with('.') || name.is_empty() {
                continue;
            }
            if name.chars().all(|c| c.is_ascii_alphanumeric() || "_-./+".contains(c)) && !out.iter().any(|o| o == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// The recipes of a justfile (`name args: deps`), without the private ones (`_name`).
pub fn just_recipes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with([' ', '\t', '#', '[']) {
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or("");
        if ["set", "alias", "export", "import", "mod"].contains(&first) && !line.trim_end().ends_with(':') && !first.ends_with(':') {
            continue;
        }
        let Some(colon) = line.find(':') else { continue };
        if line[colon + 1..].starts_with('=') {
            continue; // name := value
        }
        let head = line[..colon].trim();
        let name = head.split_whitespace().next().unwrap_or("").trim_start_matches('@');
        if name.is_empty() || name.starts_with('_') || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            continue;
        }
        if !out.iter().any(|o| o == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// A word for a shell line: quoted when it holds anything but letters, digits and -_.:/@+=
pub fn sh_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/@+=,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn read(dir: &Path, name: &str) -> Option<String> {
    crate::os::fs::read_to_string(dir.join(name)).ok()
}

/// Every task found in `folder`, grouped by source in a stable order.
pub fn detect(folder: &str) -> Vec<Task> {
    let dir = Path::new(folder);
    let mut out = Vec::new();
    if let Some(text) = read(dir, "package.json") {
        let runner = js_runner(dir);
        out.push(task("install", &format!("{runner} install"), runner));
        out.extend(package_scripts(&text, runner));
    }
    for name in ["deno.json", "deno.jsonc"] {
        if let Some(text) = read(dir, name) {
            out.extend(json_object_keys(&text, "tasks").into_iter().map(|k| task(&k, &format!("deno task {}", sh_word(&k)), "deno")));
        }
    }
    if dir.join("Cargo.toml").nx_exists() {
        for (n, c) in [("build", "cargo build"), ("test", "cargo test"), ("run", "cargo run"), ("clippy", "cargo clippy")] {
            out.push(task(n, c, "Cargo"));
        }
    }
    if let Some(text) = ["GNUmakefile", "makefile", "Makefile"].iter().find_map(|n| read(dir, n)) {
        out.extend(make_targets(&text).into_iter().map(|t| task(&format!("make {t}"), &format!("make {}", sh_word(&t)), "Makefile")));
    }
    if let Some(text) = ["justfile", "Justfile", ".justfile"].iter().find_map(|n| read(dir, n)) {
        out.extend(just_recipes(&text).into_iter().map(|r| task(&format!("just {r}"), &format!("just {}", sh_word(&r)), "just")));
    }
    if let Some(text) = read(dir, "composer.json") {
        out.push(task("composer install", "composer install", "composer"));
        out.extend(json_object_keys(&text, "scripts").into_iter().map(|k| task(&format!("composer {k}"), &format!("composer run-script {}", sh_word(&k)), "composer")));
    }
    let pyproject = read(dir, "pyproject.toml").unwrap_or_default();
    let pytest = pyproject.contains("[tool.pytest") || pyproject.contains("pytest")
        || ["pytest.ini", "conftest.py", "tox.ini"].iter().any(|f| dir.join(f).nx_exists())
        || dir.join("tests").nx_is_dir() && (dir.join("pyproject.toml").nx_exists() || dir.join("setup.py").nx_exists() || dir.join("requirements.txt").nx_exists());
    if pytest {
        let prefix = if dir.join("uv.lock").nx_exists() { "uv run " } else if dir.join("poetry.lock").nx_exists() { "poetry run " } else if dir.join("pdm.lock").nx_exists() { "pdm run " } else { "python -m " };
        out.push(task("pytest", &format!("{prefix}pytest"), "Python"));
    }
    if dir.join("go.mod").nx_exists() {
        for (n, c) in [("go build", "go build ./..."), ("go test", "go test ./..."), ("go vet", "go vet ./...")] {
            out.push(task(n, c, "Go"));
        }
    }
    if dir.join("gradlew").nx_exists() {
        for (n, c) in [("gradle build", "./gradlew build"), ("gradle test", "./gradlew test")] {
            out.push(task(n, c, "Gradle"));
        }
    } else if dir.join("pom.xml").nx_exists() {
        for (n, c) in [("mvn package", "mvn package"), ("mvn test", "mvn test")] {
            out.push(task(n, c, "Maven"));
        }
    }
    if ["compose.yaml", "compose.yml", "docker-compose.yml", "docker-compose.yaml"].iter().any(|f| dir.join(f).nx_exists()) {
        for (n, c) in [("compose up", "docker compose up"), ("compose up -d", "docker compose up -d"), ("compose build", "docker compose build"), ("compose down", "docker compose down")] {
            out.push(task(n, c, "compose"));
        }
    }
    out
}

pub fn duration(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_json_scripts_in_file_order() {
        let text = r#"{
  "name": "web",
  "scripts": { "dev": "vite", "build": "vite build", "test:unit": "vitest", "a b": "echo" },
  "dependencies": { "dev": "1" }
}"#;
        let t = package_scripts(text, "pnpm");
        let names: Vec<&str> = t.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["dev", "build", "test:unit", "a b"]);
        assert_eq!(t[2].command, "pnpm run test:unit");
        assert_eq!(t[3].command, "pnpm run 'a b'");
        let tricky = r#"{"scripts": {"build": "echo \"dev\"", "dev": "vite"}}"#;
        assert_eq!(package_scripts(tricky, "npm").iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["build", "dev"]);
        assert!(package_scripts("{\"name\":1}", "npm").is_empty());
        assert!(package_scripts("not json", "npm").is_empty());
    }

    #[test]
    fn makefile_targets() {
        let text = "CC := gcc\nVERSION = 1\n.PHONY: all test\nall: build\n\ntest lint: all\n\t$(CC) -o x\n%.o: %.c\n$(OUT): x\n# note: no\nbuild:\n\techo\nall: again\nsrc/x.o: y\n";
        assert_eq!(make_targets(text), ["all", "test", "lint", "build", "src/x.o"]);
    }

    #[test]
    fn justfile_recipes() {
        let text = "set shell := [\"bash\", \"-c\"]\nversion := \"1\"\nalias b := build\n\n# build it\nbuild:\n    cargo build\n\n@test filter='': build\n    cargo test {{filter}}\n_private:\n    echo\n[group('x')]\nserve port=\"8000\":\n    python -m http.server {{port}}\n";
        assert_eq!(just_recipes(text), ["build", "test", "serve"]);
    }

    #[test]
    fn detects_a_project() {
        let dir = std::env::temp_dir().join(format!("nx-tasks-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        crate::os::fs::write(dir.join("package.json"), r#"{"scripts":{"test":"node t.js"}}"#).unwrap();
        crate::os::fs::write(dir.join("yarn.lock"), "").unwrap();
        crate::os::fs::write(dir.join("Cargo.toml"), "[package]").unwrap();
        let t = detect(&dir.to_string_lossy());
        assert!(t.iter().any(|t| t.command == "yarn run test"));
        assert!(t.iter().any(|t| t.command == "cargo clippy"));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
