//! The menu rail: 64 px of icons that slides out to 232 px with labels while the pointer rests on it (or when it is
//! pinned), grouped (Agents, Remote, Containers, Dev, System), with badges (agents working / waiting, containers,
//! alerts...), a glowing pill on the active menu that springs to the one clicked, and this machine's CPU and memory at
//! the bottom. Drag a menu up or down to reorder it within its group (the others make room as it moves); right-click
//! a menu to open, move or hide it; right-click the logo to show hidden menus.
//! Its order, hidden menus and pin are the "nativeRail" setting.
//! On a phone-size window (src/views/responsive.rs) it leaves the layout: the menu button of the top bar opens it,
//! with its labels, over the content (a dimmed backdrop: a click there, or on a menu, closes it).
use crate::app;
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

const COLLAPSED: f32 = 64.0;
const EXPANDED: f32 = 232.0;
const ROW: f32 = 40.0;
const HEADER: f32 = 24.0;

/// (key, label, icon, group)
const ITEMS: &[(&str, &str, &str, &str)] = &[
    ("agents", "Workspace", "\u{f06a9}", "Agents"),
    ("konsole", "Konsole", "\u{f120}", "Agents"),
    ("accounts", "Accounts", "\u{f0c0}", "Agents"),
    ("notes", "Notes", "\u{f249}", "Agents"),
    ("ssh", "SSH", "\u{f233}", "Remote"),
    ("keys", "SSH Keys", "\u{f084}", "Remote"),
    ("vault", "Vault", "\u{f023}", "Remote"),
    ("files", "Files", "\u{f07b}", "Remote"),
    ("access", "Remote Access", "\u{f0c2}", "Remote"),
    ("docker", "Docker", "\u{f308}", "Containers"),
    ("podman", "Podman", "\u{f1b2}", "Containers"),
    ("vms", "VMs", "\u{f108}", "Containers"),
    ("k8s", "Kubernetes", "\u{f10fe}", "Containers"),
    ("git", "Git", "\u{e725}", "Dev"),
    ("publish", "Publish", "\u{f135}", "Dev"),
    ("sql", "SQL", "\u{f1c0}", "Dev"),
    ("nosql", "Redis & Mongo", "\u{f1c0}", "Dev"),
    ("api", "API", "\u{f0e8}", "Dev"),
    ("code", "Code", "\u{f121}", "Dev"),
    ("debug", "Debug", "\u{f188}", "Dev"),
    ("quality", "Quality", "\u{f132}", "Dev"),
    ("tools", "Tools", "\u{f0ad}", "Dev"),
    ("devtoys", "DevToys", "\u{f1de}", "Dev"),
    ("services", "Services", "\u{f085}", "System"),
    ("cron", "Cron Jobs", "\u{f017}", "System"),
    ("firewall", "Firewall", "\u{f132}", "System"),
    ("proxy", "Proxy", "\u{f0ec}", "System"),
    ("sites", "Sites", "\u{f0ac}", "System"),
    ("monitor", "Monitor", "\u{f21e}", "System"),
    ("cleaner", "Build cleaner", "\u{f00e2}", "System"),
    ("tasks", "Background tasks", "\u{f0ae}", "System"),
];

#[derive(Clone)]
enum Hit {
    Menu(String),
    Pin,
    Logo,
    Theme,
    Settings,
    Help,
    Guard,
}

struct Rail {
    widget: Rid,
    width: Cell<f32>,
    hovered: Cell<bool>,
    hover_since: Cell<Option<Instant>>,
    hover_item: RefCell<Option<String>>,
    pill: Cell<(f32, f32)>,
    scroll: Cell<f32>,
    /// how far the menus can scroll (what does not fit), from the last paint
    max_scroll: Cell<f32>,
    hits: RefCell<Vec<(f32, f32, Hit)>>,
    stats: Cell<(f32, f32)>,
    last_cpu: Cell<(u64, u64)>,
    /// phone-size window: the rail is out of the layout, `overlay` while the menu button opened it
    narrow: Cell<bool>,
    overlay: Cell<bool>,
    /// a menu pressed with the left button: a click when released in place, a drag once it moved
    drag: RefCell<Option<Drag>>,
}

/// A menu being pressed or dragged.
struct Drag {
    key: String,
    group: &'static str,
    /// the rail's top-left corner in the window (the drag goes on outside the rail: the window's hook sees it)
    origin: (f32, f32),
    /// where it was pressed and where the pointer is, in the rail
    from_y: f32,
    y: f32,
    /// the pointer's distance from the top of the row
    grab: f32,
    started: bool,
    /// the group's menus in the order they would have if dropped now
    preview: Vec<String>,
}

thread_local! {
    static RAIL: RefCell<Option<&'static Rail>> = const { RefCell::new(None) };
    static BADGES: RefCell<HashMap<String, (String, (f32, f32, f32))>> = RefCell::new(HashMap::new());
}

type Rgb = (f32, f32, f32);
const ACCENT: Rgb = (0.184, 0.42, 1.0);
const GOOD: Rgb = (0.20, 0.83, 0.60);
const WARN: Rgb = (0.98, 0.75, 0.14);
const BAD: Rgb = (1.0, 0.33, 0.44);

/// A small count beside a menu ("" removes it).
/// A badge of the rail (empty: none). The rail is drawn again only when it changed: refresh_badges sets them twice a
/// second.
pub fn set_badge(key: &str, text: &str, color: Rgb) {
    let changed_now = BADGES.with(|b| {
        let mut b = b.borrow_mut();
        if text.is_empty() {
            b.remove(key).is_some()
        } else {
            let new = (text.to_string(), color);
            b.insert(key.to_string(), new.clone()).as_ref() != Some(&new)
        }
    });
    if changed_now {
        changed();
    }
}

thread_local! {
    /// The "nativeRail" setting as last read or saved. The rail asks for it on every frame of its animation (60 times
    /// a second) and on every paint: without this, each of those was a query of the database and a JSON parse.
    static SETTINGS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

fn with_settings<R>(f: impl FnOnce(&Value) -> R) -> R {
    SETTINGS.with(|c| {
        let mut c = c.borrow_mut();
        f(c.get_or_insert_with(|| app::with(|a| a.store.setting("nativeRail")).unwrap_or_else(|| json!({}))))
    })
}

fn settings() -> Value {
    with_settings(|v| v.clone())
}

fn save(v: &Value) {
    app::with(|a| a.store.set_setting("nativeRail", v));
    SETTINGS.with(|c| *c.borrow_mut() = Some(v.clone()));
}

/// Read again from the database at the next use (every two seconds: a restore or a sync may have changed it).
fn forget_settings() {
    SETTINGS.with(|c| *c.borrow_mut() = None);
}

fn pinned() -> bool {
    with_settings(|v| v["pinned"].as_bool().unwrap_or(false))
}

/// The menus in their order, without the hidden ones.
fn menus() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    let s = settings();
    let order: Vec<String> = s["order"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    let hidden: Vec<String> = s["hidden"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    let mut items: Vec<_> = ITEMS.iter().copied().filter(|i| !hidden.iter().any(|h| h == i.0)).collect();
    // within each group, the saved order
    items.sort_by_key(|i| {
        let g = ITEMS.iter().position(|x| x.3 == i.3).unwrap_or(0);
        let o = order.iter().position(|k| k == i.0).unwrap_or(1000 + ITEMS.iter().position(|x| x.0 == i.0).unwrap_or(0));
        (g, o)
    });
    items
}

/// The menus as they would be with `preview` as the order of one group (the drag in progress).
fn with_preview(items: Vec<Item>, group: &str, preview: &[String]) -> Vec<Item> {
    let mut ordered: Vec<Item> = Vec::with_capacity(items.len());
    let mut done = false;
    for it in &items {
        if it.3 != group {
            ordered.push(*it);
        } else if !done {
            done = true;
            for k in preview {
                if let Some(x) = items.iter().find(|x| x.0 == k) {
                    ordered.push(*x);
                }
            }
        }
    }
    ordered
}

type Item = (&'static str, &'static str, &'static str, &'static str);

fn cpu_mem() -> ((u64, u64), f32) {
    let stat = crate::os::fs::read_to_string("/proc/stat").unwrap_or_default();
    let nums: Vec<u64> = stat.lines().next().unwrap_or("").split_whitespace().skip(1).filter_map(|n| n.parse().ok()).collect();
    let total: u64 = nums.iter().sum();
    let idle = nums.get(3).copied().unwrap_or(0) + nums.get(4).copied().unwrap_or(0);
    let mem = crate::os::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let get = |k: &str| mem.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|n| n.parse::<f32>().ok()).unwrap_or(0.0);
    let (t, a) = (get("MemTotal:"), get("MemAvailable:"));
    ((total, idle), if t > 0.0 { 1.0 - a / t } else { 0.0 })
}

struct P(*mut RPainter, Rid);
impl P {
    #[allow(clippy::too_many_arguments)]
    fn rect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb, a: f32) {
        unsafe { Rdraw_rect(self.0, x, y, w, h, r, c.0, c.1, c.2, a) }
    }
    fn text(&self, s: &str, x: f32, y: f32, size: f32, c: Rgb, a: f32) -> f32 {
        let (mut w, mut h) = (0.0, 0.0);
        unsafe {
            Rfont_measure_text(self.1, size, cstr(s).as_ptr(), &mut w, &mut h);
            Rdraw_text(self.0, self.1, size, x, y, cstr(s).as_ptr(), c.0, c.1, c.2, a);
        }
        w
    }
    fn measure(&self, s: &str, size: f32) -> (f32, f32) {
        let (mut w, mut h) = (0.0, 0.0);
        unsafe { Rfont_measure_text(self.1, size, cstr(s).as_ptr(), &mut w, &mut h) };
        (w, h)
    }
}

impl Rail {
    fn paint(&self, painter: *mut RPainter, w: f32, h: f32) {
        let p = P(painter, crate::ui_font());
        // opened over the content on a phone: the widget covers the window, the panel is its left part
        let overlay = self.overlay.get();
        let dark = crate::ui::app_is_dark();
        if overlay {
            // the backdrop dims the content (light-dark: a deep navy veil on the light theme, black on the dark one)
            let (veil, a): (Rgb, f32) = if dark { ((0.0, 0.0, 0.0), 0.5) } else { ((0.06, 0.10, 0.20), 0.28) };
            unsafe { Rdraw_rect(painter, -12.0, -12.0, w + 24.0, h + 24.0, 0.0, veil.0, veil.1, veil.2, a) };
        }
        let w = if overlay { EXPANDED } else { w };
        let fg: Rgb = if dark { (0.90, 0.93, 0.98) } else { (0.06, 0.10, 0.20) };
        let dim: Rgb = if dark { (0.64, 0.70, 0.80) } else { (0.23, 0.29, 0.39) };
        let open = ((w - COLLAPSED) / (EXPANDED - COLLAPSED)).clamp(0.0, 1.0);
        let mut hits = Vec::new();
        // the glass panel with its thin blue edge, and a glow when it is out
        unsafe {
            Rdraw_glass(painter, 0.0, 0.0, w, h, 14.0, if dark { 0.02 } else { 0.96 }, if dark { 0.04 } else { 0.97 }, if dark { 0.09 } else { 0.99 }, if dark { 0.82 } else { 0.86 });
            Rdraw_rect_outline(painter, 0.0, 0.0, w, h, 14.0, 1.0, 0.23, 0.51, 0.96, 0.28);
            if open > 0.05 && (!pinned() || overlay) {
                Rdraw_shadow(painter, w - 4.0, 20.0, 8.0, h - 40.0, 4.0, 24.0, 0.0, 0.0, 0.0, 0.35 * open);
            }
        }
        // the logo; when out, NEXIMUS and the pin
        let logo_y = 16.0;
        p.text("◈", COLLAPSED / 2.0 - 9.0, logo_y - 2.0, 22.0, ACCENT, 1.0);
        hits.push((0.0, 52.0, Hit::Logo));
        if open > 0.3 {
            let a = ((open - 0.3) / 0.7).min(1.0);
            unsafe { Rdraw_text(painter, crate::views::rail::exo(), 15.0, COLLAPSED - 4.0, logo_y + 1.0, cstr("NEXIMUS").as_ptr(), fg.0, fg.1, fg.2, a) };
            if !overlay {
                p.text("\u{f08d}", w - 30.0, logo_y + 2.0, 14.0, if pinned() { ACCENT } else { dim }, a);
            } else {
                p.text("\u{f00d}", w - 30.0, logo_y + 2.0, 14.0, dim, a);
            }
        }
        // the menus, scrolled when they don't fit
        let bottom_h = 184.0;
        let list_top = 56.0;
        let list_h = h - list_top - bottom_h;
        let dragging = self.drag.borrow().as_ref().filter(|d| d.started).map(|d| (d.key.clone(), d.group, d.y - d.grab, d.preview.clone()));
        let items = match &dragging {
            Some((_, g, _, preview)) => with_preview(menus(), g, preview),
            None => menus(),
        };
        let mut floating: Option<(f32, &str, &str, &str)> = None;
        let mut y = list_top - self.scroll.get();
        let current = app::with(|a| a.view.clone());
        let hover = self.hover_item.borrow().clone();
        let mut group = "";
        let mut pill_target: Option<(f32, f32)> = None;
        unsafe { Rdraw_push_clip_rect(painter, 0.0, list_top, w, list_h.max(0.0)) };
        for (key, label, icon, g) in &items {
            if *g != group {
                if !group.is_empty() || open > 0.0 {
                    if open > 0.4 {
                        let a = ((open - 0.4) / 0.6).min(1.0);
                        p.text(&g.to_uppercase(), 18.0, y + 7.0, 9.5, dim, 0.75 * a);
                        let tw = p.measure(&g.to_uppercase(), 9.5).0;
                        p.rect(26.0 + tw, y + 12.0, (w - 44.0 - tw).max(0.0), 1.0, 0.0, dim, 0.18 * a);
                        y += HEADER;
                    } else if !group.is_empty() {
                        p.rect(16.0, y + 5.0, COLLAPSED - 32.0, 1.0, 0.0, dim, 0.25);
                        y += 10.0;
                    }
                }
                group = g;
            }
            if *key == current {
                pill_target = Some((y, ROW - 4.0));
            }
            // the menu being dragged leaves a soft slot where it would land, and floats under the pointer
            if let Some((dk, _, fy, _)) = &dragging {
                if dk == key {
                    p.rect(8.0, y, w - 16.0, ROW - 4.0, 10.0, ACCENT, 0.10);
                    unsafe { Rdraw_rect_outline(painter, 8.0, y, w - 16.0, ROW - 4.0, 10.0, 1.0, ACCENT.0, ACCENT.1, ACCENT.2, 0.45) };
                    floating = Some((*fy, *key, *label, *icon));
                    hits.push((y, y + ROW - 4.0, Hit::Menu(key.to_string())));
                    y += ROW;
                    continue;
                }
            }
            if hover.as_deref() == Some(*key) && *key != current {
                p.rect(8.0, y, w - 16.0, ROW - 4.0, 10.0, ACCENT, 0.08);
            }
            let active = *key == current;
            // the icon in the colour of the application it stands for, on a soft square of that colour
            let tint = crate::views::tints::shade(crate::views::tints::brand(key), dark);
            p.rect(COLLAPSED / 2.0 - 15.0, y + (ROW - 4.0) / 2.0 - 15.0, 30.0, 30.0, 9.0, tint, if active { 0.26 } else { 0.13 });
            let (iw, ih) = p.measure(icon, 17.0);
            p.text(icon, COLLAPSED / 2.0 - iw / 2.0, y + (ROW - 4.0 - ih) / 2.0, 17.0, tint, if active { 1.0 } else { 0.92 });
            if open > 0.25 {
                let a = ((open - 0.25) / 0.75).min(1.0);
                p.text(label, COLLAPSED - 6.0, y + 10.0, 13.0, if active { fg } else { dim }, a);
            }
            if let Some((text, color)) = BADGES.with(|b| b.borrow().get(*key).cloned()) {
                let (tw, _) = p.measure(&text, 10.0);
                let bw = (tw + 10.0).max(18.0);
                let (bx, by) = if open > 0.5 { (w - bw - 14.0, y + 10.0) } else { (COLLAPSED - bw / 2.0 - 8.0, y + 2.0) };
                p.rect(bx, by, bw, 16.0, 8.0, color, 0.9);
                p.text(&text, bx + (bw - tw) / 2.0, by + 2.0, 10.0, (0.02, 0.04, 0.10), 1.0);
            }
            hits.push((y, y + ROW - 4.0, Hit::Menu(key.to_string())));
            y += ROW;
        }
        // the pill springs to the active menu
        if let Some((ty, th)) = pill_target {
            let (py, ph) = self.pill.get();
            let k = 0.28;
            let (ny, nh) = if ph == 0.0 { (ty, th) } else { (py + (ty - py) * k, ph + (th - ph) * k) };
            self.pill.set((ny, nh));
            unsafe {
                Rdraw_shadow(painter, 10.0, ny + 2.0, w - 20.0, nh - 4.0, 10.0, 14.0, ACCENT.0, ACCENT.1, ACCENT.2, 0.40);
            }
            p.rect(8.0, ny, w - 16.0, nh, 10.0, ACCENT, 0.18);
            p.rect(4.0, ny + nh * 0.22, 3.0, nh * 0.56, 1.5, (0.43, 0.64, 1.0), 1.0);
            if (ny - ty).abs() > 0.5 || (nh - th).abs() > 0.5 {
                unsafe { Rwidget_invalidate(self.widget) };
            }
        }
        if let Some((fy, key, label, icon)) = floating {
            let fy = fy.clamp(list_top - 8.0, list_top + list_h - ROW + 12.0);
            let tint = crate::views::tints::shade(crate::views::tints::brand(key), dark);
            unsafe {
                Rdraw_shadow(painter, 10.0, fy + 4.0, w - 20.0, ROW - 6.0, 10.0, 18.0, 0.0, 0.0, 0.0, 0.45);
                Rdraw_glass(painter, 6.0, fy, w - 12.0, ROW - 4.0, 10.0, if dark { 0.05 } else { 0.97 }, if dark { 0.09 } else { 0.98 }, if dark { 0.18 } else { 1.0 }, 0.96);
                Rdraw_rect_outline(painter, 6.0, fy, w - 12.0, ROW - 4.0, 10.0, 1.2, ACCENT.0, ACCENT.1, ACCENT.2, 0.8);
            }
            p.rect(COLLAPSED / 2.0 - 15.0, fy + (ROW - 4.0) / 2.0 - 15.0, 30.0, 30.0, 9.0, tint, 0.26);
            let (iw, ih) = p.measure(icon, 17.0);
            p.text(icon, COLLAPSED / 2.0 - iw / 2.0, fy + (ROW - 4.0 - ih) / 2.0, 17.0, tint, 1.0);
            if open > 0.25 {
                p.text(label, COLLAPSED - 6.0, fy + 10.0, 13.0, fg, ((open - 0.25) / 0.75).min(1.0));
            }
        }
        unsafe { Rdraw_pop_clip_rect(painter) };
        let content_h = y + self.scroll.get() - list_top;
        // (the list ends where its last menu does: no scrolling past it, none when everything fits)
        let max = (content_h - list_h).max(0.0);
        self.max_scroll.set(max);
        if self.scroll.get() > max {
            self.scroll.set(max);
            unsafe { Rwidget_invalidate(self.widget) };
        }
        if content_h > list_h {
            // a thin scroll indicator
            let frac = list_h / content_h;
            let pos = self.scroll.get() / (content_h - list_h);
            p.rect(w - 4.0, list_top + pos * list_h * (1.0 - frac), 2.0, list_h * frac, 1.0, dim, 0.4);
        }

        // the bottom: CPU, memory, swap and IO, live, in the Guard's colours (a click opens Monitor > Guard; the top
        // bar shows a chip only for what is in trouble), then the theme and Settings
        let by = h - bottom_h + 8.0;
        p.rect(14.0, by - 6.0, w - 28.0, 1.0, 0.0, dim, 0.25);
        let (cpu, mem) = self.stats.get();
        let stats = crate::guard::view::levels().unwrap_or_else(|| {
            let lv = |v: f32| if v > 0.85 { 2 } else if v > 0.6 { 1 } else { 0 };
            vec![("CPU", cpu, lv(cpu)), ("RAM", mem, lv(mem))]
        });
        let bar = |x: f32, y: f32, bw: f32, v: f32, level: u8, label: &str, vertical: bool| {
            let c = match level {
                0 => GOOD,
                1 => WARN,
                _ => BAD,
            };
            if vertical {
                p.rect(x, y, 6.0, 30.0, 3.0, dim, 0.18);
                p.rect(x, y + 30.0 * (1.0 - v), 6.0, 30.0 * v, 3.0, c, 0.95);
            } else {
                p.text(label, x, y, 10.0, dim, 0.9);
                let pct = format!("{:.0}%", v * 100.0);
                let tw = p.measure(&pct, 10.0).0;
                p.text(&pct, x + bw - tw, y, 10.0, fg, 0.9);
                p.rect(x, y + 15.0, bw, 4.0, 2.0, dim, 0.18);
                p.rect(x, y + 15.0, bw * v, 4.0, 2.0, c, 0.95);
            }
        };
        if open > 0.5 {
            // two columns: CPU RAM / SWAP IO
            let bw = (w - 36.0) / 2.0 - 6.0;
            for (i, (label, v, level)) in stats.iter().enumerate() {
                let x = 18.0 + (i % 2) as f32 * (bw + 12.0);
                bar(x, by + (i / 2) as f32 * 22.0, bw, *v, *level, label, false);
            }
        } else {
            let n = stats.len() as f32;
            for (i, (_, v, level)) in stats.iter().enumerate() {
                bar(COLLAPSED / 2.0 - (n * 12.0 - 6.0) / 2.0 + i as f32 * 12.0, by, 0.0, *v, *level, "", true);
            }
        }
        hits.push((by - 4.0, by + 40.0, Hit::Guard));
        let row = |y: f32, icon: &str, label: &str, hit: Hit, hits: &mut Vec<(f32, f32, Hit)>| {
            let key = match hit {
                Hit::Help => "help",
                Hit::Theme => "theme",
                _ => "settings",
            };
            let tint = crate::views::tints::shade(crate::views::tints::brand(key), dark);
            p.rect(COLLAPSED / 2.0 - 15.0, y + (ROW - 4.0) / 2.0 - 15.0, 30.0, 30.0, 9.0, tint, if current == key { 0.26 } else { 0.13 });
            let (iw, ih) = p.measure(icon, 16.0);
            p.text(icon, COLLAPSED / 2.0 - iw / 2.0, y + (ROW - 4.0 - ih) / 2.0, 16.0, tint, 0.92);
            if open > 0.25 {
                p.text(label, COLLAPSED - 6.0, y + 10.0, 13.0, dim, ((open - 0.25) / 0.75).min(1.0));
            }
            hits.push((y, y + ROW - 4.0, hit));
        };
        if current == "help" {
            p.rect(8.0, h - 124.0, w - 16.0, ROW - 4.0, 10.0, ACCENT, 0.18);
        }
        row(h - 124.0, "\u{f059}", "Help", Hit::Help, &mut hits);
        if let Some((text, color)) = BADGES.with(|b| b.borrow().get("help").cloned()) {
            let (tw, _) = p.measure(&text, 10.0);
            let bw = (tw + 10.0).max(18.0);
            let bx = if open > 0.5 { w - bw - 14.0 } else { COLLAPSED - bw / 2.0 - 8.0 };
            p.rect(bx, h - 122.0, bw, 16.0, 8.0, color, 0.9);
            p.text(&text, bx + (bw - tw) / 2.0, h - 120.0, 10.0, (0.02, 0.04, 0.10), 1.0);
        }
        let theme = app::with(|a| a.theme.clone());
        row(h - 84.0, "\u{f042}", &format!("Theme: {}", match theme.as_str() { "light" => "Light", "dark" => "Dark", _ => "System" }), Hit::Theme, &mut hits);
        let settings_active = current == "settings";
        if settings_active {
            p.rect(8.0, h - 44.0, w - 16.0, ROW - 4.0, 10.0, ACCENT, 0.18);
        }
        row(h - 44.0, "\u{f013}", "Settings", Hit::Settings, &mut hits);
        if open > 0.3 {
            hits.push((logo_y - 6.0, logo_y + 22.0, Hit::Pin));
        }
        *self.hits.borrow_mut() = hits;
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let w = self.width.get();
        if self.overlay.get() && x > EXPANDED {
            return None;
        }
        self.hits.borrow().iter().rev().find(|(a, b, h)| {
            y >= *a && y <= *b && match h {
                Hit::Pin => x >= w - 40.0,
                Hit::Logo => x < 56.0,
                _ => true,
            }
        }).map(|h| h.2.clone())
    }

    fn event(&self, e: &REvent) -> bool {
        match e.type_ {
            // (NEXIMUS_NO_RAIL_HOVER: scripted screenshots, where the pointer may rest anywhere)
            R_EVENT_MOUSE_ENTER | R_EVENT_MOUSE_MOVE if std::env::var_os("NEXIMUS_NO_RAIL_HOVER").is_some() => false,
            R_EVENT_MOUSE_ENTER => {
                self.hovered.set(true);
                self.hover_since.set(Some(Instant::now()));
                false
            }
            R_EVENT_MOUSE_LEAVE => {
                self.hovered.set(false);
                *self.hover_item.borrow_mut() = None;
                false
            }
            R_EVENT_MOUSE_MOVE => {
                let key = match self.hit(e.local_x, e.local_y) { Some(Hit::Menu(k)) => Some(k), _ => None };
                if *self.hover_item.borrow() != key {
                    *self.hover_item.borrow_mut() = key;
                    unsafe { Rwidget_invalidate(self.widget) };
                }
                if !self.hovered.get() {
                    self.hovered.set(true);
                    self.hover_since.set(Some(Instant::now()));
                }
                false
            }
            R_EVENT_MOUSE_WHEEL => {
                self.scroll.set((self.scroll.get() - e.wheel_y * 40.0).clamp(0.0, self.max_scroll.get()));
                unsafe { Rwidget_invalidate(self.widget) };
                true
            }
            R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT => {
                let hit = self.hit(e.local_x, e.local_y);
                // a menu: shown on release in place, dragged when the pointer moves (the window's hook follows it)
                if let Some(Hit::Menu(k)) = &hit {
                    let row_top = self.hits.borrow().iter().find(|h| matches!(&h.2, Hit::Menu(x) if x == k)).map(|h| h.0).unwrap_or(e.local_y);
                    let group = ITEMS.iter().find(|i| i.0 == k).map(|i| i.3).unwrap_or("");
                    let preview = menus().iter().filter(|i| i.3 == group).map(|i| i.0.to_string()).collect();
                    *self.drag.borrow_mut() = Some(Drag { key: k.clone(), group, origin: (e.x - e.local_x, e.y - e.local_y), from_y: e.local_y, y: e.local_y, grab: e.local_y - row_top, started: false, preview });
                    return true;
                }
                // on a phone: the backdrop, a menu, the close button close the overlay
                if self.overlay.get() && !matches!(hit, Some(Hit::Theme)) {
                    set_overlay(self, false);
                }
                match hit {
                    Some(Hit::Menu(_)) => {}
                    Some(Hit::Pin) if self.narrow.get() => {}
                    Some(Hit::Pin) => {
                        let mut s = settings();
                        s["pinned"] = json!(!pinned());
                        save(&s);
                        layout_space();
                    }
                    Some(Hit::Theme) => unsafe { Raction_fire(cstr("theme.cycle").as_ptr(), R_INVALID_ID) },
                    Some(Hit::Settings) => crate::show_view("settings"),
                    Some(Hit::Help) => crate::show_view("help"),
                    Some(Hit::Logo) => crate::show_view("agents"),
                    Some(Hit::Guard) => unsafe { Raction_fire(cstr("guard.open").as_ptr(), R_INVALID_ID) },
                    None => {}
                }
                unsafe { Rwidget_invalidate(self.widget) };
                true
            }
            R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_RIGHT => {
                match self.hit(e.local_x, e.local_y) {
                    Some(Hit::Menu(k)) => {
                        let group = ITEMS.iter().find(|i| i.0 == k).map(|i| i.3).unwrap_or("");
                        let keys: Vec<&str> = menus().iter().filter(|i| i.3 == group).map(|i| i.0).collect();
                        let pos = keys.iter().position(|x| *x == k).unwrap_or(0);
                        let first = pos == 0;
                        let last = pos + 1 >= keys.len();
                        let or_off = |on: bool, a: String| if on { a } else { String::new() };
                        let items = vec![
                            ("Open", format!("nav.{k}")),
                            ("-", String::new()),
                            ("Move up", or_off(!first, format!("rail.up:{k}"))),
                            ("Move down", or_off(!last, format!("rail.down:{k}"))),
                            ("Move to the top of its group", or_off(!first, format!("rail.top:{k}"))),
                            ("Move to the bottom of its group", or_off(!last, format!("rail.bottom:{k}"))),
                            ("-", String::new()),
                            ("Hide this menu", if k == "agents" { String::new() } else { format!("rail.hide:{k}") }),
                            ("-", String::new()),
                            ("Tip: drag a menu to move it", String::new()),
                        ];
                        crate::ui::context_menu(app::window(), e.x, e.y, &items);
                    }
                    _ => {
                        let s = settings();
                        let hidden: Vec<String> = s["hidden"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                        let mut items: Vec<(&str, String)> = vec![(if pinned() { "Unpin the menu" } else { "Pin the menu open" }, "rail.pin".into())];
                        let labels: Vec<(String, String)> = hidden.iter().filter_map(|k| ITEMS.iter().find(|i| i.0 == k).map(|i| (format!("Show {}", i.1), format!("rail.show:{k}")))).collect();
                        if !labels.is_empty() {
                            items.push(("-", String::new()));
                        }
                        for (l, a) in &labels {
                            items.push((l.as_str(), a.clone()));
                        }
                        items.push(("-", String::new()));
                        items.push(("Reset order and hidden menus", "rail.reset".into()));
                        crate::ui::context_menu(app::window(), e.x, e.y, &items);
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// The window's hook while a menu is pressed: the drag follows the pointer anywhere in the window, the release
    /// shows the menu (a click) or drops it (a drag).
    fn follow(&self, e: &REvent) -> bool {
        if self.drag.borrow().is_none() {
            return false;
        }
        match e.type_ {
            R_EVENT_MOUSE_MOVE => {
                let mut d = self.drag.borrow_mut();
                let Some(d) = d.as_mut() else { return false };
                d.y = e.y - d.origin.1;
                if !d.started && (d.y - d.from_y).abs() > 6.0 {
                    d.started = true;
                    *self.hover_item.borrow_mut() = None;
                }
                if d.started {
                    // the group's rows as last painted (in the preview order): where the dragged one would land
                    let rows: Vec<(f32, String)> = self
                        .hits
                        .borrow()
                        .iter()
                        .filter_map(|h| match &h.2 {
                            Hit::Menu(k) if d.preview.contains(k) => Some((h.0, k.clone())),
                            _ => None,
                        })
                        .collect();
                    let center = d.y - d.grab + (ROW - 4.0) / 2.0;
                    let at = drop_index(&rows, &d.key, center);
                    let mut others: Vec<String> = d.preview.iter().filter(|k| **k != d.key).cloned().collect();
                    others.insert(at.min(others.len()), d.key.clone());
                    d.preview = others;
                }
                unsafe { Rwidget_invalidate(self.widget) };
                true
            }
            R_EVENT_MOUSE_UP if e.button == R_MOUSE_LEFT => {
                let Some(d) = self.drag.borrow_mut().take() else { return false };
                if d.started {
                    let before: Vec<String> = menus().iter().filter(|i| i.3 == d.group).map(|i| i.0.to_string()).collect();
                    if before != d.preview {
                        save_group(d.group, &d.preview);
                    }
                } else {
                    if self.overlay.get() {
                        set_overlay(self, false);
                    }
                    let k = d.key.clone();
                    crate::rt::later(0.0, move || crate::show_view(&k));
                }
                unsafe { Rwidget_invalidate(self.widget) };
                true
            }
            R_EVENT_KEY_DOWN if e.key == R_KEY_ESCAPE => {
                // Esc puts it back
                *self.drag.borrow_mut() = None;
                unsafe { Rwidget_invalidate(self.widget) };
                true
            }
            _ => false,
        }
    }

    /// Each frame: the width springs toward open or closed, the stats refresh every 2 s.
    fn tick(&self) {
        if self.narrow.get() {
            return;
        }
        let want_open = pinned() || (self.hovered.get() && self.hover_since.get().is_some_and(|t| t.elapsed().as_millis() > 140));
        let target = if want_open { EXPANDED } else { COLLAPSED };
        let w = self.width.get();
        if (w - target).abs() > 0.5 {
            let nw = w + (target - w) * 0.25;
            let nw = if (nw - target).abs() < 0.6 { target } else { nw };
            self.width.set(nw);
            crate::ui::set_attr(self.widget, "Width", &format!("{nw:.0}"));
        }
    }

    fn sample(&self) {
        let ((total, idle), mem) = cpu_mem();
        let (pt, pi) = self.last_cpu.replace((total, idle));
        let cpu = if total > pt { 1.0 - (idle - pi) as f32 / (total - pt) as f32 } else { 0.0 };
        self.stats.set((cpu.clamp(0.0, 1.0), mem));
    }
}

/// The room the content leaves for the rail: the collapsed width, or all of it when pinned; none on a phone.
fn layout_space() {
    let space = crate::ui::find(app::window(), "rail.space");
    let narrow = RAIL.with(|r| r.borrow().is_some_and(|r| r.narrow.get()));
    crate::ui::visible(space, !narrow);
    let w = if pinned() { EXPANDED } else { COLLAPSED };
    crate::ui::set_attr(space, "Width", &format!("{w:.0}"));
}

/// Phone-size window (src/views/responsive.rs): the rail leaves the layout, or comes back.
pub fn set_narrow(narrow: bool) {
    let Some(rail) = RAIL.with(|r| *r.borrow()) else { return };
    if rail.narrow.get() == narrow {
        return;
    }
    rail.narrow.set(narrow);
    set_overlay(rail, false);
    layout_space();
}

/// Opens (over the content) or closes the rail of a phone-size window; on a wider window the rail stays.
fn set_overlay(rail: &Rail, open: bool) {
    let open = open && rail.narrow.get();
    rail.overlay.set(open);
    let widget = rail.widget;
    let ui = |a: &str, v: &str| crate::ui::set_attr(widget, a, v);
    if rail.narrow.get() {
        crate::ui::visible(widget, open);
        if open {
            ui("Slot.HAlign", "Fill");
            ui("Width", "-1");
            rail.width.set(EXPANDED);
            crate::ui::play(widget, R_TRANSITION_SLIDE_RIGHT);
        }
    } else {
        crate::ui::visible(widget, true);
        ui("Slot.HAlign", "Left");
        let w = if pinned() { EXPANDED } else { COLLAPSED };
        rail.width.set(w);
        ui("Width", &format!("{w:.0}"));
    }
    unsafe { Rwidget_invalidate(widget) };
}

thread_local! {
    static EXO: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

/// Exo 2, the font of titles (as the Electron app).
pub fn exo() -> Rid {
    EXO.with(|f| {
        if f.get() == R_INVALID_ID {
            let path = crate::ui_dir().join("fonts/Exo2-SemiBold.ttf");
            let font = unsafe { Rfont_create_from_file(cstr(&path.to_string_lossy()).as_ptr()) };
            f.set(if font == R_INVALID_ID { crate::ui_font() } else { font });
        }
        f.get()
    })
}

unsafe extern "C" fn paint_cb(_w: Rid, p: *mut RPainter, w: f32, h: f32, d: *mut c_void) {
    (*(d as *const Rail)).paint(p, w, h)
}
unsafe extern "C" fn event_cb(_w: Rid, e: *const REvent, d: *mut c_void) -> i32 {
    (*(d as *const Rail)).event(&*e) as i32
}

/// Moves a menu `delta` places within its group (a big delta: to the top or the bottom of it).
fn reorder(key: &str, delta: i32) {
    let group = ITEMS.iter().find(|x| x.0 == key).map(|x| x.3).unwrap_or("");
    let mut keys: Vec<String> = menus().iter().filter(|i| i.3 == group).map(|i| i.0.to_string()).collect();
    let Some(i) = keys.iter().position(|k| k == key) else { return };
    let j = (i as i32 + delta).clamp(0, keys.len() as i32 - 1) as usize;
    let k = keys.remove(i);
    keys.insert(j, k);
    save_group(group, &keys);
}

/// Saves `keys` as the order of `group`, the other groups as they are.
fn save_group(group: &str, keys: &[String]) {
    let mut s = settings();
    let order: Vec<String> = with_preview(menus(), group, keys).iter().map(|i| i.0.to_string()).collect();
    s["order"] = json!(order);
    save(&s);
}

/// Where a dragged menu lands among the others of its group: the place of the row its middle is over.
fn drop_index(others: &[(f32, String)], key: &str, center: f32) -> usize {
    others.iter().filter(|(top, k)| k != key && top + (ROW - 4.0) / 2.0 < center).count()
}

pub fn init() {
    let widget = crate::ui::find(app::window(), "rail");
    if widget == R_INVALID_ID {
        return;
    }
    let rail: &'static Rail = Box::leak(Box::new(Rail {
        widget,
        width: Cell::new(COLLAPSED),
        hovered: Cell::new(false),
        hover_since: Cell::new(None),
        hover_item: RefCell::new(None),
        pill: Cell::new((0.0, 0.0)),
        scroll: Cell::new(0.0),
        max_scroll: Cell::new(0.0),
        hits: RefCell::new(Vec::new()),
        stats: Cell::new((0.0, 0.0)),
        last_cpu: Cell::new((0, 0)),
        narrow: Cell::new(false),
        overlay: Cell::new(false),
        drag: RefCell::new(None),
    }));
    unsafe {
        Rcustom_set_paint_callback(widget, Some(paint_cb), rail as *const Rail as *mut c_void);
        Rwidget_set_event_callback(widget, Some(event_cb), rail as *const Rail as *mut c_void);
    }
    RAIL.with(|r| *r.borrow_mut() = Some(rail));
    layout_space();
    if pinned() {
        rail.width.set(EXPANDED);
        crate::ui::set_attr(widget, "Width", &format!("{EXPANDED:.0}"));
    }
    rail.sample();
    crate::rt::every(1.0 / 60.0, move || {
        rail.tick();
        true
    });
    crate::rt::every(2.0, move || {
        forget_settings();
        rail.sample();
        unsafe { Rwidget_invalidate(widget) };
        true
    });
    crate::views::settings::local::widgets::add_hook(move |e| rail.follow(e));
    crate::views::hints::init();
    crate::rt::on_arg("rail.top", |k, _| {
        reorder(k, -100);
        changed();
    });
    crate::rt::on_arg("rail.bottom", |k, _| {
        reorder(k, 100);
        changed();
    });
    crate::rt::on_arg("rail.up", |k, _| {
        reorder(k, -1);
        changed();
    });
    crate::rt::on_arg("rail.down", |k, _| {
        reorder(k, 1);
        changed();
    });
    crate::rt::on_arg("rail.hide", |k, _| {
        if k == "agents" {
            return crate::views::toast("The Workspace stays on the menu");
        }
        let mut s = settings();
        let mut hidden: Vec<Value> = s["hidden"].as_array().cloned().unwrap_or_default();
        hidden.push(json!(k));
        s["hidden"] = json!(hidden);
        save(&s);
        changed();
        crate::views::toast("Hidden: right-click the logo to show it again");
    });
    crate::rt::on_arg("rail.show", |k, _| {
        let mut s = settings();
        let hidden: Vec<Value> = s["hidden"].as_array().cloned().unwrap_or_default().into_iter().filter(|v| v.as_str() != Some(k)).collect();
        s["hidden"] = json!(hidden);
        save(&s);
        changed();
    });
    crate::rt::on("rail.pin", || {
        let mut s = settings();
        s["pinned"] = json!(!pinned());
        save(&s);
        layout_space();
        changed();
    });
    crate::rt::on("rail.toggle", || {
        if let Some(r) = RAIL.with(|r| *r.borrow()) {
            set_overlay(r, !r.overlay.get());
        }
    });
    crate::rt::on("rail.reset", || {
        let p = pinned();
        save(&json!({"pinned": p}));
        changed();
    });
}

pub fn changed() {
    RAIL.with(|r| {
        if let Some(r) = *r.borrow() {
            unsafe { Rwidget_invalidate(r.widget) };
        }
    });
}

/// Badges from what the app knows: agents (your turn first, else working), Docker/Podman, Monitor alerts, Notes.
pub fn refresh_badges() {
    let agents = app::with(|a| a.agents.iter().map(|x| x.id()).collect::<Vec<_>>());
    let (mut working, mut waiting) = (0, 0);
    for id in &agents {
        match crate::views::workspace::status_label(id) {
            "working" => working += 1,
            "your turn" => waiting += 1,
            _ => {}
        }
    }
    if waiting > 0 {
        set_badge("agents", &waiting.to_string(), WARN);
    } else if working > 0 {
        set_badge("agents", &working.to_string(), GOOD);
    } else {
        set_badge("agents", "", GOOD);
    }
    let alerts = crate::views::services::linux::monitor::firing().len();
    set_badge("monitor", &if alerts > 0 { alerts.to_string() } else { String::new() }, BAD);
}
