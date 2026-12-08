//! The settings of the guard (the `nativeGuard` setting of the store, a JSON object): thresholds, the priority
//! rules, the protected apps, the limits of each agent, what agents are told. The app edits them; the engine in the
//! terminal daemon reads them again when told to (and at start).
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SETTING: &str = "nativeGuard";

/// "longgar": warn at RAM 95% / swap 80%; pause at RAM 97% or swap 90% or memory PSI full > 20; resume below RAM 90%
/// and swap 75%.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Thresholds {
    pub warn_ram: f64,
    pub warn_swap: f64,
    pub pause_ram: f64,
    pub pause_swap: f64,
    pub pause_psi: f64,
    pub resume_ram: f64,
    pub resume_swap: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds { warn_ram: 95.0, warn_swap: 80.0, pause_ram: 97.0, pause_swap: 90.0, pause_psi: 20.0, resume_ram: 90.0, resume_swap: 75.0 }
    }
}

impl Thresholds {
    /// Values clamped to 1..100 and put in an order that works (resume < warn <= pause).
    pub fn sane(&self) -> Thresholds {
        let c = |v: f64| if v.is_finite() { v.clamp(1.0, 100.0) } else { 100.0 };
        let mut t = Thresholds {
            warn_ram: c(self.warn_ram),
            warn_swap: c(self.warn_swap),
            pause_ram: c(self.pause_ram),
            pause_swap: c(self.pause_swap),
            pause_psi: c(self.pause_psi),
            resume_ram: c(self.resume_ram),
            resume_swap: c(self.resume_swap),
        };
        t.pause_ram = t.pause_ram.max(t.warn_ram);
        t.pause_swap = t.pause_swap.max(t.warn_swap);
        t.resume_ram = t.resume_ram.min(t.pause_ram - 1.0).max(1.0);
        t.resume_swap = t.resume_swap.min(t.pause_swap - 1.0).max(1.0);
        t
    }
}

/// A rule of the automatic priority: processes whose name (or program file) matches `pattern` (`*` and `?`), and,
/// when `args` is given, whose command line holds one of its comma separated words.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    pub pattern: String,
    pub args: String,
    pub on: bool,
    /// nice 19
    pub nice: bool,
    /// ionice idle (class 3)
    pub ionice: bool,
    /// oom_score_adj 1000: the first the kernel ends when memory runs out
    pub oom: bool,
    /// may be paused when memory is critical
    pub pause: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Rule { pattern: String::new(), args: String::new(), on: true, nice: true, ionice: true, oom: true, pause: true }
    }
}

fn rule(pattern: &str, args: &str, pause: bool) -> Rule {
    Rule { pattern: pattern.into(), args: args.into(), pause, ..Rule::default() }
}

/// The builds, linkers and language servers that fill a machine.
pub fn default_rules() -> Vec<Rule> {
    let mut v: Vec<Rule> = [
        "cargo", "rustc", "build-script-build", "cc1", "cc1plus", "cc1obj", "c++", "g++", "cc", "gcc", "clang", "clang++", "collect2", "lto1", "lto-wrapper",
        "ld", "ld.lld", "ld.bfd", "ld.gold", "ld.mold", "mold", "ninja", "make", "gmake", "cmake", "go", "javac", "buildkitd",
    ]
    .iter()
    .map(|p| rule(p, "", true))
    .collect();
    v.push(rule("node", "tsc,webpack,vite build,next build,rollup,esbuild,turbo run build,nx build", true));
    v.push(rule("docker", "build,buildx", true));
    v.push(rule("bun", "build", true));
    // language servers and indexers: lower priority, but never paused (the editor waits for them)
    for p in ["rust-analyzer", "rust-analyzer-proc-macro-srv", "clangd", "gopls", "ccls", "tsserver"] {
        v.push(rule(p, "", false));
    }
    v.push(rule("node", "tsserver,typescript-language-server,pyright,vscode-eslint", false));
    v
}

/// The apps that keep the machine usable, protected from the OOM killer (through the root helper).
pub const PROTECTED: &[&str] = &[
    // Neximus and its terminal daemon
    "neximus",
    // terminals
    "kitty", "konsole", "foot", "alacritty", "wezterm-gui", "gnome-terminal-server", "kgx", "ptyxis", "xfce4-terminal", "tilix", "ghostty", "xterm",
    // compositors and desktop shells
    "Hyprland", "hyprland", "waybar", "hyprpaper", "hypridle", "hyprlock", "plasmashell", "kwin_wayland", "kwin_x11", "gnome-shell", "mutter", "sway",
    "swaybar", "river", "niri", "wayfire", "labwc", "Xwayland", "Xorg", "xfwm4", "xfce4-panel", "cinnamon", "mako", "dunst", "swaync",
    // sound
    "pipewire", "wireplumber", "pipewire-pulse",
];

/// The CLIs of the agents: never paused, never lowered.
pub const AGENT_CLIS: &[&str] = &["claude", "codex", "gemini", "agy", "opencode", "aider", "goose", "amp"];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Limits {
    /// percent of the whole machine (100 = every core); 0 = no limit
    pub cpu: u32,
    /// MB; 0 = none
    pub mem_high: u64,
    pub mem_max: u64,
    /// 1..10000; 0 = the default (100)
    pub io: u32,
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        *self == Limits::default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub enabled: bool,
    /// seconds between samples
    pub interval: f64,
    pub thresholds: Thresholds,
    pub auto_pause: bool,
    pub auto_priority: bool,
    pub rules: Vec<Rule>,
    /// lower oom_score_adj of the protected apps (needs the root helper)
    pub protect: bool,
    pub protect_value: i32,
    /// more app names to protect
    pub protect_extra: Vec<String>,
    /// agents and their shell tabs in their own systemd scope (limits below)
    pub cgroups: bool,
    pub limits: BTreeMap<String, Limits>,
    /// CARGO_BUILD_JOBS, MAKEFLAGS... for new agent sessions
    pub tell_env: bool,
    /// types a short notice into the agent's prompt (never a newline)
    pub tell_type: bool,
    pub notify: bool,
    pub retention_days: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            interval: 1.5,
            thresholds: Thresholds::default(),
            auto_pause: true,
            auto_priority: true,
            rules: default_rules(),
            protect: true,
            protect_value: -900,
            protect_extra: Vec::new(),
            cgroups: true,
            limits: BTreeMap::new(),
            tell_env: true,
            tell_type: false,
            notify: true,
            retention_days: 14,
        }
    }
}

impl Config {
    pub fn from_value(v: Option<serde_json::Value>) -> Config {
        let mut c: Config = v.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        c.interval = if c.interval.is_finite() { c.interval.clamp(1.0, 10.0) } else { 1.5 };
        c.retention_days = c.retention_days.clamp(1, 365);
        c.protect_value = c.protect_value.clamp(super::helper::MIN_VALUE, 0);
        c
    }

    pub fn load(store: &crate::store::Store) -> Config {
        Config::from_value(store.setting(SETTING))
    }

    pub fn save(&self, store: &crate::store::Store) {
        store.set_setting(SETTING, &serde_json::to_value(self).unwrap_or_default());
    }

    pub fn is_protected_name(&self, name: &str) -> bool {
        PROTECTED.contains(&name) || self.protect_extra.iter().any(|p| super::rules::glob(p.trim(), name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_partial_json() {
        let c = Config::from_value(None);
        assert_eq!(c.thresholds, Thresholds::default());
        assert!(c.rules.iter().any(|r| r.pattern == "rustc"));
        let c = Config::from_value(Some(serde_json::json!({"thresholds": {"pauseRam": 99}, "interval": 0.1, "protectValue": -1000})));
        assert_eq!(c.thresholds.pause_ram, 99.0);
        assert_eq!(c.thresholds.warn_ram, 95.0);
        assert_eq!(c.interval, 1.0);
        assert_eq!(c.protect_value, -900);
        assert!(c.enabled);
        // garbage falls back to the defaults
        assert_eq!(Config::from_value(Some(serde_json::json!("x"))), Config::default());
    }

    #[test]
    fn thresholds_sane() {
        let t = Thresholds { warn_ram: 98.0, pause_ram: 90.0, resume_ram: 99.0, ..Thresholds::default() }.sane();
        assert_eq!(t.pause_ram, 98.0);
        assert_eq!(t.resume_ram, 97.0);
        let t = Thresholds { warn_ram: f64::NAN, pause_psi: 500.0, ..Thresholds::default() }.sane();
        assert_eq!(t.warn_ram, 100.0);
        assert_eq!(t.pause_psi, 100.0);
    }
}
