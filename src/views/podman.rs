//! The Podman menu: everything the Docker menu has, through Podman's Docker-compatible API (src/containers/).
use raven::Rid;

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    super::docker::containers::menu::show("podman", host);
}

/// The main action of the top bar ("+ ..."), when the menu has one.
pub fn action() {
    super::docker::containers::menu::action("podman");
}
