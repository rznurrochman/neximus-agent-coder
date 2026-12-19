//! Windows of their own: an agent's CLI popped out of the agent window (to put it on another monitor, beside an
//! editor...), and the layout kept between starts: the main window's size and state, and which agents were popped
//! out ("nativeLayout" setting).
use crate::app;
use crate::term::TermView;
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

thread_local! {
    /// agent id -> (its window, its terminal view)
    static WINDOWS: RefCell<HashMap<String, (Rid, Rc<TermView>)>> = RefCell::new(HashMap::new());
}

pub fn is_popped(id: &str) -> bool {
    WINDOWS.with(|w| w.borrow().contains_key(id))
}

unsafe extern "C" fn on_close(window: Rid, _d: *mut c_void) -> i32 {
    let id = WINDOWS.with(|w| w.borrow().iter().find(|(_, v)| v.0 == window).map(|(k, _)| k.clone()));
    if let Some(id) = id {
        WINDOWS.with(|w| w.borrow_mut().remove(&id));
        crate::rt::later(0.0, move || {
            // back in the agent window when it shows this agent
            if crate::views::workspace::open_agent().as_deref() == Some(id.as_str()) {
                crate::views::workspace::open(&id, 0);
            }
            save_layout();
        });
    }
    1
}

/// Opens the agent's CLI in a window of its own.
pub fn pop_out(id: &str) {
    if let Some((w, _)) = WINDOWS.with(|m| m.borrow().get(id).cloned()) {
        unsafe { Rwindow_focus(w) };
        return;
    }
    let Some(agent) = app::with(|a| a.agent(id)) else { return };
    let session = app::with(|a| a.manager.session(id));
    let xml = format!(
        r#"<Window Title="{} — Neximus" Width="980" Height="620" MinWidth="380" MinHeight="240">
  <VBox Spacing="0">
    <HBox Spacing="8" Slot.Padding="10,6">
      <Label Text="●" Class="accent" Slot.VAlign="Center"/>
      <Label Text="{}" TextSize="15" Slot.Fill="1" Slot.VAlign="Center"/>
      <Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy (Ctrl+Shift+C)" OnClicked="pop.copy:{id}"/>
      <Button Text="&#xf0ea;" Style="Flat" Tooltip="Paste (Ctrl+Shift+V)" OnClicked="pop.paste:{id}"/>
      <Button Text="Back to Neximus" Style="Flat" OnClicked="pop.back:{id}"/>
    </HBox>
    <Custom Name="pop.term" Clip="true" Slot.Fill="1"/>
  </VBox>
</Window>"#,
        esc(&agent.name()),
        esc(&agent.name()),
        id = esc(id)
    );
    let window = window_from_xml(&xml);
    let view = TermView::new(find(window, "pop.term"));
    view.attach(session);
    view.focus();
    unsafe { Rwindow_set_close_callback(window, Some(on_close), std::ptr::null_mut()) };
    WINDOWS.with(|w| w.borrow_mut().insert(id.to_string(), (window, view)));
    crate::views::workspace::popped_out(id);
    save_layout();
}

/// The session of an agent changed (started again): the popped-out window shows the new one.
pub fn reattach(id: &str) {
    if let Some((_, view)) = WINDOWS.with(|w| w.borrow().get(id).cloned()) {
        view.attach(app::with(|a| a.manager.session(id)));
    }
}

pub fn init() {
    crate::rt::on_arg("pop.copy", |id, _| {
        if let Some((_, v)) = WINDOWS.with(|w| w.borrow().get(id).cloned()) {
            v.copy();
        }
    });
    crate::rt::on_arg("pop.paste", |id, _| {
        if let Some((_, v)) = WINDOWS.with(|w| w.borrow().get(id).cloned()) {
            v.paste(&ui::clipboard_get());
        }
    });
    crate::rt::on_arg("pop.back", |id, _| {
        if let Some((w, _)) = WINDOWS.with(|m| m.borrow_mut().remove(id)) {
            unsafe { Rwindow_destroy(w) };
        }
        crate::tray::show_window();
        crate::show_view("agents");
        crate::views::workspace::open(id, 0);
        save_layout();
    });
    crate::rt::on_arg("agent.popout", |id, _| pop_out(id));
}

/// Saves the main window's size and state and the popped-out agents.
pub fn save_layout() {
    let w = app::window();
    let (mut x, mut y, mut width, mut height) = (0, 0, 0, 0);
    unsafe {
        Rwindow_get_position(w, &mut x, &mut y);
        Rwindow_get_size(w, &mut width, &mut height);
    }
    let max = unsafe { Rwindow_is_maximized(w) } != 0;
    let popped: Vec<String> = WINDOWS.with(|m| m.borrow().keys().cloned().collect());
    let layout = json!({"window": {"x": x, "y": y, "width": width, "height": height, "maximized": max}, "popped": popped});
    app::with(|a| a.store.set_setting("nativeLayout", &layout));
}

/// Back to the default layout: the main window at its first-start size, centred. Popped-out agents stay where they
/// are (close one to bring it back into the main window).
pub fn reset_layout() {
    let w = app::window();
    unsafe {
        if Rwindow_is_maximized(w) != 0 {
            Rwindow_restore(w);
        }
        Rwindow_set_size(w, 1440, 900);
        Rwindow_center(w);
    }
    save_layout();
}

/// On niri: whether the main window opens maximized (Settings > Window layout; on unless switched off).
pub fn niri_maximized() -> bool {
    crate::os::niri::running() && app::with(|a| a.store.setting("niriMaximized")).and_then(|v| v.as_bool()).unwrap_or(true)
}

/// Restores the layout saved last time. On niri the main window opens maximized (the full width and height of the
/// output; Settings can switch it off): a tiled column of the default width is too narrow for the rail, the agents and
/// their terminals.
pub fn restore_layout() {
    let w = app::window();
    // (niri sizes its windows itself; a saved size set after the maximize drew the window at that size again)
    let niri = crate::os::niri::running();
    let l = app::with(|a| a.store.setting("nativeLayout")).unwrap_or_default();
    let win = &l["window"];
    if !niri {
        if let (Some(width), Some(height)) = (win["width"].as_i64(), win["height"].as_i64()) {
            if width > 300 && height > 200 {
                unsafe { Rwindow_set_size(w, width as i32, height as i32) };
            }
        }
    }
    if (niri && niri_maximized()) || win["maximized"].as_bool() == Some(true) {
        unsafe { Rwindow_maximize(w) };
    }
    for id in l["popped"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
        if app::with(|a| a.agent(id).is_some()) {
            pop_out(id);
        }
    }
}
