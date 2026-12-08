//! What makes the rows of the System menus answer the pointer: a right-click menu on each row (the same actions as
//! its buttons; a long press on a touch screen), quick actions that show while the pointer is over the row (not on
//! a phone-size window, which has no hover and no room: the long press opens the same actions), a right-click menu on the rows of a `Table`, and buttons that spin while their work runs even when the
//! menu draws them again meanwhile (`busy`: the button is found again by its name).
use crate::app;
use crate::rt;
use crate::ui::{self, find};
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;

/// (label, action) items of a right-click menu; ("-", "") is a separator, an empty action a greyed item.
pub type Items = Vec<(String, String)>;
pub type MenuFn = Rc<dyn Fn(&str) -> Items>;

pub fn sep() -> (String, String) {
    ("-".into(), String::new())
}

pub fn item(label: &str, action: impl Into<String>) -> (String, String) {
    (label.to_string(), action.into())
}

/// Opens a menu of `items` at a point of the window.
pub fn open_menu(items: &Items, x: f32, y: f32) {
    if items.is_empty() {
        return;
    }
    let v: Vec<(&str, String)> = items.iter().map(|(l, a)| (l.as_str(), a.clone())).collect();
    ui::context_menu(app::window(), x, y, &v);
}

/// The same at the pointer.
pub fn menu_at_pointer(items: &Items) {
    let (mut x, mut y) = (0.0f32, 0.0f32);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    open_menu(items, x, y);
}

// ---------- rows (cards built from XML) ----------

struct Row {
    key: String,
    quick: Rid,
    menu: MenuFn,
    prefix: String,
}

type ClickFn = Rc<dyn Fn(&str, &REvent) -> bool>;

thread_local! {
    static ROWS: RefCell<HashMap<Rid, Row>> = RefCell::new(HashMap::new());
    /// a left click on a row of a prefix (bulk selection: src/views/bulk.rs `card_click`), not on its controls
    static CLICKS: RefCell<HashMap<String, ClickFn>> = RefCell::new(HashMap::new());
    static TABLES: RefCell<HashMap<Rid, Rc<dyn Fn(i32) -> Items>>> = RefCell::new(HashMap::new());
}

fn touch() -> bool {
    crate::views::responsive::narrow()
}

unsafe extern "C" fn row_event(w: Rid, e: *const REvent, _d: *mut c_void) -> c_int {
    let Some(e) = e.as_ref() else { return 0 };
    let info = ROWS.with(|r| r.borrow().get(&w).map(|r| (r.key.clone(), r.quick, r.menu.clone(), r.prefix.clone())));
    let Some((key, quick, menu, prefix)) = info else { return 0 };
    match e.type_ {
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT && e.clicks < 2 && !crate::remote::lively::on_control(e.target, w) => {
            let f = CLICKS.with(|c| c.borrow().get(&prefix).cloned());
            match f {
                Some(f) if f(&key, e) => 1,
                _ => 0,
            }
        }
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_RIGHT => {
            let (x, y) = (e.x, e.y);
            // after this event: the menu's actions may draw the rows again
            rt::later(0.0, move || open_menu(&menu(&key), x, y));
            1
        }
        R_EVENT_MOUSE_ENTER if quick != R_INVALID_ID => {
            if Rwidget_is_valid(quick) != 0 && !touch() {
                Rwidget_set_visibility(quick, R_VISIBLE);
            }
            0
        }
        R_EVENT_MOUSE_LEAVE if quick != R_INVALID_ID => {
            if Rwidget_is_valid(quick) != 0 && !touch() {
                Rwidget_set_visibility(quick, R_HIDDEN);
            }
            0
        }
        _ => 0,
    }
}

/// What the hook of a row wired by `wire_rows` does with an event (for a hook that takes the row's place and passes
/// on what it does not use: src/views/bulk.rs).
pub fn row_event_of(w: Rid, e: &REvent) -> bool {
    unsafe { row_event(w, e, std::ptr::null_mut()) != 0 }
}

fn walk(w: Rid, out: &mut Vec<(Rid, String)>, prefix: &str, depth: usize) {
    if w == R_INVALID_ID || depth > 24 {
        return;
    }
    let name = unsafe { text(Rwidget_get_name(w)) };
    if let Some(key) = name.strip_prefix(prefix) {
        if !key.ends_with("~q") {
            out.push((w, key.to_string()));
        }
    }
    let n = unsafe { Rwidget_get_child_count(w) };
    for i in 0..n {
        walk(unsafe { Rwidget_get_child(w, i) }, out, prefix, depth + 1);
    }
}

/// Wires the rows under `root` named `{prefix}{key}`: a right-click opens `menu(key)`; their child named
/// `{prefix}{key}~q` (the quick actions, drawn `Visibility="Hidden"`) shows while the pointer is over the row.
/// Call it after each drawing of the rows.
pub fn wire_rows(root: Rid, prefix: &str, menu: impl Fn(&str) -> Items + 'static) {
    if root == R_INVALID_ID {
        return;
    }
    let menu: MenuFn = Rc::new(menu);
    let mut rows = Vec::new();
    walk(root, &mut rows, prefix, 0);
    let always = touch();
    ROWS.with(|r| {
        let mut r = r.borrow_mut();
        // rows drawn before are gone
        r.retain(|w, _| unsafe { Rwidget_is_valid(*w) } != 0);
        for (w, key) in rows {
            let quick = find(w, &format!("{prefix}{key}~q"));
            if quick != R_INVALID_ID && always {
                unsafe { Rwidget_set_visibility(quick, R_COLLAPSED) };
            }
            unsafe { Rwidget_set_event_callback(w, Some(row_event), std::ptr::null_mut()) };
            r.insert(w, Row { key, quick, menu: menu.clone(), prefix: prefix.to_string() });
        }
    });
}

/// A left click on a row of `prefix` (not on one of its buttons): `f(key, event)` returns true when it took the
/// click. For the bulk selection: `rowfx::row_click("cron.r:", |k, e| bulk::card_click("cron.jobs", k)(e))`.
pub fn row_click(prefix: &str, f: impl Fn(&str, &REvent) -> bool + 'static) {
    CLICKS.with(|c| c.borrow_mut().insert(prefix.to_string(), Rc::new(f)));
}

/// The quick actions of a row: buttons that show while the pointer is over it (none on a phone).
pub fn quick_xml(prefix: &str, key: &str, buttons: &str) -> String {
    quick_xml_at(prefix, key, buttons, "Center")
}

/// The same, aligned `valign` (Top beside buttons that sit at the top of a tall row).
pub fn quick_xml_at(prefix: &str, key: &str, buttons: &str, valign: &str) -> String {
    format!(r#"<HBox Name="{prefix}{}~q" Spacing="2" Visibility="{}" Slot.VAlign="{valign}">{buttons}</HBox>"#, ui::esc(key), if touch() { "Collapsed" } else { "Hidden" })
}

/// A small flat icon button for the quick actions.
pub fn quick_button(icon: &str, tip: &str, action: &str) -> String {
    format!(r#"<Button Text="{icon}" Style="Flat" Tooltip="{}" OnClicked="{}"/>"#, ui::esc(tip), ui::esc(action))
}

// ---------- tables ----------

unsafe extern "C" fn table_event(table: Rid, e: *const REvent, _d: *mut c_void) -> c_int {
    let Some(e) = e.as_ref() else { return 0 };
    if e.type_ != R_EVENT_MOUSE_DOWN || e.button != R_MOUSE_RIGHT {
        return 0;
    }
    let Some(menu) = TABLES.with(|t| t.borrow().get(&table).cloned()) else { return 0 };
    let (x, y) = (e.x, e.y);
    rt::later(0.0, move || {
        // the row under the pointer is selected as a left click would (the table tells no row from a point)
        let win = app::window();
        unsafe {
            Rwindow_inject_mouse_move(win, x, y);
            Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
            Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
        }
        let row = unsafe { Rtable_get_selected(table) };
        if row >= 0 {
            open_menu(&menu(row), x, y);
        }
    });
    1
}

/// What the right-click hook of `table_menu` does with an event (false for a table without one), for a hook that
/// takes its place (src/views/bulk.rs).
pub fn table_event_of(table: Rid, e: &REvent) -> bool {
    unsafe { table_event(table, e, std::ptr::null_mut()) != 0 }
}

/// A right-click on a row of `table` selects it and opens `menu(row)`.
pub fn table_menu(table: Rid, menu: impl Fn(i32) -> Items + 'static) {
    if table == R_INVALID_ID {
        return;
    }
    TABLES.with(|t| t.borrow_mut().insert(table, Rc::new(menu)));
    unsafe { Rwidget_set_event_callback(table, Some(table_event), std::ptr::null_mut()) };
}

// ---------- busy buttons ----------

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

/// A button that works: found by its name under `scope` each time (the menu may draw it again meanwhile), it shows
/// a spinner and `working` until `done`, then a tick or a cross for a moment.
pub struct Busy {
    scope: Rid,
    name: String,
    label: String,
    timer: Rid,
}

fn named(scope: Rid, name: &str) -> Rid {
    let s = if scope == R_INVALID_ID || unsafe { Rwidget_is_valid(scope) } == 0 { app::window() } else { scope };
    find(s, name)
}

fn spinning(t: &str) -> bool {
    SPIN.iter().any(|s| t.starts_with(s)) || t.starts_with('\u{f00c}') || t.starts_with('\u{f00d}')
}

pub fn busy(scope: Rid, name: &str, working: &str) -> Busy {
    let b = named(scope, name);
    let label = if b != R_INVALID_ID { ui::text_of(b) } else { String::new() };
    let (n2, w) = (name.to_string(), working.to_string());
    let mut i = 0usize;
    let paint = move |i: usize| {
        let b = named(scope, &n2);
        if b != R_INVALID_ID {
            ui::set_text(b, &format!("{}  {w}", SPIN[i % SPIN.len()]));
            unsafe { Rwidget_set_enabled(b, 0) };
        }
    };
    paint(0);
    let timer = if crate::views::motion::mode() == "off" {
        R_INVALID_ID
    } else {
        rt::every(0.08, move || {
            i += 1;
            paint(i);
            true
        })
    };
    Busy { scope, name: name.to_string(), label, timer }
}

impl Busy {
    /// The work ended: a tick (or a cross) for a moment, then the button as the menu draws it.
    pub fn done(self, ok: bool) {
        rt::cancel(self.timer);
        let b = named(self.scope, &self.name);
        if b == R_INVALID_ID {
            return;
        }
        // drawn again meanwhile: its own text is the one to go back to
        let now = ui::text_of(b);
        let label = if now.is_empty() || spinning(&now) { self.label.clone() } else { now };
        let mark = if ok { "\u{f00c}  Done" } else { "\u{f00d}  Failed" };
        ui::set_text(b, mark);
        let (scope, name) = (self.scope, self.name.clone());
        rt::later(if crate::views::motion::mode() == "off" { 0.6 } else { 1.2 }, move || {
            let b = named(scope, &name);
            if b != R_INVALID_ID && ui::text_of(b) == mark {
                ui::set_text(b, &label);
                unsafe { Rwidget_set_enabled(b, 1) };
            }
        });
    }
}

thread_local! {
    static SPINNING: RefCell<HashMap<String, Busy>> = RefCell::new(HashMap::new());
}

/// Starts the spinner of the button named `name` (kept here until `spun`); nothing when it already spins.
pub fn spin(scope: Rid, name: &str, working: &str) {
    if SPINNING.with(|s| s.borrow().contains_key(name)) {
        return;
    }
    let b = busy(scope, name, working);
    SPINNING.with(|s| s.borrow_mut().insert(name.to_string(), b));
}

/// Its work ended.
pub fn spun(name: &str, ok: bool) {
    if let Some(b) = SPINNING.with(|s| s.borrow_mut().remove(name)) {
        b.done(ok);
    }
}

thread_local! {
    static NEXT: RefCell<Option<String>> = const { RefCell::new(None) };
    static JOBS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// The next work a menu starts (its `act` or `start`, which call `take_next` first) spins this button.
pub fn arm_next(name: &str, working: &str) {
    spin(app::window(), name, working);
    if let Some(old) = NEXT.with(|n| n.borrow_mut().replace(name.to_string())) {
        if old != name {
            spun(&old, false);
        }
    }
}

pub fn take_next() -> Option<String> {
    NEXT.with(|n| n.borrow_mut().take())
}

/// The button keeps spinning until that background job of the server ends (`job_ended`).
pub fn bind_job(job: &str, button: Option<String>) {
    if let Some(b) = button {
        JOBS.with(|j| j.borrow_mut().insert(job.to_string(), b));
    }
}

pub fn job_ended(job: &str, ok: bool) {
    if let Some(b) = JOBS.with(|j| j.borrow_mut().remove(job)) {
        spun(&b, ok);
    }
}

/// A button armed with `arm_next` whose work did not start after all.
pub fn not_started(button: Option<String>) {
    if let Some(b) = button {
        spun(&b, false);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quick_strips_are_named_after_their_row() {
        let x = super::quick_button("\u{f040}", "Edit", "px.row:edit:proxy:3");
        assert!(x.contains(r#"OnClicked="px.row:edit:proxy:3""#));
        assert!(super::spinning("⠙  Testing…") && super::spinning("\u{f00c}  Done") && !super::spinning("Reload"));
    }
}
