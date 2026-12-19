//! The git pre-commit hook that scans the staged changes for secrets and stops the commit when it finds one. It
//! calls this app headless (`neximus --scan-secrets --staged <repo>`): the path of the app when the hook was
//! installed, then $NEXIMUS_BIN, $APPIMAGE (a commit made in a Neximus terminal), ~/.local/bin/neximus and
//! `neximus` in PATH; without any it prints a note and lets the commit through.
//!
//! A hook that was there before (husky, pre-commit, one written by hand) is not overwritten: it is kept as
//! `pre-commit.neximus-chained` and run after the scan; removing ours puts it back.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::{Path, PathBuf};
use crate::os::process::Command;

pub const MARK: &str = "# neximus-secret-scan";
pub const CHAINED: &str = "pre-commit.neximus-chained";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// not a git repository (the message of git)
    NoRepo(String),
    None,
    /// ours; `chained`: a former hook runs after it
    Ours { chained: bool },
    /// another program's hook
    Foreign,
}

/// The pre-commit hook file of a repository (core.hooksPath is followed).
pub fn hook_path(repo: &Path) -> Result<PathBuf, String> {
    let o = Command::new("git").envs(crate::agents::git_trust_env()).args(["rev-parse", "--git-path", "hooks/pre-commit"]).current_dir(repo).output().map_err(|e| format!("git: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
    Ok(if p.is_absolute() { p } else { repo.join(p) })
}

pub fn state(repo: &Path) -> State {
    let path = match hook_path(repo) {
        Ok(p) => p,
        Err(e) => return State::NoRepo(e),
    };
    match crate::os::fs::read_to_string(&path) {
        Ok(t) if t.contains(MARK) => State::Ours { chained: path.with_file_name(CHAINED).nx_exists() },
        Ok(_) => State::Foreign,
        Err(_) if path.nx_exists() => State::Foreign,
        Err(_) => State::None,
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The hook script; `exe` is the path of this app when it is installed.
pub fn script(exe: &str) -> String {
    format!(
        r#"#!/bin/sh
{MARK}: installed by Neximus Agent Coder (Quality > Secrets), which can remove it.
# Scans the staged changes for keys, tokens and passwords and stops the commit when it finds one.
# Not a secret? Add its fp:... line to .neximus-secrets-ignore, or write neximus:allow on that line.
# Once only: git commit --no-verify
nx=""
for c in "$NEXIMUS_BIN" {exe} "$APPIMAGE" "$HOME/.local/bin/neximus" "$(command -v neximus 2>/dev/null)"; do
    if [ -n "$c" ] && [ -x "$c" ]; then nx="$c"; break; fi
done
if [ -n "$nx" ]; then
    "$nx" --scan-secrets --staged "$(git rev-parse --show-toplevel)" || exit 1
else
    echo "neximus: the secret scan was skipped: Neximus was not found (install it as ~/.local/bin/neximus or set NEXIMUS_BIN)" >&2
fi
chained="$(dirname "$0")/{CHAINED}"
if [ -x "$chained" ]; then
    exec "$chained" "$@"
fi
exit 0
"#,
        exe = sh_quote(exe)
    )
}

/// The path of this app for the hook: the AppImage when it runs as one, else its executable.
pub fn app_path() -> String {
    if let Ok(a) = std::env::var("APPIMAGE") {
        if !a.is_empty() {
            return a;
        }
    }
    crate::os::exe().to_string_lossy().into_owned()
}

fn make_exec(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    crate::os::fs::set_permissions(p, crate::os::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

/// Installs (or refreshes) the hook. A foreign hook is kept and chained only when `chain` is true; otherwise
/// Err("foreign") so that the caller asks first.
pub fn install(repo: &Path, exe: &str, chain: bool) -> Result<(), String> {
    let path = hook_path(repo)?;
    let st = state(repo);
    if let Some(dir) = path.parent() {
        crate::os::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if st == State::Foreign {
        if !chain {
            return Err("foreign".into());
        }
        let chained = path.with_file_name(CHAINED);
        if chained.nx_exists() {
            return Err(format!("{} already exists: move it away first", chained.display()));
        }
        crate::os::fs::rename(&path, &chained).map_err(|e| format!("keeping the former hook: {e}"))?;
        let _ = make_exec(&chained);
    }
    crate::os::fs::write(&path, script(exe)).map_err(|e| format!("{}: {e}", path.display()))?;
    make_exec(&path)
}

/// Removes our hook and puts back the hook it chained. A foreign hook is left alone (Err).
pub fn remove(repo: &Path) -> Result<(), String> {
    let path = hook_path(repo)?;
    match state(repo) {
        State::Ours { chained } => {
            crate::os::fs::remove_file(&path).map_err(|e| e.to_string())?;
            if chained {
                crate::os::fs::rename(path.with_file_name(CHAINED), &path).map_err(|e| format!("putting back the former hook: {e}"))?;
            }
            Ok(())
        }
        State::Foreign => Err("The pre-commit hook is not the one of Neximus: it was left as it is.".into()),
        State::None => Ok(()),
        State::NoRepo(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nxq-hook-{name}-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&d);
        crate::os::fs::create_dir_all(&d).unwrap();
        git(&d, &["init", "-q", "-b", "main"]);
        d
    }

    fn git(d: &Path, args: &[&str]) -> crate::os::process::Output {
        Command::new("git").envs(crate::agents::git_trust_env())
            .args(args)
            .current_dir(d)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env_remove("APPIMAGE")
            // (in a terminal of Neximus NEXIMUS_BIN is the real app, which the hook would prefer to the test's fake)
            .env_remove("NEXIMUS_BIN")
            .output()
            .unwrap()
    }

    #[test]
    fn install_chain_remove() {
        let d = repo("chain");
        assert_eq!(state(&d), State::None);
        let hooks = d.join(".git/hooks");
        // a hook of another program
        crate::os::fs::write(hooks.join("pre-commit"), "#!/bin/sh\necho chained >> \"$(git rev-parse --show-toplevel)/chained.log\"\n").unwrap();
        make_exec(&hooks.join("pre-commit")).unwrap();
        assert_eq!(state(&d), State::Foreign);
        assert_eq!(install(&d, "/bin/false", false), Err("foreign".into()));
        assert_eq!(state(&d), State::Foreign);
        // a fake app: rejects when the staged changes hold "SECRET"
        let fake = d.join("fake-neximus.sh");
        crate::os::fs::write(&fake, "#!/bin/sh\n[ \"$1\" = --scan-secrets ] && [ \"$2\" = --staged ] || exit 3\nif git diff --cached | grep -q SECRET; then echo found >&2; exit 1; fi\nexit 0\n").unwrap();
        make_exec(&fake).unwrap();
        install(&d, &fake.to_string_lossy(), true).unwrap();
        assert_eq!(state(&d), State::Ours { chained: true });
        // a clean commit: the scan passes, the former hook runs
        crate::os::fs::write(d.join("a.txt"), "hello\n").unwrap();
        git(&d, &["add", "a.txt"]);
        let o = git(&d, &["commit", "-q", "-m", "clean"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(d.join("chained.log").nx_exists());
        // a commit with a secret is stopped
        crate::os::fs::write(d.join("b.txt"), "SECRET\n").unwrap();
        git(&d, &["add", "b.txt"]);
        let o = git(&d, &["commit", "-q", "-m", "secret"]);
        assert!(!o.status.success());
        assert!(String::from_utf8_lossy(&o.stderr).contains("found"));
        // installing again refreshes ours, the chained hook stays
        install(&d, &fake.to_string_lossy(), false).unwrap();
        assert_eq!(state(&d), State::Ours { chained: true });
        // removing puts the former hook back
        remove(&d).unwrap();
        assert_eq!(state(&d), State::Foreign);
        assert!(crate::os::fs::read_to_string(hooks.join("pre-commit")).unwrap().contains("chained.log"));
        assert!(!hooks.join(CHAINED).nx_exists());
        assert!(remove(&d).is_err());
        crate::os::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn plain_install_and_missing_app() {
        let d = repo("plain");
        install(&d, "/nonexistent/neximus", false).unwrap();
        assert_eq!(state(&d), State::Ours { chained: false });
        let text = crate::os::fs::read_to_string(hook_path(&d).unwrap()).unwrap();
        assert!(text.starts_with("#!/bin/sh") && text.contains("'/nonexistent/neximus'"));
        // no app found: the commit goes through with a note (HOME without a neximus, PATH without one)
        crate::os::fs::write(d.join("a.txt"), "x\n").unwrap();
        git(&d, &["add", "a.txt"]);
        let o = Command::new("git").envs(crate::agents::git_trust_env())
            .args(["commit", "-q", "-m", "x"])
            .current_dir(&d)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("HOME", &d)
            .env("PATH", "/usr/bin:/bin")
            .env_remove("APPIMAGE")
            .env_remove("NEXIMUS_BIN")
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains("was skipped"));
        remove(&d).unwrap();
        assert_eq!(state(&d), State::None);
        // core.hooksPath is followed
        git(&d, &["config", "core.hooksPath", ".githooks"]);
        install(&d, "/x", false).unwrap();
        assert!(d.join(".githooks/pre-commit").nx_exists());
        crate::os::fs::remove_dir_all(&d).unwrap();
        assert!(matches!(state(Path::new("/")), State::NoRepo(_)));
    }
}
