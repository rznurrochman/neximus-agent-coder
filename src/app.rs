//! The state of the app, reachable from every callback on the UI thread.
use crate::agents::{Agent, Manager};
use crate::store::Store;
use raven::Rid;
use std::cell::RefCell;
use std::rc::Rc;

pub struct App {
    pub window: Rid,
    pub store: Store,
    pub agents: Vec<Agent>,
    pub manager: Manager,
    /// Light / Dark / System
    pub theme: String,
    pub view: String,
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

pub fn set(app: App) {
    APP.with(|a| *a.borrow_mut() = Some(Rc::new(RefCell::new(app))));
}

/// Runs `f` with the app. Keep it short: a callback fired inside (a dialog) must not need the app again.
pub fn with<R>(f: impl FnOnce(&mut App) -> R) -> R {
    let app = APP.with(|a| a.borrow().clone()).expect("app not set");
    let mut guard = app.borrow_mut();
    f(&mut guard)
}

pub fn window() -> Rid {
    with(|a| a.window)
}

impl App {
    pub fn agent(&self, id: &str) -> Option<Agent> {
        self.agents.iter().find(|a| a.id() == id).cloned()
    }

    pub fn reload_agents(&mut self) {
        self.agents = self.store.items("agents").into_iter().map(Agent).collect();
        crate::agents::trust_folders(self.agents.iter().map(|a| a.folder()));
    }

    pub fn setting_str(&self, key: &str, default: &str) -> String {
        self.store.setting(key).and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| default.to_string())
    }
}
