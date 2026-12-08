//! What changes with the width of the window (phone 390, tablet 820, desktop 1440):
//! - below `PHONE` the rail leaves the layout: a menu button in the top bar opens it over the content, and the top
//!   bar is compact (the search button and the main action keep only their icon, the action's text in its tooltip);
//! - menus register what they change (`on_width`): a drawer instead of a side panel, a list then its detail, a
//!   dropdown instead of a row of tabs that does not fit (`tab_picker`).
//!
//! Raven has no resize callback: a light timer looks at the width and calls back only when it changed.
use crate::app;
use crate::ui::{self, find};
use raven::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Below this width: phone layout (rail as an overlay, compact top bar, stacked menus).
pub const PHONE: f32 = 700.0;

type WidthFn = Rc<dyn Fn(f32)>;

thread_local! {
    static LAST: Cell<f32> = const { Cell::new(-1.0) };
    static CALLBACKS: RefCell<Vec<WidthFn>> = const { RefCell::new(Vec::new()) };
}

/// The width of the main window (1200 before it has one, e.g. headless).
pub fn width() -> f32 {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
    if w <= 0 {
        1200.0
    } else {
        w as f32
    }
}

pub fn narrow() -> bool {
    width() < PHONE
}

/// Calls `f` with the width now, then each time the width of the window changes.
pub fn on_width(f: impl Fn(f32) + 'static) {
    let f: WidthFn = Rc::new(f);
    f(width());
    CALLBACKS.with(|c| c.borrow_mut().push(f));
}

pub fn init() {
    check();
    crate::rt::every(0.15, || {
        check();
        fit_topbar();
        true
    });
}

thread_local! {
    /// how much of the top bar was folded to fit (0 nothing, 1 the extras, 2 the menu's tools to their icons)
    static FIT: Cell<u8> = const { Cell::new(0) };
    /// the tools' texts folded: (button, its text)
    static FOLDED: RefCell<Vec<(Rid, String)>> = const { RefCell::new(Vec::new()) };
}

/// Whether the top bar's row is as wide as it wants.
fn topbar_fits(row: Rid) -> bool {
    let (mut want, mut h) = (0.0f32, 0.0f32);
    let (mut x, mut y, mut w) = (0.0f32, 0.0f32, 0.0f32);
    unsafe {
        Rwidget_get_desired_size(row, &mut want, &mut h);
        Rwidget_get_rect(row, &mut x, &mut y, &mut w, &mut h);
    }
    w <= 0.0 || want <= w + 0.5
}

/// A tool's text as its icon alone ("\u{f067} New key" → the icon; "+ New key" → "+"), None when it has no icon.
fn icon_of(text: &str) -> Option<String> {
    let first = text.chars().next()?;
    if text.chars().count() > 1 && ('\u{e000}'..='\u{f8ff}').contains(&first) {
        return Some(first.to_string());
    }
    text.starts_with("+ ").then(|| "+".to_string())
}

/// The buttons in `widget`, `depth` levels down.
fn buttons_in(widget: Rid, depth: u32) -> Vec<Rid> {
    let mut out = Vec::new();
    if widget == R_INVALID_ID {
        return out;
    }
    for i in 0..unsafe { Rwidget_get_child_count(widget) } {
        let c = unsafe { Rwidget_get_child(widget, i) };
        if unsafe { Rwidget_get_type(c) } == R_WIDGET_BUTTON {
            out.push(c);
        } else if depth > 1 {
            out.extend(buttons_in(c, depth - 1));
        }
    }
    out
}

/// Gives back what fit_topbar folded (another menu: its tools are new; another width).
pub fn unfold_topbar() {
    let window = app::window();
    ui::visible(find(window, "topbar.extras"), true);
    FOLDED.with(|f| {
        for (b, text) in f.borrow_mut().drain(..) {
            if unsafe { Rwidget_is_valid(b) } != 0 {
                ui::set_text(b, &text);
                ui::set_attr(b, "Tooltip", "");
            }
        }
    });
    FIT.with(|f| f.set(0));
}

/// On a phone, a top bar wider than the window (a menu's tools, the guard's alert) loses what matters least until it
/// fits, instead of pushing its last buttons out of the screen: the chips (Background tasks, sync, the guard: the
/// drawer shows the meters), then the texts of the menu's tools (their icon stays, the text in the tooltip).
pub fn fit_topbar() {
    let window = app::window();
    let row = find(window, "topbar.row");
    if row == R_INVALID_ID || width() >= PHONE || topbar_fits(row) {
        return;
    }
    if FIT.with(|f| f.get()) < 1 {
        FIT.with(|f| f.set(1));
        ui::visible(find(window, "topbar.extras"), false);
        if topbar_fits(row) {
            return;
        }
    }
    if FIT.with(|f| f.get()) < 2 {
        FIT.with(|f| f.set(2));
        for b in buttons_in(find(window, "view.toolbar"), 2) {
            let text = ui::text_of(b);
            if let Some(icon) = icon_of(&text) {
                ui::set_text(b, &icon);
                ui::set_attr(b, "Tooltip", text.trim_start_matches("+ ").trim());
                FOLDED.with(|f| f.borrow_mut().push((b, text)));
            }
        }
    }
}


fn check() {
    let w = width();
    if LAST.with(|l| (l.get() - w).abs() < 0.5) {
        return;
    }
    LAST.with(|l| l.set(w));
    unfold_topbar();
    apply_topbar();
    crate::views::rail::set_narrow(w < PHONE);
    let callbacks: Vec<WidthFn> = CALLBACKS.with(|c| c.borrow().clone());
    for f in callbacks {
        f(w);
    }
}

/// The top bar for this width; called again by show_view (the action of the menu changes).
pub fn apply_topbar() {
    let window = app::window();
    let width = width();
    let compact = width < PHONE;
    ui::visible(find(window, "topbar.menu"), compact);
    // a tablet keeps the rail and the action's text, the search button keeps its icon only
    let search = find(window, "topbar.search");
    ui::set_text(search, if width < 1000.0 { "\u{f002}" } else { "\u{f002}  Search…   Ctrl+K" });
    let view = app::with(|a| a.view.clone());
    let action = crate::VIEWS.iter().find(|v| v.0 == view).map(|v| v.2).unwrap_or("");
    let button = find(window, "view.action");
    if compact && !action.is_empty() {
        ui::set_text(button, "\u{f067}");
        ui::set_attr(button, "Tooltip", action.trim_start_matches("+ "));
    } else {
        ui::set_text(button, action);
        ui::set_attr(button, "Tooltip", "");
    }
    // the agents' counters of the Workspace need the room of a wider window
    ui::visible(find(window, "counters"), view == "agents" && width >= 900.0);
    // the title is smaller on a phone, so that the buttons keep their room
    ui::set_attr(find(window, "view.title"), "TextSize", if compact { "17" } else { "20" });
}

/// A dropdown that stands for a row of tabs that does not fit: below `below` px of window, `combo` (a ComboBox,
/// collapsed in the XML, placed above the TabView) shows the titles and picks the tab, and the strip of the TabView
/// is folded away. Above, the TabView is as it was.
pub fn tab_picker(combo: Rid, tabs: Rid, titles: &[&str], below: f32) {
    if combo == R_INVALID_ID || tabs == R_INVALID_ID {
        return;
    }
    unsafe {
        Rcombo_box_clear_items(combo);
        for t in titles {
            Rcombo_box_add_item(combo, cstr(t).as_ptr());
        }
        Rcombo_box_set_selected(combo, Rtab_view_get_active(tabs).max(0));
    }
    on_combo(combo, move |i| {
        // as a click on the tab: the menu's own tab-changed callback runs
        if i >= 0 && unsafe { Rtab_view_get_active(tabs) } != i {
            ui::select_tab(tabs, i);
        }
    });
    // the dropdown follows the tab chosen by code
    crate::rt::every(0.25, move || {
        if !unsafe { Rwidget_is_valid(combo) != 0 && Rwidget_is_valid(tabs) != 0 } {
            return false;
        }
        let (a, s) = unsafe { (Rtab_view_get_active(tabs), Rcombo_box_get_selected(combo)) };
        if a >= 0 && a != s {
            unsafe { Rcombo_box_set_selected(combo, a) };
        }
        true
    });
    on_width(move |w| {
        if unsafe { Rwidget_is_valid(tabs) } == 0 {
            return;
        }
        let small = w < below;
        ui::visible(combo, small);
        fold_strip(tabs, small);
    });
}

/// Folds the strip of tabs of a TabView (its height comes from the control height: the glass looks keep 8 px of
/// air under it), or gives it back.
pub fn fold_strip(tabs: Rid, folded: bool) {
    unsafe {
        // (metrics are not inherited: the pages keep theirs; the titles get no size, so nothing of them shows)
        if folded {
            Rwidget_set_metric(tabs, R_METRIC_CONTROL_HEIGHT, -8.0);
            Rwidget_set_metric(tabs, R_METRIC_FONT_SIZE, 0.01);
            Rwidget_set_clipping(tabs, 1);
        } else {
            Rwidget_clear_metric(tabs, R_METRIC_CONTROL_HEIGHT);
            Rwidget_clear_metric(tabs, R_METRIC_FONT_SIZE);
        }
    }
}

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: i32, d: *mut std::ffi::c_void) {
    (*(d as *const ComboFn))(index)
}
fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut std::ffi::c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

/// A label in a WrapBox keeps its one line on a wide window; below `PHONE` it wraps within the window (less
/// `margin`), instead of running past its right edge.
pub fn fit_label(label: Rid, margin: f32) {
    if label == R_INVALID_ID {
        return;
    }
    on_width(move |w| {
        if unsafe { Rwidget_is_valid(label) } == 0 {
            return;
        }
        if w < PHONE {
            ui::set_attr(label, "Wrap", "true");
            ui::set_attr(label, "MaxWidth", &format!("{:.0}", (w - margin).max(120.0)));
        } else {
            ui::set_attr(label, "Wrap", "false");
            ui::set_attr(label, "MaxWidth", "-1");
        }
    });
}
