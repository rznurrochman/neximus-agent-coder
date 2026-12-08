//! The Debug menu: a debugger speaking the Debug Adapter Protocol (gdb's built-in DAP, lldb-dap, debugpy, delve,
//! js-debug) with the launch configurations of VS Code (.vscode/launch.json), breakpoints kept per project, threads,
//! call stack, variables, watches and a console; a combined log viewer (files, journal, Docker, agents' output,
//! commands); and a button that sends an error, a stack trace or log lines to a running agent. New in the native
//! app. The logic without widgets is in src/debug/, the screens in src/debug/view/ (ui/debug.xml).
#[path = "../debug/mod.rs"]
pub mod debugcore;
#[path = "../debug/view/mod.rs"]
mod debugview;

use raven::Rid;

pub fn show(host: Rid) {
    debugview::show(host);
}

/// The menu's main action (a new launch configuration); the top bar shows no button for Debug.
pub fn action() {
    debugview::action();
}

/// For the command palette (src/views/palette.rs).
pub fn palette_entries() -> Vec<(String, String)> {
    debugview::palette_entries()
}

/// At quit: the debug adapters and the followers of the log viewer stop with the app.
pub fn shutdown() {
    debugview::session::kill_all();
    debugview::logview::stop_all();
}
