//! Terminal colour schemes, the same as legacy/public/js/themes.js. 'auto' follows the app's Light / Dark theme.

#[derive(Clone, Copy)]
pub struct Rgb(pub f32, pub f32, pub f32);

impl Rgb {
    pub fn hex(s: &str) -> Rgb {
        let s = s.trim_start_matches('#');
        let v = u32::from_str_radix(s, 16).unwrap_or(0);
        Rgb(((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0)
    }
    pub fn from_u8(r: u8, g: u8, b: u8) -> Rgb {
        Rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }
    pub fn dim(self) -> Rgb {
        Rgb(self.0 * 0.66, self.1 * 0.66, self.2 * 0.66)
    }
}

pub struct Palette {
    pub key: &'static str,
    pub label: &'static str,
    pub background: Rgb,
    pub foreground: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub ansi: [Rgb; 16],
}

type Raw = (&'static str, &'static str, &'static str, &'static str, &'static str, &'static str, [&'static str; 16]);

const RAW: &[Raw] = &[
    ("neximus", "Neximus", "#060912", "#e6e8f0", "#7cb2ff", "#1e3a6b", ["#1a2233", "#ff5470", "#4ade80", "#facc15", "#60a5fa", "#c084fc", "#22d3ee", "#e5e7eb", "#64748b", "#fca5a5", "#86efac", "#fde68a", "#93c5fd", "#d8b4fe", "#67e8f9", "#ffffff"]),
    ("neximus-light", "Neximus Light", "#fbfcff", "#1b2540", "#2f6bff", "#cfdcfb", ["#1b2540", "#d1243f", "#11823b", "#9a6700", "#1f5fe0", "#8a3ffc", "#0b7a8c", "#b9c3d6", "#5d6b86", "#e5485f", "#1a9c4b", "#b58100", "#3b78ff", "#a259ff", "#0f93a8", "#8c97ad"]),
    ("one-half-light", "One Half Light", "#fafafa", "#383a42", "#526fff", "#e5e5e6", ["#383a42", "#e45649", "#50a14f", "#c18401", "#0184bc", "#a626a4", "#0997b3", "#a0a1a7", "#4f525e", "#e06c75", "#3e953a", "#b07a00", "#61afef", "#c678dd", "#56b6c2", "#bdbec2"]),
    ("one-half-dark", "One Half Dark", "#282c34", "#dcdfe4", "#a3b3cc", "#474e5d", ["#282c34", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#dcdfe4", "#5a6374", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#dcdfe4"]),
    ("dracula", "Dracula", "#282a36", "#f8f8f2", "#f8f8f2", "#44475a", ["#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2", "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff"]),
    ("catppuccin", "Catppuccin Mocha", "#1e1e2e", "#cdd6f4", "#f5e0dc", "#585b70", ["#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de", "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8"]),
    ("tokyo-night", "Tokyo Night", "#1a1b26", "#c0caf5", "#c0caf5", "#33467c", ["#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6", "#414868", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5"]),
    ("campbell", "Campbell (Windows)", "#0c0c0c", "#cccccc", "#ffffff", "#3a3a3a", ["#0c0c0c", "#c50f1f", "#13a10e", "#c19c00", "#0037da", "#881798", "#3a96dd", "#cccccc", "#767676", "#e74856", "#16c60c", "#f9f1a5", "#3b78ff", "#b4009e", "#61d6d6", "#f2f2f2"]),
];

pub fn all() -> Vec<Palette> {
    RAW.iter()
        .map(|r| Palette {
            key: r.0,
            label: r.1,
            background: Rgb::hex(r.2),
            foreground: Rgb::hex(r.3),
            cursor: Rgb::hex(r.4),
            selection: Rgb::hex(r.5),
            ansi: std::array::from_fn(|i| Rgb::hex(r.6[i])),
        })
        .collect()
}

/// The palette of a theme key; 'auto' (or an unknown key) follows the app's light / dark theme.
pub fn get(key: &str, app_dark: bool) -> Palette {
    let mut list = all();
    let want = match key {
        "auto" | "" => if app_dark { "neximus" } else { "neximus-light" },
        k => k,
    };
    let at = list.iter().position(|p| p.key == want).unwrap_or(if app_dark { 0 } else { 1 });
    list.swap_remove(at)
}

/// xterm's 256 colours: 16 from the palette, a 6x6x6 cube, then 24 greys.
pub fn indexed(p: &Palette, i: u8) -> Rgb {
    match i {
        0..=15 => p.ansi[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb::from_u8(level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            Rgb::from_u8(g, g, g)
        }
    }
}
