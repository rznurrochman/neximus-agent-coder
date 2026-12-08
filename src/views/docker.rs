//! The Docker menu: Docker on this machine or on a saved SSH server (containers, images and pulls, volumes and disk
//! usage, terminals and logs, the file manager and editor). The code is shared with the Podman menu, in
//! src/containers/.
#[path = "../containers/mod.rs"]
pub mod containers;

use raven::Rid;

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    containers::menu::show("docker", host);
}

/// The main action of the top bar ("+ ..."), when the menu has one.
pub fn action() {
    containers::menu::action("docker");
}
