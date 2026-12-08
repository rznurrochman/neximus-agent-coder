//! The Debug menu without its screens: a Debug Adapter Protocol client (gdb, lldb-dap, debugpy, delve, js-debug),
//! VS Code launch configurations (.vscode/launch.json), the breakpoints and watches kept per project, the combined
//! log viewer's buffer, parsers and sources, and the prompts sent to an agent. Everything here is free of widgets;
//! the screens are in src/debug/view/ (ui/debug.xml).
pub mod adapters;
pub mod dap;
pub mod jsonc;
pub mod launch;
pub mod logs;
pub mod project;
pub mod prompt;
pub mod sources;
#[cfg(test)]
mod gdb_test;
