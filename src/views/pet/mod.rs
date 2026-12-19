//! The desktop pet: the ape of ui/pet/pet.json, which shows how the agents do (brain.rs), says when one finished, and
//! walks around a little. It floats over the desktop in a window of its own where the compositor lets an app place
//! one (wlr-layer-shell: niri, Hyprland, Sway, KDE; Raven's R_WINDOW_OVERLAY), else over the content of the main
//! window (GNOME, X11). Dragged to its place, which is kept per monitor as a share of the free space; Settings >
//! Virtual pet has the rest. The phone has the same pet in Dart (mobile/flutter/lib/pet).
mod art;
mod brain;

use crate::app;
use crate::rt;
use crate::ui::{self, find};
use art::{Art, Pose};
use brain::{Brain, Bubble, Mood, Seen};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::ffi::c_void;

/// Room for the bubble above (or under) the pet, and the least width of its box.
const BUBBLE_H: f32 = 50.0;
const BOX_W: f32 = 270.0;
const WALK_SPEED: f32 = 55.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub on: bool,
    /// over the desktop (where that can be), else in the main window
    pub desktop: bool,
    pub size: f32,
    /// the connector of its monitor, "" for the compositor's choice
    pub monitor: String,
    pub walk: bool,
    pub bubbles: bool,
}

impl Config {
    fn read(v: &Value) -> Config {
        Config {
            on: v["on"].as_bool().unwrap_or(true),
            desktop: v["desktop"].as_bool().unwrap_or(true),
            size: (v["size"].as_f64().unwrap_or(110.0) as f32).clamp(56.0, 240.0),
            monitor: v["monitor"].as_str().unwrap_or("").to_string(),
            walk: v["walk"].as_bool().unwrap_or(true),
            bubbles: v["bubbles"].as_bool().unwrap_or(true),
        }
    }
}

struct Pet {
    cfg: Config,
    art: Art,
    brain: Brain,
    /// its own window (R_INVALID_ID: in the main window)
    window: Rid,
    canvas: Rid,
    /// the size of the monitor (or of the main window)
    area: (f32, f32),
    /// the top left corner of the pet in the area, and of its box
    pos: (f32, f32),
    origin: (f32, f32),
    under: bool,
    home: (f32, f32),
    mood: Mood,
    pose: Pose,
    bubble: Option<Bubble>,
    /// where the hand holds it: the pointer, less the pet's corner (both in the area)
    grab: Option<(f32, f32)>,
    press: (f32, f32),
    frame: Frame,
    moved: bool,
    pending: Option<(f32, f32)>,
    walk_to: Option<f32>,
    next_walk: f64,
    next_blink: f64,
    next_look: f64,
    last: f64,
    generation: u32,
}

thread_local! {
    static PET: RefCell<Option<Pet>> = const { RefCell::new(None) };
    static GENERATION: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn now() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

/// A number in 0..1, different enough each time.
fn chance() -> f32 {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    (n / 1000 % 997) as f32 / 997.0
}

fn saved() -> Value {
    app::with(|a| a.store.setting("pet")).unwrap_or_else(|| json!({}))
}

pub fn config() -> Config {
    Config::read(&saved())
}

/// Changes one key of the setting and shows the pet anew.
pub fn set(key: &str, value: Value) {
    let mut v = saved();
    if !v.is_object() {
        v = json!({});
    }
    v[key] = value;
    app::with(|a| a.store.set_setting("pet", &v));
    start();
}

pub fn can_float() -> bool {
    unsafe { Roverlay_supported() != 0 }
}

/// The connectors of the monitors ("DP-1").
pub fn monitors() -> Vec<String> {
    unsafe { (0..Roverlay_get_monitor_count()).map(|i| std::ffi::CStr::from_ptr(Roverlay_get_monitor_name(i)).to_string_lossy().into_owned()).filter(|n| !n.is_empty()).collect() }
}

fn place_key(cfg: &Config, floating: bool) -> String {
    match (floating, cfg.monitor.is_empty()) {
        (false, _) => "window".into(),
        (true, true) => "auto".into(),
        (true, false) => cfg.monitor.clone(),
    }
}

/// Its place on the current monitor, as shares of the free space (0, 0: top left; 1, 1: bottom right).
fn home_of(v: &Value, key: &str) -> (f32, f32) {
    let p = &v["places"][key];
    let at = |i: usize| p[i].as_f64().map(|f| (f as f32).clamp(0.0, 1.0));
    (at(0).unwrap_or(0.98), at(1).unwrap_or(0.97))
}

/// Puts the pet at a corner ("tl", "tr", "bl", "br") of its monitor.
pub fn corner(which: &str) {
    let p = ((if which.ends_with('l') { 0.02 } else { 0.98 }), (if which.starts_with('t') { 0.03 } else { 0.97 }));
    save_home(p);
    with(|pet| {
        pet.home = p;
        pet.walk_to = None;
        pet.go_home();
    });
}

fn save_home(p: (f32, f32)) {
    let cfg = config();
    let floating = cfg.desktop && can_float();
    let mut v = saved();
    if !v["places"].is_object() {
        v["places"] = json!({});
    }
    v["places"][place_key(&cfg, floating)] = json!([p.0, p.1]);
    app::with(|a| a.store.set_setting("pet", &v));
}

fn with<R>(f: impl FnOnce(&mut Pet) -> R) -> Option<R> {
    PET.with(|p| p.borrow_mut().as_mut().map(f))
}

fn stop() {
    if let Some(pet) = PET.with(|p| p.borrow_mut().take()) {
        unsafe {
            if pet.window != R_INVALID_ID {
                Rwindow_destroy(pet.window);
            } else {
                Rcustom_set_paint_callback(pet.canvas, None, std::ptr::null_mut());
                Rwidget_set_event_callback(pet.canvas, None, std::ptr::null_mut());
                Rwidget_set_visibility(pet.canvas, R_COLLAPSED);
            }
        }
    }
}

pub fn init() {
    start();
}

/// Shows the pet as the settings say (or takes it away).
pub fn start() {
    stop();
    let cfg = config();
    let generation = GENERATION.with(|g| {
        g.set(g.get().wrapping_add(1));
        g.get()
    });
    if !cfg.on {
        return;
    }
    let file = crate::ui_dir().join("pet/pet.json");
    let Some(art) = std::fs::read_to_string(&file).ok().and_then(|j| Art::load(&j)) else {
        eprintln!("neximus: the pet's drawing could not be read ({})", file.display());
        return;
    };
    let floating = cfg.desktop && can_float();
    let (bw, bh) = box_size(&art, cfg.size);
    let (window, canvas) = unsafe {
        if floating {
            let win = Rwindow_create(cstr("Neximus pet").as_ptr(), bw as i32, bh as i32, (R_WINDOW_OVERLAY | R_WINDOW_TRANSPARENT | R_WINDOW_HIDDEN) as u32);
            if win == R_INVALID_ID {
                return;
            }
            Rwindow_set_clear_color(win, 0.0, 0.0, 0.0, 0.0);
            let xml = r#"<Custom Name="pet"/>"#;
            let canvas = Rwidget_create_from_xml(xml.as_ptr() as *const _, xml.len());
            Rwindow_set_content(win, canvas);
            Roverlay_set_monitor(win, cstr(&cfg.monitor).as_ptr());
            (win, canvas)
        } else {
            let canvas = find(app::window(), "pet");
            if canvas == R_INVALID_ID {
                return;
            }
            ui::set_attr(canvas, "Width", &format!("{bw}"));
            ui::set_attr(canvas, "Height", &format!("{bh}"));
            Rwidget_set_visibility(canvas, R_VISIBLE);
            (R_INVALID_ID, canvas)
        }
    };
    let t = now();
    let home = home_of(&saved(), &place_key(&cfg, floating));
    let mut brain = Brain::default();
    brain.touch(t);
    let mut pet = Pet {
        cfg, art, brain, window, canvas, home, generation,
        area: (0.0, 0.0),
        pos: (0.0, 0.0),
        origin: (f32::NAN, f32::NAN),
        under: false,
        mood: Mood::Idle,
        pose: Pose { lids: 1.0, ..Default::default() },
        bubble: None,
        grab: None,
        press: (0.0, 0.0),
        frame: Frame::new(),
        moved: false,
        pending: None,
        walk_to: None,
        next_walk: t + 20.0,
        next_blink: t + 2.0,
        next_look: 0.0,
        last: t,
    };
    pet.measure();
    unsafe {
        Rcustom_set_paint_callback(canvas, Some(paint_cb), std::ptr::null_mut());
        Rwidget_set_event_callback(canvas, Some(event_cb), std::ptr::null_mut());
        Rwidget_set_cursor(canvas, R_CURSOR_HAND);
    }
    PET.with(|p| *p.borrow_mut() = Some(pet));
    if floating {
        unsafe { Rwindow_show(window) };
    }
    tick(generation);
}

fn box_size(art: &Art, size: f32) -> (f32, f32) {
    (BOX_W.max(size * 1.15).round(), (art.height(size) * 1.1 + BUBBLE_H).round())
}

impl Pet {
    /// The pointer of an event in the area: the window's own place added.
    fn pointer(&mut self, e: &REvent) -> (f32, f32) {
        if self.window == R_INVALID_ID {
            return (e.x, e.y);
        }
        let (mut x, mut y) = (0, 0);
        unsafe { Rwindow_get_position(self.window, &mut x, &mut y) };
        self.frame.pointer((e.x, e.y), (x as f32, y as f32), self.grab.is_some())
    }

    fn height(&self) -> f32 {
        self.art.height(self.cfg.size)
    }

    fn free(&self) -> (f32, f32) {
        ((self.area.0 - self.cfg.size).max(0.0), (self.area.1 - self.height()).max(0.0))
    }

    /// The monitor's size (it may be known only once the window is on it, and it may change).
    fn measure(&mut self) {
        let (mut w, mut h) = (0, 0);
        unsafe {
            if self.window != R_INVALID_ID {
                if Roverlay_get_monitor_size(self.window, &mut w, &mut h) == 0 {
                    return;
                }
            } else {
                Rwindow_get_size(app::window(), &mut w, &mut h);
            }
        }
        let area = (w as f32, h as f32);
        if area != self.area {
            self.area = area;
            self.walk_to = None;
            self.go_home();
        }
    }

    fn go_home(&mut self) {
        let f = self.free();
        self.pos = (f.0 * self.home.0, f.1 * self.home.1);
        self.place();
    }

    /// Puts the box around the pet: centred on it, within the monitor, the bubble above it or under it.
    fn place(&mut self) {
        if self.area.0 <= 0.0 {
            return;
        }
        let f = self.free();
        self.pos = (self.pos.0.clamp(0.0, f.0), self.pos.1.clamp(0.0, f.1));
        let (bw, _) = box_size(&self.art, self.cfg.size);
        let lift = self.height() * 0.1;
        self.under = self.pos.1 < BUBBLE_H + lift;
        let x = (self.pos.0 + self.cfg.size / 2.0 - bw / 2.0).clamp(0.0, (self.area.0 - bw).max(0.0)).round();
        let y = (self.pos.1 - if self.under { 0.0 } else { BUBBLE_H + lift }).round();
        if (x, y) != self.origin {
            self.origin = (x, y);
            if self.window != R_INVALID_ID {
                unsafe { Rwindow_set_position(self.window, x as i32, y as i32) };
            } else {
                ui::set_attr(self.canvas, "Slot.Padding", &format!("{x},{y},0,0"));
            }
        }
        self.input();
    }

    /// Only the pet (and its bubble) takes the mouse.
    fn input(&self) {
        if self.window == R_INVALID_ID {
            return;
        }
        let (bw, bh) = box_size(&self.art, self.cfg.size);
        let (x, y) = (self.pos.0 - self.origin.0, self.pos.1 - self.origin.1);
        let (x, y, w, h) = if self.bubble.is_some() { (0.0, 0.0, bw, bh) } else { (x, y, self.cfg.size, self.height()) };
        unsafe { Roverlay_set_input_rect(self.window, x as i32, y as i32, w as i32, h as i32) };
    }

    /// One step; returns the seconds until the next one.
    fn step(&mut self, t: f64, agents: &[Seen], watched: Option<&str>) -> f64 {
        let dt = (t - self.last).min(0.1) as f32;
        self.last = t;
        self.measure();
        self.brain.look(t, agents, watched);
        let mood = if self.grab.is_some() && self.moved { Mood::Drag } else { self.brain.mood(t) };
        let bubble = self.brain.bubble(t).filter(|_| self.cfg.bubbles);
        let mut dirty = mood != self.mood || bubble != self.bubble;
        self.mood = mood;
        if bubble != self.bubble {
            self.bubble = bubble;
            self.input();
        }
        // the hand moved: follow it, once per frame
        if let (Some(g), Some(m)) = (self.grab, self.pending.take()) {
            self.pos = (m.0 - g.0, m.1 - g.1);
            self.place();
            dirty = true;
        }
        // a walk along its edge, when there is nothing to tell
        if self.cfg.walk && mood == Mood::Idle && self.grab.is_none() && self.bubble.is_none() {
            match self.walk_to {
                None if t >= self.next_walk => {
                    let free = self.free().0;
                    self.walk_to = Some((self.home.0 + (chance() - 0.5) * 0.5).clamp(0.0, 1.0) * free);
                }
                Some(to) => {
                    let left = to - self.pos.0;
                    let stride = WALK_SPEED * dt;
                    self.pose.look = (left.signum(), 0.0);
                    self.pose.hop = (t as f32 * 7.0).sin().abs() * 0.5;
                    if left.abs() <= stride {
                        self.pos.0 = to;
                        self.walk_to = None;
                        self.pose.look = (0.0, 0.0);
                        self.next_walk = t + 25.0 + chance() as f64 * 45.0;
                    } else {
                        self.pos.0 += stride * left.signum();
                    }
                    self.place();
                    dirty = true;
                }
                _ => {}
            }
        } else if self.walk_to.take().is_some() {
            self.next_walk = t + 25.0;
        }
        if self.walk_to.is_none() && self.pose.hop > 0.0 {
            self.pose.hop = (self.pose.hop - dt * 3.0).max(0.0);
            dirty = true;
        }
        // blinks, and a look around now and then
        let lids = self.pose.lids;
        if t >= self.next_blink + 0.18 {
            self.pose.lids = 1.0;
            self.next_blink = t + 2.5 + chance() as f64 * 4.0;
        } else if t >= self.next_blink {
            self.pose.lids = (((t - self.next_blink) / 0.09 - 1.0).abs() as f32).min(1.0);
        }
        dirty |= lids != self.pose.lids;
        if t >= self.next_look && self.walk_to.is_none() && self.grab.is_none() {
            let was = self.pose.look;
            self.pose.look = if chance() < 0.5 { (0.0, 0.0) } else { (chance() * 2.0 - 1.0, chance() - 0.4) };
            self.next_look = t + 3.0 + chance() as f64 * 4.0;
            dirty |= was != self.pose.look;
        }
        let lively = !matches!(mood, Mood::Idle | Mood::Sleep | Mood::Waiting);
        let moving = self.grab.is_some() || self.walk_to.is_some() || self.pose.hop > 0.0;
        // at rest it keeps still (a frame now and then), so that it costs next to nothing
        let wait = if self.grab.is_some() {
            1.0 / 60.0
        } else if lively || moving || (t >= self.next_blink - 0.02) {
            1.0 / 30.0
        } else if mood == Mood::Idle {
            (self.next_blink - t).clamp(0.02, 0.25)
        } else {
            0.1
        };
        if lively || moving || mood != Mood::Idle {
            self.pose.t = t as f32;
            dirty = true;
        }
        if dirty {
            unsafe { Rwidget_invalidate(self.canvas) };
        }
        wait
    }

    fn paint(&self, p: *mut RPainter) {
        let (x, y) = (self.pos.0 - self.origin.0, self.pos.1 - self.origin.1);
        self.art.paint(p, x, y, self.cfg.size, self.mood, &self.pose);
        let Some(b) = &self.bubble else { return };
        let (bw, bh) = box_size(&self.art, self.cfg.size);
        let text = cstr(&b.text);
        let (mut tw, mut th) = (0.0, 0.0);
        unsafe { Rfont_measure_text(R_INVALID_ID, 13.0, text.as_ptr(), &mut tw, &mut th) };
        let w = (tw + 26.0).min(bw);
        let cx = x + self.cfg.size / 2.0;
        let bx = (cx - w / 2.0).clamp(0.0, bw - w);
        let by = if self.under { bh - 42.0 } else { 4.0 };
        unsafe {
            let (tip, base) = if self.under { (by - 7.0, by + 1.0) } else { (by + 39.0, by + 31.0) };
            Rdraw_rect(p, bx, by, w, 32.0, 12.0, 0.106, 0.145, 0.200, 0.96);
            Rdraw_triangle(p, cx - 7.0, base, cx + 7.0, base, cx, tip, 0.106, 0.145, 0.200, 0.96);
            Rdraw_rect_outline(p, bx, by, w, 32.0, 12.0, 1.0, 0.36, 0.46, 0.85, 0.6);
            Rdraw_text(p, R_INVALID_ID, 13.0, bx + 13.0, by + 16.0 - th / 2.0, text.as_ptr(), 0.95, 0.96, 0.99, 1.0);
        }
    }
}

/// Where the pointer is while a button is held, for a window that moves under it. Pointer events are relative to the
/// window, but compositors do not agree on which place of it: niri and Sway keep the one it had when the button went
/// down, Hyprland and KDE use the one it has now. Both readings are followed, and the one whose pointer moves
/// smoothly is right (the other jumps by each move of the window); the desktop's name is only the first guess.
struct Frame {
    start: (f32, f32),
    /// the last two pointers by each reading: kept place, present place
    last: [[(f32, f32); 2]; 2],
    seen: u32,
    /// how much each reading jumped
    rough: [f32; 2],
    live: bool,
}

impl Frame {
    fn new() -> Frame {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
        let live = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() || desktop.contains("kde") || desktop.contains("hyprland");
        Frame { start: (0.0, 0.0), last: [[(0.0, 0.0); 2]; 2], seen: 0, rough: [0.0; 2], live }
    }

    fn pointer(&mut self, at: (f32, f32), window: (f32, f32), held: bool) -> (f32, f32) {
        if !held {
            self.start = window;
            self.seen = 0;
        }
        let read = [(at.0 + self.start.0, at.1 + self.start.1), (at.0 + window.0, at.1 + window.1)];
        for i in 0..2 {
            let [b, a] = self.last[i];
            if self.seen >= 2 {
                // against the pointer going on as it did
                self.rough[i] = self.rough[i] * 0.9 + (read[i].0 - 2.0 * b.0 + a.0).hypot(read[i].1 - 2.0 * b.1 + a.1);
            }
            self.last[i] = [read[i], b];
        }
        self.seen += 1;
        let (kept, live) = (self.rough[0], self.rough[1]);
        if kept.max(live) > 12.0 && (kept > live * 2.0 || live > kept * 2.0) {
            self.live = live < kept;
        }
        read[self.live as usize]
    }
}

fn agents() -> Vec<Seen> {
    let list = app::with(|a| a.agents.iter().map(|x| (x.id(), x.name())).collect::<Vec<_>>());
    list.into_iter().map(|(id, name)| Seen { status: crate::views::workspace::status_label(&id), id, name }).collect()
}

fn tick(generation: u32) {
    // a new pet took its place: this clock ends
    if GENERATION.with(|g| g.get()) != generation {
        return;
    }
    let seen = agents();
    let watched = (unsafe { Rwindow_is_active(app::window()) } != 0).then(crate::views::workspace::open_agent).flatten();
    let Some(wait) = with(|p| (p.generation == generation).then(|| p.step(now(), &seen, watched.as_deref()))).flatten() else { return };
    rt::later(wait, move || tick(generation));
}

unsafe extern "C" fn paint_cb(_w: Rid, painter: *mut RPainter, _width: f32, _height: f32, _d: *mut c_void) {
    PET.with(|p| {
        if let Ok(p) = p.try_borrow() {
            if let Some(pet) = p.as_ref() {
                pet.paint(painter);
            }
        }
    });
}

unsafe extern "C" fn event_cb(_w: Rid, event: *const REvent, _d: *mut c_void) -> i32 {
    let e = &*event;
    let t = now();
    let mut open: Option<Option<String>> = None;
    let mut place = None;
    let taken = with(|p| match e.type_ {
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT => {
            Rwidget_capture_mouse(p.canvas);
            p.grab = None;
            let at = p.pointer(e);
            p.grab = Some((at.0 - p.pos.0, at.1 - p.pos.1));
            p.press = at;
            p.moved = false;
            p.walk_to = None;
            p.brain.touch(t);
            1
        }
        R_EVENT_MOUSE_DOWN => {
            rt::later(0.0, || {
                crate::tray::show_window();
                crate::show_view("settings");
            });
            1
        }
        R_EVENT_MOUSE_MOVE => {
            if p.grab.is_some() {
                let at = p.pointer(e);
                if p.moved || (at.0 - p.press.0).hypot(at.1 - p.press.1) > 4.0 {
                    p.moved = true;
                    p.pending = Some(at);
                }
            } else {
                // it looks at the pointer
                let (cx, cy) = (p.pos.0 - p.origin.0 + p.cfg.size / 2.0, p.pos.1 - p.origin.1 + p.height() / 2.0);
                p.pose.look = (((e.local_x - cx) / p.cfg.size * 2.0).clamp(-1.0, 1.0), ((e.local_y - cy) / p.cfg.size * 2.0).clamp(-1.0, 1.0));
                p.next_look = t + 2.0;
                Rwidget_invalidate(p.canvas);
            }
            1
        }
        R_EVENT_MOUSE_UP if p.grab.is_some() => {
            let at = p.pointer(e);
            let g = p.grab.take().unwrap_or_default();
            Rwidget_release_mouse(p.canvas);
            p.pending = None;
            if p.moved {
                p.pos = (at.0 - g.0, at.1 - g.1);
                p.place();
                let f = p.free();
                p.home = (if f.0 > 0.0 { p.pos.0 / f.0 } else { 0.0 }, if f.1 > 0.0 { p.pos.1 / f.1 } else { 0.0 });
                p.next_walk = t + 25.0;
                place = Some(p.home);
            } else {
                open = Some(None);
            }
            p.moved = false;
            1
        }
        _ => 0,
    })
    .unwrap_or(0);
    if let Some(h) = place {
        save_home(h);
    }
    if open.is_some() {
        let seen = agents();
        open = with(|p| {
            let target = p.brain.target(&seen);
            p.brain.dismiss();
            if target.is_none() {
                p.brain.love(t);
            }
            target
        });
        if let Some(Some(id)) = open {
            // (after the event: the window may be made anew)
            rt::later(0.0, move || {
                crate::tray::show_window();
                crate::show_view("agents");
                crate::views::workspace::open(&id, 0);
            });
        }
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_and_limits() {
        let c = Config::read(&json!({}));
        assert!(c.on && c.desktop && c.walk && c.bubbles);
        assert_eq!(Config::read(&json!({"size": 9999})).size, 240.0);
        assert!(!Config::read(&json!({"on": false})).on);
    }

    /// A drag at 10 px per event while the window follows two events late, as each kind of compositor tells it,
    /// starting from the wrong guess.
    #[test]
    fn finds_how_the_compositor_counts() {
        for live in [false, true] {
            let mut f = Frame::new();
            f.live = !live;
            let mut window = vec![(100.0, 100.0)];
            f.pointer((20.0, 20.0), window[0], false);
            let mut off = 0.0;
            for i in 1..60 {
                let truth = (120.0 + i as f32 * 10.0, 120.0 + (i as f32 * 0.4).sin() * 20.0);
                let now = window[window.len().saturating_sub(3)];
                let base = if live { now } else { (100.0, 100.0) };
                let p = f.pointer((truth.0 - base.0, truth.1 - base.1), now, true);
                off = (p.0 - truth.0).hypot(p.1 - truth.1);
                window.push((p.0 - 20.0, p.1 - 20.0));
            }
            assert!(off < 0.01, "live {live}: off by {off}");
        }
    }

    #[test]
    fn a_place_per_monitor() {
        let v = json!({"places": {"DP-1": [0.1, 0.2], "window": [5, -1]}});
        assert_eq!(home_of(&v, "DP-1"), (0.1, 0.2));
        assert_eq!(home_of(&v, "window"), (1.0, 0.0));
        assert_eq!(home_of(&v, "HDMI-A-1"), (0.98, 0.97));
    }
}
