//! What makes the interface feel alive, shared by every menu: Settings › Motion (Full, Reduced, Off), cards that rise
//! and glow under the pointer, skeleton placeholders while something loads, toasts with an Undo button, and buttons
//! that turn into a spinner while they work and a tick (or a cross) when it is done.
//!
//! Nothing here animates by itself for long: a spinner runs while its work runs, a skeleton until its content
//! comes. (An animation that never stops repaints the window: the terminal would lose its frame rate.)
use crate::app;
use crate::rt;
use crate::ui::{self, find};
use raven::*;
use serde_json::json;
use std::cell::RefCell;

pub const MODES: [(&str, &str); 3] = [("full", "Full"), ("reduced", "Reduced"), ("off", "Off")];

/// "full" (the default), "reduced" or "off".
pub fn mode() -> String {
    app::with(|a| a.setting_str("motion", "full"))
}

/// Breathing glows and other ornaments that move on their own: only with Full motion.
pub fn ornaments() -> bool {
    mode() == "full"
}

/// Applies the setting to Raven: Reduced keeps the transitions but quicker and without ornaments, Off makes every
/// change immediate.
pub fn apply() {
    let m = mode();
    unsafe {
        Rset_animations_enabled((m != "off") as i32);
        Rset_animation_speed(if m == "reduced" { 1.8 } else { 1.0 });
        Rborder_set_card_hover(1);
    }
    crate::views::workspace::fit_layout();
}

pub fn set_mode(m: &str) {
    app::with(|a| a.store.set_setting("motion", &json!(m)));
    apply();
}

// ---------- skeletons ----------

/// Placeholders of `rows` list items while they load: rounded bars with a light that sweeps across them.
pub fn skeleton_xml(rows: usize) -> String {
    let mut x = String::from(r#"<VBox Spacing="8" Slot.Padding="4,4">"#);
    for i in 0..rows.max(1) {
        // (lines of different lengths, as text would be)
        let w2 = [70, 55, 85, 62, 78][i % 5];
        x.push_str(&format!(
            r##"<Border Class="card" Padding="12,10"><VBox Spacing="8"><Border Background="#8090A022" CornerRadius="5" Height="12" Shimmer="true"/><HBox><Border Background="#8090A018" CornerRadius="5" Height="10" Shimmer="true" Slot.Fill="0.{w2}"/><Spacer Slot.Fill="0.{rest}"/></HBox></VBox></Border>"##,
            rest = 100 - w2
        ));
    }
    x.push_str("</VBox>");
    x
}

/// Fills `host` with skeleton rows (its content comes later and replaces them).
pub fn skeleton(host: Rid, rows: usize) {
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    ui::add_xml(host, &skeleton_xml(rows));
}

// ---------- toasts ----------

thread_local! {
    static UNDO: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
}

fn toast_widget() -> Rid {
    find(app::window(), "toast")
}

unsafe extern "C" fn undo_cb(_t: Rid, _d: *mut std::ffi::c_void) {
    if let Some(f) = UNDO.with(|u| u.borrow_mut().take()) {
        f();
    }
}

/// A message with an Undo button for some seconds: `undo` puts back what was just done (a deleted item).
pub fn toast_undo(text: &str, undo: impl FnOnce() + 'static) {
    toast_action(text, "\u{f0e2}  Undo", 6.0, undo);
}

/// A message with a button of its own for `seconds` (Undo, Download...).
pub fn toast_action(text: &str, label: &str, seconds: f64, action: impl FnOnce() + 'static) {
    let t = toast_widget();
    if t == R_INVALID_ID {
        return;
    }
    UNDO.with(|u| *u.borrow_mut() = Some(Box::new(action)));
    unsafe {
        Rtoast_set_action_text(t, cstr(label).as_ptr());
        Rtoast_set_action_callback(t, Some(undo_cb), std::ptr::null_mut());
        Rtoast_show_kind(t, cstr(text).as_ptr(), R_TOAST_INFO, seconds);
        // the next messages have no button (out of Replace mode for a moment: in it, this would also take the
        // button off the message just shown)
        let queue = Rtoast_get_queue(t);
        Rtoast_set_queue(t, R_TOAST_SEQUENCE);
        Rtoast_set_action_text(t, std::ptr::null());
        Rtoast_set_queue(t, queue);
    }
}

/// A message of success, with its icon.
pub fn toast_ok(text: &str) {
    let t = toast_widget();
    if t != R_INVALID_ID {
        unsafe { Rtoast_show_kind(t, cstr(text).as_ptr(), R_TOAST_SUCCESS, 2.8) };
    }
}

/// Deletes an item of a collection of the store, with Undo (it is put back as it was).
pub fn delete_with_undo(collection: &'static str, id: &str, what: &str, after: impl Fn() + Clone + 'static) {
    let Some(item) = app::with(|a| a.store.items(collection)).into_iter().find(|x| x["id"].as_str() == Some(id)) else { return };
    let idc = id.to_string();
    app::with(|a| a.store.delete(collection, &idc));
    after();
    let again = after.clone();
    toast_undo(&format!("{what} deleted"), move || {
        app::with(|a| a.store.put(collection, &idc, &item));
        again();
        toast_ok("Restored");
    });
}

// ---------- busy buttons ----------

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

/// A button that works: its text becomes a spinner and `working` ("Testing…") until `done` is called.
pub struct Busy {
    button: Rid,
    label: String,
    timer: Rid,
}

pub fn busy(button: Rid, working: &str) -> Busy {
    let label = ui::text_of(button);
    let w = working.to_string();
    let mut n = 0usize;
    let b = button;
    unsafe { Rwidget_set_enabled(button, 0) };
    ui::set_text(button, &format!("{}  {w}", SPIN[0]));
    let timer = rt::every(0.08, move || {
        if unsafe { Rwidget_is_valid(b) } == 0 {
            return false;
        }
        n += 1;
        ui::set_text(b, &format!("{}  {w}", SPIN[n % SPIN.len()]));
        true
    });
    Busy { button, label, timer }
}

impl Busy {
    /// The work ended: a tick (green) or a cross (red) for a moment, then the button as it was.
    pub fn done(self, ok: bool) {
        rt::cancel(self.timer);
        let b = self.button;
        if unsafe { Rwidget_is_valid(b) } == 0 {
            return;
        }
        ui::set_text(b, if ok { "\u{f00c}  Done" } else { "\u{f00d}  Failed" });
        let label = self.label.clone();
        rt::later(if crate::views::motion::mode() == "off" { 0.6 } else { 1.2 }, move || {
            if unsafe { Rwidget_is_valid(b) } != 0 {
                ui::set_text(b, &label);
                unsafe { Rwidget_set_enabled(b, 1) };
            }
        });
    }
}

/// The cards inside `root` (the first ones, in reading order) fly in one after the other (Full and Reduced motion).
pub fn stagger(root: Rid) {
    if root == R_INVALID_ID || mode() == "off" {
        return;
    }
    let card = cstr("card");
    let mut queue = std::collections::VecDeque::from([(root, 0)]);
    let mut found = 0;
    while let Some((w, depth)) = queue.pop_front() {
        if found >= 18 || depth > 9 {
            break;
        }
        let is_card = unsafe { Rwidget_has_class(w, card.as_ptr()) } != 0;
        if is_card && w != root {
            let delay = if mode() == "reduced" { 0.0 } else { found as f32 * 0.03 };
            unsafe { Rwidget_play_transition(w, R_TRANSITION_FLY_UP, delay) };
            found += 1;
            continue;
        }
        let n = unsafe { Rwidget_get_child_count(w) };
        for i in 0..n {
            queue.push_back((unsafe { Rwidget_get_child(w, i) }, depth + 1));
        }
    }
}

pub fn init() {
    apply();
    rt::on_arg("motion.set", |m, _| set_mode(m));
}

#[cfg(test)]
mod tests {
    #[test]
    fn skeletons_have_the_rows_asked() {
        let x = super::skeleton_xml(3);
        assert_eq!(x.matches(r#"Class="card""#).count(), 3);
        assert!(x.contains(r#"Shimmer="true""#));
    }
}
