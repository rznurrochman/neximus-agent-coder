//! The VPS Setup helper of the SSH menu: prepares a freshly installed server from templates, live over SSH (in a
//! terminal of Neximus, step by step, with checks that skip what is already done) or exported as a bash script, a
//! cloud-init user-data file or an Ansible playbook.
//!
//! - `distro`: /etc/os-release and the distro families (Debian/Ubuntu, RHEL family, Arch)
//! - `template`: templates, steps, variables, substitution and secret masking, JSON import/export
//! - `builtin`: the built-in templates (hardening, web stack, Docker host, dev / agent box)
//! - `plan`: templates + values + family -> the list of commands to run
//! - `export`: bash, cloud-init and Ansible generators
//! - `runner`: the live run (its saved state in "vps_runs", the step scripts, the markers it waits for)
//! - `report`: the setup report (Markdown)
//! - `panel`, `editor`: the UI (the "Setup VPS" tab of the SSH menu, the template editor)
//!
//! Declared from src/views/vps.rs, which src/views/ssh.rs declares.
#![allow(dead_code)]
pub mod builtin;
pub mod distro;
pub mod editor;
pub mod export;
pub mod panel;
pub mod plan;
pub mod report;
pub mod runner;
pub mod template;
#[cfg(test)]
mod tests;

/// Store collections.
pub const TEMPLATES: &str = "vps_templates";
pub const RUNS: &str = "vps_runs";
