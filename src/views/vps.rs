//! The "Setup VPS" tab of the SSH menu: the glue between src/views/ssh.rs and the helper in src/vps/ (declared
//! here, so nothing outside the SSH menu has to know about it).
#[path = "../vps/mod.rs"]
pub mod setup;

use raven::Rid;

/// Builds the tab into `host` the first time; refreshes it after.
pub fn show(host: Rid) {
    setup::panel::show(host);
}

/// Twice a second while the tab shows.
pub fn tick() {
    setup::panel::tick();
}

/// Picks a saved server as the target.
pub fn select_server(id: &str) {
    setup::panel::select_server(id);
}

/// `NEXIMUS_VPS_SELFTEST=1` with `--test`: opens the tab and the preview (no connection, nothing saved).
pub fn selftest_requested() -> bool {
    std::env::var("NEXIMUS_VPS_SELFTEST").is_ok()
}

pub fn selftest() {
    setup::panel::selftest();
}
