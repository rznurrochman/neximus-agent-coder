//! The global hotkey of the command palette, bound in the desktop (Settings > Global hotkey). Wayland gives apps no
//! global shortcuts of their own, so the desktop runs `neximus --palette` on a key (src/instance.rs hands the request
//! to the running Neximus). This writes that binding where it can be done safely:
//! - niri: a file neximus.kdl beside config.kdl and an `include "neximus.kdl"` line (niri 25.11+; one `binds` node per
//!   file), or one line in the `binds { }` of config.kdl on an older niri; checked with `niri validate` on a copy;
//! - Hyprland: a `bind = ...` line at the end of hyprland.conf, then `hyprctl reload`;
//! - Sway: a `bindsym ...` line at the end of its config, then `swaymsg reload`;
//! - GNOME: a custom keybinding of org.gnome.settings-daemon.plugins.media-keys (gsettings).
//!
//! The first free key of a short list is used (compositors take a key bound twice without a word); a config file is
//! backed up beside itself (`.bak-neximus-<time>`) before it changes. scripts/install.sh does the niri part on its own
//! (it runs without the app).
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Desktop {
    Niri,
    Hyprland,
    Sway,
    Gnome,
    Kde,
    Other,
}

impl Desktop {
    pub fn name(self) -> &'static str {
        match self {
            Desktop::Niri => "niri",
            Desktop::Hyprland => "Hyprland",
            Desktop::Sway => "Sway",
            Desktop::Gnome => "GNOME",
            Desktop::Kde => "KDE Plasma",
            Desktop::Other => "this desktop",
        }
    }
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

/// The desktop of this session.
pub fn desktop() -> Desktop {
    let cur = env("XDG_CURRENT_DESKTOP").to_lowercase();
    if crate::os::niri::running() || cur.contains("niri") {
        Desktop::Niri
    } else if !env("HYPRLAND_INSTANCE_SIGNATURE").is_empty() || cur.contains("hyprland") {
        Desktop::Hyprland
    } else if !env("SWAYSOCK").is_empty() || cur.contains("sway") {
        Desktop::Sway
    } else if cur.contains("gnome") {
        Desktop::Gnome
    } else if cur.contains("kde") {
        Desktop::Kde
    } else {
        Desktop::Other
    }
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".config"))
}

/// The command the key runs: the installed `neximus` link, else the AppImage or the program that runs now.
pub fn exe() -> String {
    let link = crate::store::home().join(".local/bin/neximus");
    if link.exists() {
        return link.to_string_lossy().into_owned();
    }
    if let Some(a) = std::env::var_os("APPIMAGE").filter(|a| !a.is_empty()) {
        return a.to_string_lossy().into_owned();
    }
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "neximus".into())
}

/// Every file of a config folder (niri's includes, Hyprland's `source =` files...), text only.
fn texts(dir: &Path) -> Vec<(PathBuf, String)> {
    // (followed links: a desktop shell often links its part of the config, ~/.config/niri/shell -> /usr/share/...)
    walkdir::WalkDir::new(dir)
        .follow_links(true)
        .max_depth(4)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| crate::os::fs::read_to_string(e.path()).ok().map(|t| (e.path().to_path_buf(), t)))
        .collect()
}

fn mentions_palette(t: &str) -> bool {
    t.lines().any(|l| l.contains("neximus") && l.contains("--palette") && !l.trim_start().starts_with(['#', '/']))
}

/// The key bound now, if the desktop runs `neximus --palette` on one ("" when the binding is there but its key is
/// not known).
pub fn bound(d: Desktop) -> Option<String> {
    match d {
        Desktop::Niri => {
            let dir = crate::os::niri::config_dir();
            texts(&dir).into_iter().find_map(|(_, t)| {
                t.lines().find(|l| l.contains("neximus") && l.contains("--palette") && !l.trim_start().starts_with("//")).map(|l| l.split_whitespace().next().unwrap_or("").to_string())
            })
        }
        Desktop::Hyprland => texts(&config_home().join("hypr")).into_iter().find_map(|(_, t)| {
            t.lines().find(|l| l.contains("neximus") && l.contains("--palette") && !l.trim_start().starts_with('#')).map(|l| {
                let v: Vec<&str> = l.split_once('=').map(|x| x.1).unwrap_or("").split(',').map(str::trim).collect();
                if v.len() >= 2 { format!("{} + {}", v[0], v[1]) } else { String::new() }
            })
        }),
        Desktop::Sway => texts(&config_home().join("sway")).into_iter().find_map(|(_, t)| {
            t.lines().find(|l| l.contains("neximus") && l.contains("--palette") && !l.trim_start().starts_with('#')).map(|l| l.split_whitespace().nth(1).unwrap_or("").to_string())
        }),
        Desktop::Gnome => gnome::find().map(|(_, binding)| binding),
        Desktop::Kde => {
            let f = config_home().join("kglobalshortcutsrc");
            crate::os::fs::read_to_string(f).ok().filter(|t| mentions_palette(t) || t.contains("neximus")).map(|_| String::new())
        }
        Desktop::Other => None,
    }
}

/// What a successful setup did: the key, and the file it changed with its backup (none for GNOME).
#[derive(Debug, Default)]
pub struct Done {
    pub key: String,
    pub file: Option<PathBuf>,
    pub backup: Option<PathBuf>,
}

/// Binds the palette in desktop D. Err: why not (nothing changed then).
pub fn setup(d: Desktop) -> Result<Done, String> {
    let exe = exe();
    match d {
        Desktop::Niri => niri::setup(&crate::os::niri::config_file(), &exe, niri::version(), &niri::validate),
        Desktop::Hyprland => {
            let f = config_home().join("hypr/hyprland.conf");
            let done = lines::setup(&f, &config_home().join("hypr"), &lines::HYPRLAND, &exe)?;
            let _ = crate::os::process::Command::new("hyprctl").arg("reload").output();
            Ok(done)
        }
        Desktop::Sway => {
            let f = config_home().join("sway/config");
            let done = lines::setup(&f, &config_home().join("sway"), &lines::SWAY, &exe)?;
            let _ = crate::os::process::Command::new("swaymsg").arg("reload").output();
            Ok(done)
        }
        Desktop::Gnome => gnome::setup(&exe),
        Desktop::Kde | Desktop::Other => Err(format!("{} has no file Neximus can safely add a key to: bind `{exe} --palette` in its keyboard settings (Help > A global hotkey).", d.name())),
    }
}

fn stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{t}")
}

/// Copies FILE to FILE.bak-neximus-<time>.
fn backup(file: &Path) -> Result<PathBuf, String> {
    let b = PathBuf::from(format!("{}.bak-neximus-{}", file.display(), stamp()));
    crate::os::fs::copy(file, &b).map_err(|e| format!("could not back up {}: {e}", file.display()))?;
    Ok(b)
}

/// The niri part (scripts/install.sh has the same in shell).
pub mod niri {
    use super::*;

    pub const KEYS: [&str; 4] = ["Mod+N", "Mod+Shift+N", "Mod+Alt+N", "Mod+Ctrl+N"];

    /// The keys a niri config folder binds: the first word of each line, lower case.
    fn bound_keys(dir: &Path) -> Vec<String> {
        texts(dir).iter().flat_map(|(_, t)| t.lines().filter_map(|l| l.split_whitespace().next()).map(|w| w.to_lowercase()).collect::<Vec<_>>()).collect()
    }

    /// The first key of KEYS that no file of the folder binds (`Super+` counts as `Mod+`).
    pub fn free_key(dir: &Path) -> Option<&'static str> {
        let used = bound_keys(dir);
        KEYS.into_iter().find(|k| {
            let k = k.to_lowercase();
            !used.contains(&k) && !used.contains(&k.replacen("mod", "super", 1))
        })
    }

    /// niri's version (year, month), from `niri --version`.
    pub fn version() -> Option<(u32, u32)> {
        let out = crate::os::process::Command::new("niri").arg("--version").output().ok()?;
        parse_version(&String::from_utf8_lossy(&out.stdout))
    }

    pub fn parse_version(s: &str) -> Option<(u32, u32)> {
        let re = regex::Regex::new(r"(\d+)\.(\d+)").ok()?;
        let c = re.captures(s)?;
        Some((c[1].parse().ok()?, c[2].parse().ok()?))
    }

    /// `niri validate -c FILE`.
    pub fn validate(file: &Path) -> Result<(), String> {
        let out = crate::os::process::Command::new("niri").arg("validate").arg("-c").arg(file).output().map_err(|e| format!("niri validate: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
        // (niri colours its report)
        let plain = regex::Regex::new(r"\x1b\[[0-9;]*m").map(|re| re.replace_all(&text, "").into_owned()).unwrap_or(text);
        Err(plain.lines().filter(|l| !l.contains("DEBUG") && !l.trim().is_empty()).take(6).collect::<Vec<_>>().join("\n"))
    }

    pub fn line(key: &str, exe: &str) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        format!("    {key} hotkey-overlay-title=\"Neximus: command palette\" {{ spawn {} \"--palette\"; }}", q(exe))
    }

    /// Binds the palette in the niri config CFG. VALIDATE checks a config file (niri validate; tests pass their own).
    pub fn setup(cfg: &Path, exe: &str, version: Option<(u32, u32)>, validate: &dyn Fn(&Path) -> Result<(), String>) -> Result<Done, String> {
        let dir = cfg.parent().ok_or("no config folder")?.to_path_buf();
        let text = crate::os::fs::read_to_string(cfg).map_err(|e| format!("could not read {}: {e}", cfg.display()))?;
        if let Some((f, _)) = texts(&dir).into_iter().find(|(_, t)| t.lines().any(|l| l.contains("neximus") && l.contains("--palette") && !l.trim_start().starts_with("//"))) {
            return Err(format!("already bound in {}", f.display()));
        }
        let key = free_key(&dir).ok_or_else(|| format!("{} are all bound already: pick a key yourself (Help > A global hotkey)", KEYS.join(", ")))?;
        let line = line(key, exe);
        let include = version.is_some_and(|(y, m)| y > 25 || (y == 25 && m >= 11));
        let tmp = dir.join(format!(".config.kdl.neximus-{}", std::process::id()));
        let file = dir.join("neximus.kdl");
        let mut old_include: Option<String> = None;
        let new_text = if include {
            old_include = crate::os::fs::read_to_string(&file).ok();
            let body = format!("// Neximus Agent Coder: the command palette (written by Neximus; delete this file and the include line\n// in config.kdl to remove it)\nbinds {{\n{line}\n}}\n");
            crate::os::fs::write(&file, body).map_err(|e| format!("could not write {}: {e}", file.display()))?;
            format!("{}{}\n// Neximus Agent Coder: the command palette hotkey\ninclude \"neximus.kdl\"\n", text, if text.ends_with('\n') { "" } else { "\n" })
        } else {
            let mut out = String::new();
            let mut done = false;
            for l in text.lines() {
                out.push_str(l);
                out.push('\n');
                if !done && regex::Regex::new(r"^binds\s*\{").unwrap().is_match(l) {
                    out.push_str(&line);
                    out.push('\n');
                    done = true;
                }
            }
            if !done {
                return Err(format!("config.kdl has no `binds {{` block of its own; add this line to your binds: {}", line.trim()));
            }
            out
        };
        let undo = || {
            let _ = crate::os::fs::remove_file(&tmp);
            if include {
                match &old_include {
                    Some(t) => {
                        let _ = crate::os::fs::write(&file, t);
                    }
                    None => {
                        let _ = crate::os::fs::remove_file(&file);
                    }
                }
            }
        };
        if let Err(e) = crate::os::fs::write(&tmp, &new_text) {
            undo();
            return Err(format!("could not write a copy of the config: {e}"));
        }
        if let Err(e) = validate(&tmp) {
            undo();
            return Err(format!("niri did not accept the config with the bind, nothing changed:\n{e}"));
        }
        let b = match backup(cfg) {
            Ok(b) => b,
            Err(e) => {
                undo();
                return Err(e);
            }
        };
        let res = crate::os::fs::write(cfg, &new_text);
        let _ = crate::os::fs::remove_file(&tmp);
        res.map_err(|e| format!("could not write {}: {e}", cfg.display()))?;
        Ok(Done { key: key.to_string(), file: Some(if include { file } else { cfg.to_path_buf() }), backup: Some(b) })
    }
}

/// Hyprland and Sway: one line appended to the main config.
pub mod lines {
    use super::*;

    pub struct Style {
        /// the keys tried, as written in the line, and as a comparable form (lower case, no spaces)
        pub keys: &'static [(&'static str, &'static str)],
        /// the line, {key} and {exe} filled in
        pub line: &'static str,
        /// a line that binds a key: its comparable key, if any
        pub key_of: fn(&str) -> Option<String>,
        pub comment: &'static str,
    }

    fn hypr_key(l: &str) -> Option<String> {
        let l = l.trim();
        if !l.starts_with("bind") || l.starts_with('#') {
            return None;
        }
        let v: Vec<String> = l.split_once('=')?.1.split(',').map(|s| s.trim().to_lowercase().replace(' ', "")).collect();
        (v.len() >= 2).then(|| format!("{},{}", v[0].replace("$mainmod", "super"), v[1]))
    }

    fn sway_key(l: &str) -> Option<String> {
        let mut w = l.split_whitespace();
        if w.next()? != "bindsym" {
            return None;
        }
        let k = w.find(|x| !x.starts_with("--"))?;
        Some(k.to_lowercase().replace("$mod", "mod4"))
    }

    pub const HYPRLAND: Style = Style {
        keys: &[("SUPER, N", "super,n"), ("SUPER SHIFT, N", "supershift,n"), ("SUPER ALT, N", "superalt,n"), ("SUPER CTRL, N", "superctrl,n")],
        line: "bind = {key}, exec, {exe} --palette",
        key_of: hypr_key,
        comment: "# Neximus Agent Coder: the command palette (added by Neximus)",
    };

    pub const SWAY: Style = Style {
        keys: &[("Mod4+n", "mod4+n"), ("Mod4+Shift+n", "mod4+shift+n"), ("Mod4+Mod1+n", "mod4+mod1+n"), ("Mod4+Control+n", "mod4+control+n")],
        line: "bindsym {key} exec {exe} --palette",
        key_of: sway_key,
        comment: "# Neximus Agent Coder: the command palette (added by Neximus)",
    };

    /// Appends the line to FILE (the keys bound anywhere in DIR are avoided).
    pub fn setup(file: &Path, dir: &Path, style: &Style, exe: &str) -> Result<Done, String> {
        let text = crate::os::fs::read_to_string(file).map_err(|e| format!("could not read {}: {e}", file.display()))?;
        let all = texts(dir);
        if all.iter().any(|(_, t)| mentions_palette(t)) {
            return Err("already bound".into());
        }
        let used: Vec<String> = all.iter().flat_map(|(_, t)| t.lines().filter_map(style.key_of).collect::<Vec<_>>()).collect();
        let (key, _) = style.keys.iter().find(|(_, cmp)| !used.iter().any(|u| u == cmp)).ok_or("the usual keys are all bound already: pick one yourself (Help > A global hotkey)")?;
        let quoted = if exe.contains(' ') { format!("\"{exe}\"") } else { exe.to_string() };
        let line = style.line.replace("{key}", key).replace("{exe}", &quoted);
        let b = backup(file)?;
        let new_text = format!("{}{}\n{}\n{}\n", text, if text.ends_with('\n') { "" } else { "\n" }, style.comment, line);
        crate::os::fs::write(file, new_text).map_err(|e| format!("could not write {}: {e}", file.display()))?;
        Ok(Done { key: key.to_string(), file: Some(file.to_path_buf()), backup: Some(b) })
    }
}

/// GNOME: a custom keybinding (Settings > Keyboard > Custom Shortcuts shows it).
pub mod gnome {
    use super::*;

    const SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
    const PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/neximus-palette/";
    const KEYS: [&str; 3] = ["<Super>n", "<Super><Shift>n", "<Super><Alt>n"];

    fn gsettings(args: &[&str]) -> Option<String> {
        let out = crate::os::process::Command::new("gsettings").args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn custom(path: &str, key: &str) -> Option<String> {
        gsettings(&["get", &format!("{SCHEMA}.custom-keybinding:{path}"), key]).map(|v| v.trim_matches('\'').to_string())
    }

    /// The paths of the custom keybindings ("@as []" is none).
    pub fn parse_list(s: &str) -> Vec<String> {
        regex::Regex::new(r"'([^']+)'").unwrap().captures_iter(s).map(|c| c[1].to_string()).collect()
    }

    fn list() -> Vec<String> {
        gsettings(&["get", SCHEMA, "custom-keybindings"]).map(|s| parse_list(&s)).unwrap_or_default()
    }

    /// Our binding: (its path, its keys).
    pub fn find() -> Option<(String, String)> {
        list().into_iter().find_map(|p| custom(&p, "command").filter(|c| c.contains("neximus") && c.contains("--palette")).map(|_| (p.clone(), custom(&p, "binding").unwrap_or_default())))
    }

    pub fn setup(exe: &str) -> Result<Done, String> {
        if gsettings(&["list-keys", SCHEMA]).is_none() {
            return Err("gsettings or GNOME's media-keys schema was not found".into());
        }
        if find().is_some() {
            return Err("already bound".into());
        }
        let mut paths = list();
        let used: Vec<String> = paths.iter().filter_map(|p| custom(p, "binding")).map(|b| b.to_lowercase()).collect();
        let key = KEYS.into_iter().find(|k| !used.contains(&k.to_lowercase())).ok_or("the usual keys are all bound already")?;
        let rel = format!("{SCHEMA}.custom-keybinding:{PATH}");
        let quoted = if exe.contains(' ') { format!("'{exe}'") } else { exe.to_string() };
        for (k, v) in [("name", "Neximus: command palette".to_string()), ("command", format!("{quoted} --palette")), ("binding", key.to_string())] {
            gsettings(&["set", &rel, k, &v]).ok_or_else(|| format!("gsettings could not set {k}"))?;
        }
        if !paths.iter().any(|p| p == PATH) {
            paths.push(PATH.to_string());
        }
        let value = format!("[{}]", paths.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "));
        gsettings(&["set", SCHEMA, "custom-keybindings", &value]).ok_or("gsettings could not add the binding to the list")?;
        Ok(Done { key: key.to_string(), file: None, backup: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-hotkey-{name}-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&d);
        crate::os::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn niri_include_file_with_a_free_key() {
        let d = scratch("niri-include");
        crate::os::fs::write(d.join("config.kdl"), "include \"./binds.kdl\"\n").unwrap();
        crate::os::fs::write(d.join("binds.kdl"), "binds {\n    Mod+N { spawn \"kitty\"; }\n    Super+Shift+N { spawn \"foot\"; }\n}\n").unwrap();
        let checked = std::cell::RefCell::new(String::new());
        let ok = |p: &Path| {
            *checked.borrow_mut() = crate::os::fs::read_to_string(p).unwrap();
            Ok(())
        };
        let done = niri::setup(&d.join("config.kdl"), "/home/a b/.local/bin/neximus", Some((26, 4)), &ok).unwrap();
        // Mod+N and Super+Shift+N are taken
        assert_eq!(done.key, "Mod+Alt+N");
        assert!(checked.borrow().contains("include \"neximus.kdl\""));
        let inc = crate::os::fs::read_to_string(d.join("neximus.kdl")).unwrap();
        assert!(inc.contains(r#"Mod+Alt+N hotkey-overlay-title="Neximus: command palette" { spawn "/home/a b/.local/bin/neximus" "--palette"; }"#), "{inc}");
        let cfg = crate::os::fs::read_to_string(d.join("config.kdl")).unwrap();
        assert!(cfg.starts_with("include \"./binds.kdl\"\n") && cfg.trim_end().ends_with("include \"neximus.kdl\""), "{cfg}");
        assert!(done.backup.unwrap().exists());
        // twice: refused, nothing changes
        assert!(niri::setup(&d.join("config.kdl"), "x", Some((26, 4)), &ok).unwrap_err().contains("already bound"));
        let _ = crate::os::fs::remove_dir_all(&d);
    }

    #[test]
    fn niri_old_version_inserts_and_a_refused_config_changes_nothing() {
        let d = scratch("niri-old");
        let orig = "input {\n}\nbinds {\n    Mod+T { spawn \"foot\"; }\n}\n";
        crate::os::fs::write(d.join("config.kdl"), orig).unwrap();
        let done = niri::setup(&d.join("config.kdl"), "/x/neximus", Some((25, 8)), &|_| Ok(())).unwrap();
        assert_eq!(done.key, "Mod+N");
        let cfg = crate::os::fs::read_to_string(d.join("config.kdl")).unwrap();
        assert!(cfg.contains("binds {\n    Mod+N hotkey-overlay-title"), "{cfg}");
        assert!(!d.join("neximus.kdl").exists());
        // a config niri refuses: the file and the folder stay as they were
        let d2 = scratch("niri-refused");
        crate::os::fs::write(d2.join("config.kdl"), orig).unwrap();
        let err = niri::setup(&d2.join("config.kdl"), "/x/neximus", Some((26, 4)), &|_| Err("bad".into())).unwrap_err();
        assert!(err.contains("nothing changed") && err.contains("bad"), "{err}");
        assert_eq!(crate::os::fs::read_to_string(d2.join("config.kdl")).unwrap(), orig);
        let left: Vec<_> = crate::os::fs::read_dir(&d2).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["config.kdl"]);
        let _ = crate::os::fs::remove_dir_all(&d);
        let _ = crate::os::fs::remove_dir_all(&d2);
    }

    #[test]
    fn niri_versions() {
        assert_eq!(niri::parse_version("niri 26.04 (8ed0da4)"), Some((26, 4)));
        assert_eq!(niri::parse_version("niri 25.11"), Some((25, 11)));
        assert_eq!(niri::parse_version("nope"), None);
    }

    #[test]
    fn hyprland_and_sway_lines_avoid_bound_keys() {
        let d = scratch("hypr");
        crate::os::fs::write(d.join("hyprland.conf"), "$mainMod = SUPER\nbind = $mainMod, N, exec, nautilus\nsource = ./more.conf").unwrap();
        crate::os::fs::write(d.join("more.conf"), "bind = SUPER SHIFT, N, exec, foot\n").unwrap();
        let done = lines::setup(&d.join("hyprland.conf"), &d, &lines::HYPRLAND, "/home/u/.local/bin/neximus").unwrap();
        assert_eq!(done.key, "SUPER ALT, N");
        let t = crate::os::fs::read_to_string(d.join("hyprland.conf")).unwrap();
        assert!(t.ends_with("source = ./more.conf\n\n# Neximus Agent Coder: the command palette (added by Neximus)\nbind = SUPER ALT, N, exec, /home/u/.local/bin/neximus --palette\n"), "{t}");
        assert_eq!(lines::setup(&d.join("hyprland.conf"), &d, &lines::HYPRLAND, "x").unwrap_err(), "already bound");
        let s = scratch("sway");
        crate::os::fs::write(s.join("config"), "set $mod Mod4\nbindsym $mod+n exec foot\n").unwrap();
        let done = lines::setup(&s.join("config"), &s, &lines::SWAY, "/a b/neximus").unwrap();
        assert_eq!(done.key, "Mod4+Shift+n");
        assert!(crate::os::fs::read_to_string(s.join("config")).unwrap().ends_with("bindsym Mod4+Shift+n exec \"/a b/neximus\" --palette\n"));
        let _ = crate::os::fs::remove_dir_all(&d);
        let _ = crate::os::fs::remove_dir_all(&s);
    }

    /// By hand, on a niri machine: the user's niri config, copied, gets the bind and `niri validate` accepts it.
    /// `cargo test --bin neximus niri_real_config -- --ignored`
    #[test]
    #[ignore]
    fn niri_real_config() {
        let d = scratch("niri-real");
        let src = crate::os::niri::config_dir();
        for e in walkdir::WalkDir::new(&src).follow_links(true).into_iter().flatten().filter(|e| e.file_type().is_file()) {
            let to = d.join(e.path().strip_prefix(&src).unwrap());
            crate::os::fs::create_dir_all(to.parent().unwrap()).unwrap();
            crate::os::fs::copy(e.path(), &to).unwrap();
        }
        let done = niri::setup(&d.join("config.kdl"), "/home/u/.local/bin/neximus", niri::version(), &niri::validate).unwrap();
        eprintln!("bound {} in {:?}", done.key, done.file);
        niri::validate(&d.join("config.kdl")).unwrap();
        let _ = crate::os::fs::remove_dir_all(&d);
    }

    #[test]
    fn gnome_list() {
        assert!(gnome::parse_list("@as []").is_empty());
        assert_eq!(gnome::parse_list("['/a/', '/b/']"), ["/a/", "/b/"]);
    }
}
