//! The Kubernetes menu: kubectl and helm (cluster browser, YAML edit and apply, logs, shells, port-forwards, metrics,
//! Helm releases). The code is in src/k8s/.
#[path = "../k8s/mod.rs"]
pub mod kube;

use raven::Rid;

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    kube::menu::show(host);
}

/// The main action of the top bar: "+ Apply YAML".
pub fn action() {
    kube::menu::action();
}

/// Stops the port-forwards, log streams and shells started here (Neximus quits).
pub fn shutdown() {
    kube::menu::shutdown();
}

/// For the command palette.
pub fn palette_entries() -> Vec<(String, String)> {
    kube::menu::palette_entries()
}
