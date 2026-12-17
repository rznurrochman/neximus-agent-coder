//! Colours by function: a button (not Primary) whose text starts with one of these icons gets the colour of what it
//! does, as a soft background with the icon and the text in that colour (Raven: Rbutton_set_icon_tint). Red removes
//! or stops, green creates, runs or saves, blue moves things (refresh, send, up/download, open elsewhere), cyan looks
//! (copy, search, view, history), amber changes settings (edit, configure, lock, folders), purple is code (terminal,
//! git, databases, agents). The menu rail colours its icons by group with the same palette.

/// (dark theme, light theme) as 0xRRGGBB.
pub type Pair = (u32, u32);

pub const RED: Pair = (0xF87171, 0xDC2626);
pub const GREEN: Pair = (0x34D399, 0x059669);
pub const BLUE: Pair = (0x60A5FA, 0x2563EB);
pub const CYAN: Pair = (0x22D3EE, 0x0E7490);
pub const AMBER: Pair = (0xFBBF24, 0xB45309);
pub const PURPLE: Pair = (0xC084FC, 0x7C3AED);

const TABLE: &[(Pair, &[u32])] = &[
    // remove, stop, close, disconnect, record
    (RED, &[0xf1f8, 0xf2ed, 0xf014, 0x2715, 0xd7, 0xf00d, 0xf04d, 0x25a0, 0xf05e, 0xf011, 0xf052, 0xf111, 0xf235]),
    // create, run, save, done
    (GREEN, &[0x2b, 0xf067, 0xf04b, 0x25b6, 0xf01d, 0xf0c7, 0xf00c, 0xf14a, 0x2611, 0xf058, 0xf0e7, 0xf1c6, 0xf030, 0xf135]),
    // refresh, send, up / download, open elsewhere, connect, move
    (
        BLUE,
        &[
            0xf021, 0x27f3, 0x21bb, 0x21ba, 0xf2f1, 0xf019, 0xf093, 0xf062, 0xf063, 0x2191, 0x2193, 0xf1d8, 0xf08e, 0xf35d, 0xf0c1, 0xf0ec, 0x21c4, 0xf064, 0xf0ed, 0xf0ee,
            0xf26c, 0xf489, 0xf2d2, 0x25c0,
        ],
    ),
    // copy, paste, search, view, help, history, status
    (CYAN, &[0xf0c5, 0xf0ea, 0xf002, 0xf06e, 0xf070, 0xf11c, 0xf059, 0xf05a, 0xf129, 0xf065, 0xf31e, 0xf080, 0xf1da, 0xf01e, 0xf0b2, 0xf15c, 0xf249, 0xf15b, 0xf0ae, 0xf24d]),
    // edit, configure, keys, locks, pins, folders, undo / redo
    (AMBER, &[0xf040, 0xf044, 0xf013, 0xf1de, 0xf0ad, 0xf084, 0xf023, 0xf09c, 0xf08d, 0xf07c, 0xf07b, 0xf0e2, 0x21b6, 0x21b7, 0xf0dc, 0xf0cb]),
    // terminal, code, git, databases, agents and AI
    (PURPLE, &[0xf120, 0xf121, 0xf126, 0xf187, 0xf09b, 0xe725, 0xf1d3, 0xf1c0, 0xf086, 0x2726, 0xf0e8, 0xf1e6, 0xf188, 0xf06a9]),
];

/// The colour of a button's icon (its first character), if it has one.
#[cfg(test)]
pub fn of(icon: char) -> Option<Pair> {
    TABLE.iter().find(|(_, cps)| cps.contains(&(icon as u32))).map(|(p, _)| *p)
}

/// Registers the table with Raven: every button, now and later, takes its colour from it.
pub fn init() {
    for (pair, cps) in TABLE {
        for cp in *cps {
            unsafe { raven::Rbutton_set_icon_tint(*cp, pair.0, pair.1) };
        }
    }
}

/// The colour of a menu of the rail: the colour of the application or the thing it stands for (Docker blue, Git
/// orange, Kubernetes blue, Redis red...), as 0xRRGGBB; `shade` makes it readable on the theme.
pub fn brand(key: &str) -> u32 {
    match key {
        "agents" => 0x2F6BFF,   // Neximus
        "konsole" => 0x4EAA25,  // a shell prompt (GNU Bash green)
        "accounts" => 0xD97757, // the agents' accounts (Claude coral)
        "notes" => 0xF5C518,    // a sticky note
        "ssh" => 0x14B8A6,
        "keys" => 0xF59E0B,  // a key
        "vault" => 0x10B981, // a safe
        "files" => 0xFBBF24, // a folder
        "access" => 0xF38020, // Cloudflare
        "docker" => 0x2496ED,
        "podman" => 0x892CA0,
        "vms" => 0xFF6600, // QEMU
        "k8s" => 0x326CE5,
        "git" => 0xF05032,
        "publish" => 0x8B5CF6,
        "sql" => 0x336791,   // PostgreSQL
        "nosql" => 0xDC382D, // Redis
        "api" => 0xFF6C37,   // Postman
        "code" => 0x007ACC,  // VS Code
        "debug" => 0xE5484D,
        "quality" => 0x22C55E,
        "tools" => 0x94A3B8,
        "devtoys" => 0x7B68EE,
        "services" => 0x30D475, // systemd
        "cron" => 0x0EA5E9,
        "firewall" => 0xEF4444,
        "proxy" => 0x009639, // Nginx
        "sites" => 0x3B82F6,
        "monitor" => 0xF43F5E,
        "cleaner" => 0x84CC16, // a broom
        "help" => 0x22D3EE,
        "theme" => 0xFBBF24,
        "settings" => 0x94A3B8,
        _ => 0x94A3B8,
    }
}

/// A brand colour made readable: lighter on the dark theme when it is deep, darker on the light theme when it is pale.
pub fn shade(hex: u32, dark: bool) -> (f32, f32, f32) {
    let (r, g, b) = rgb(hex);
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let mix = |c: f32, to: f32, t: f32| c + (to - c) * t;
    if dark && luma < 0.45 {
        let t = (0.45 - luma) * 1.1;
        (mix(r, 1.0, t), mix(g, 1.0, t), mix(b, 1.0, t))
    } else if !dark && luma > 0.55 {
        let t = (luma - 0.55) * 0.9;
        (mix(r, 0.0, t), mix(g, 0.0, t), mix(b, 0.0, t))
    } else {
        (r, g, b)
    }
}

/// The colour of a group of the menu rail.
#[allow(dead_code)]
pub fn group(name: &str) -> Pair {
    match name {
        "Agents" => PURPLE,
        "Remote" => CYAN,
        "Containers" => BLUE,
        "Dev" => GREEN,
        _ => AMBER,
    }
}

/// 0xRRGGBB → (r, g, b) in 0..1.
pub fn rgb(hex: u32) -> (f32, f32, f32) {
    (((hex >> 16) & 0xFF) as f32 / 255.0, ((hex >> 8) & 0xFF) as f32 / 255.0, (hex & 0xFF) as f32 / 255.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_icon_has_one_colour() {
        let mut seen = std::collections::HashSet::new();
        for (_, cps) in TABLE {
            for cp in *cps {
                assert!(seen.insert(*cp), "icon {cp:x} is in two colours");
            }
        }
        assert_eq!(of('\u{f1f8}'), Some(RED));
        assert_eq!(of('+'), Some(GREEN));
        assert_eq!(of('\u{f040}'), Some(AMBER));
        assert_eq!(of('S'), None);
    }
}
