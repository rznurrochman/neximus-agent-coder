//! The API menu: an API client in the way of Postman (workspaces, collections, folders and requests kept as
//! Postman v2.1 JSON in "apiCollections", environments and globals in "apiEnvironments", the history in
//! "apiHistory"), a collection runner, a WebSocket / Server-Sent Events client, a webhook catcher and mock server,
//! and an HTTP load tester. New in the native app. The logic without widgets is in src/api/, the screens in
//! src/api/view/ (ui/api.xml).
#[path = "../api/mod.rs"]
pub mod apicore;
#[path = "../api/view/mod.rs"]
pub mod apiview;

use raven::Rid;

pub fn show(host: Rid) {
    apiview::show(host);
}

/// "+ New request" of the top bar.
pub fn action() {
    apiview::action();
}

/// Saves the open request (for Ctrl+S while the API menu shows; see the report for the line in main.rs).
#[allow(dead_code)]
pub fn save_shortcut() {
    apiview::save_shortcut();
}
