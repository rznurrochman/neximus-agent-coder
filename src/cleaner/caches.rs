//! The global caches of package managers and build tools: never under a project root, opt-in, each rebuilt by its
//! tool when needed. Their places follow the tools' own environment variables. Kept on purpose: Cargo's registry
//! index (small, and every build would fetch it again first), Go's module cache (read-only files, `go clean
//! -modcache` is its own way), the toolchains themselves.
use super::platform::{self, Proc};
use super::{Item, Section};
use std::path::{Path, PathBuf};

/// A global cache: its key, name, folder, what runs it (a running one makes the cache busy) and a word on it.
#[derive(Clone, Debug, PartialEq)]
pub struct Cache {
    pub key: &'static str,
    pub label: &'static str,
    pub path: PathBuf,
    pub tools: &'static [&'static str],
    pub note: &'static str,
}

/// Every cache this machine may have, where its tool keeps it (`env` reads a variable; `home` is the home folder).
pub fn locations(env: &dyn Fn(&str) -> Option<String>, home: &Path) -> Vec<Cache> {
    let var = |k: &str| env(k).filter(|v| !v.trim().is_empty()).map(PathBuf::from);
    let cache_home = var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
    let data_home = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let cargo = var("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
    let gradle = var("GRADLE_USER_HOME").unwrap_or_else(|| home.join(".gradle"));
    let auto = "rebuilt automatically when needed";
    let mut v = vec![
        Cache { key: "cargo-cache", label: "Cargo downloads", path: cargo.join("registry/cache"), tools: &["cargo", "rustc"], note: "the .crate files; downloaded again when needed (the index is kept)" },
        Cache { key: "cargo-src", label: "Cargo sources", path: cargo.join("registry/src"), tools: &["cargo", "rustc"], note: "unpacked crates; unpacked again when needed" },
        Cache { key: "npm", label: "npm cache", path: var("npm_config_cache").unwrap_or_else(|| home.join(".npm")).join("_cacache"), tools: &["npm", "npx"], note: auto },
        Cache { key: "pnpm", label: "pnpm store", path: var("PNPM_STORE_DIR").unwrap_or_else(|| data_home.join("pnpm/store")), tools: &["pnpm"], note: "installed projects keep working (hard links); downloaded again when needed" },
        Cache { key: "yarn", label: "Yarn cache", path: var("YARN_CACHE_FOLDER").unwrap_or_else(|| cache_home.join("yarn")), tools: &["yarn"], note: auto },
        Cache { key: "yarn-berry", label: "Yarn (Berry) cache", path: home.join(".yarn/berry/cache"), tools: &["yarn"], note: auto },
        Cache { key: "pip", label: "pip cache", path: var("PIP_CACHE_DIR").unwrap_or_else(|| cache_home.join("pip")), tools: &["pip", "pip3"], note: auto },
        Cache { key: "uv", label: "uv cache", path: var("UV_CACHE_DIR").unwrap_or_else(|| cache_home.join("uv")), tools: &["uv", "uvx"], note: "venvs keep working (hard links); downloaded again when needed" },
        Cache { key: "gradle", label: "Gradle caches", path: gradle.join("caches"), tools: &["gradle", "gradlew"], note: "stop Gradle daemons first (gradle --stop); rebuilt automatically when needed" },
        Cache { key: "go-build", label: "Go build cache", path: var("GOCACHE").unwrap_or_else(|| cache_home.join("go-build")), tools: &["go"], note: auto },
    ];
    // (pnpm's old default)
    if !v.iter().any(|c| c.path == home.join(".pnpm-store")) {
        v.push(Cache { key: "pnpm-home", label: "pnpm store (~/.pnpm-store)", path: home.join(".pnpm-store"), tools: &["pnpm"], note: "installed projects keep working (hard links); downloaded again when needed" });
    }
    v
}

/// The caches of this user.
pub fn here() -> Vec<Cache> {
    locations(&|k| std::env::var(k).ok(), &crate::store::home())
}

/// The caches that exist (real folders, not symlinks) as items; a cache whose tool runs now is skipped.
pub fn scan(list: &[Cache], procs: &[Proc]) -> (Vec<Item>, Vec<super::Skipped>) {
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    for c in list {
        let real_dir = std::fs::symlink_metadata(&c.path).map(|m| m.file_type().is_dir()).unwrap_or(false);
        if !real_dir {
            continue;
        }
        let running = platform::running_named(procs, c.tools);
        if !running.is_empty() {
            skipped.push(super::Skipped::new(&c.path, "cache in use by a running process", &running.join(", ")));
            continue;
        }
        items.push(Item {
            id: format!("c:{}", c.key),
            section: Some(Section::Cache),
            kind: c.key.into(),
            path: c.path.to_string_lossy().into_owned(),
            label: c.label.into(),
            note: c.note.into(),
            ..Default::default()
        });
    }
    (items, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaner_cache_locations_follow_the_environment() {
        let home = Path::new("/h");
        let none = |_: &str| None;
        let l = locations(&none, home);
        let at = |k: &str, l: &[Cache]| l.iter().find(|c| c.key == k).unwrap().path.to_string_lossy().into_owned();
        assert_eq!(at("cargo-cache", &l), "/h/.cargo/registry/cache");
        assert_eq!(at("cargo-src", &l), "/h/.cargo/registry/src");
        assert!(!l.iter().any(|c| c.path.ends_with("registry/index")), "the index is kept");
        assert_eq!(at("npm", &l), "/h/.npm/_cacache");
        assert_eq!(at("pnpm", &l), "/h/.local/share/pnpm/store");
        assert_eq!(at("yarn", &l), "/h/.cache/yarn");
        assert_eq!(at("pip", &l), "/h/.cache/pip");
        assert_eq!(at("uv", &l), "/h/.cache/uv");
        assert_eq!(at("gradle", &l), "/h/.gradle/caches");
        assert_eq!(at("go-build", &l), "/h/.cache/go-build");
        let env = |k: &str| match k {
            "CARGO_HOME" => Some("/c".to_string()),
            "XDG_CACHE_HOME" => Some("/xc".to_string()),
            "GOCACHE" => Some("/g".to_string()),
            "UV_CACHE_DIR" => Some(String::new()),
            _ => None,
        };
        let l = locations(&env, home);
        assert_eq!(at("cargo-src", &l), "/c/registry/src");
        assert_eq!(at("pip", &l), "/xc/pip");
        assert_eq!(at("go-build", &l), "/g");
        assert_eq!(at("uv", &l), "/xc/uv", "an empty variable is not a place");
    }

    #[test]
    fn cleaner_cache_scan_skips_missing_links_and_busy() {
        let d = std::env::temp_dir().join(format!("nx-clean-caches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".cache/pip/http")).unwrap();
        std::fs::create_dir_all(d.join(".cargo/registry/src/x")).unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        std::fs::create_dir_all(d.join(".cache")).unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), d.join(".cache/go-build")).unwrap();
        let none = |_: &str| None;
        let l = locations(&none, &d);
        let procs = vec![Proc { pid: 9, name: "cargo".into(), cwd: None }];
        let (items, skipped) = scan(&l, &procs);
        assert_eq!(items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["c:pip"]);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].detail.contains("cargo (pid 9)"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
