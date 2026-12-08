//! Servers and what reaches them, shared by the SSH, SSH Keys and Files menus (and later Docker over SSH, the Linux
//! menus on a server and Publish):
//!
//! - `server`: the saved servers ("servers" collection, the JSON of legacy/server/ssh.js), the `ssh` command line,
//!   ~/.ssh/config hosts, passwords (through crate::secrets)
//! - `ssh`: a logged-in SSH connection (libssh2): host key check, run a command, SFTP; the askpass helper for terminals
//! - `fs`: files on a server (SFTP, FTP, FTPS) behind one trait
//! - `sessions`, `transfers`: the Files menu's open sessions and its transfer queue
//! - `xfer`: fast transfers over SSH (tar + zstd streams, rsync, link speed, content hashes), also used by Publish
//! - `local`: this machine's files (Trash, root through sudo)
//! - `keys`: ~/.ssh key pairs, authorized_keys, known_hosts, config
//! - `hash`, `pty`: small helpers
//!
//! Everything that touches the network or a disk blocks: call it on a thread, hand the result back with rt::post.
#![allow(dead_code)]
pub mod dialogs;
pub mod fs;
pub mod hash;
pub mod keys;
pub mod lively;
pub mod local;
pub mod pty;
pub mod server;
pub mod sessions;
pub mod ssh;
pub mod transfers;
pub mod xfer;
#[cfg(test)]
pub(crate) mod tests;

/// Tests that change NEXIMUS_SSH_DIR run one at a time.
#[cfg(test)]
pub static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs `work` on a thread and `done` with its result on the UI thread.
pub fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + Send + 'static) {
    std::thread::spawn(move || {
        let r = work();
        crate::rt::post(move || done(r));
    });
}

/// The saved servers (UI thread).
pub fn servers() -> Vec<serde_json::Value> {
    crate::app::with(|a| a.store.items("servers"))
}

pub fn find_server(id: &str) -> Option<serde_json::Value> {
    servers().into_iter().find(|s| server::id(s) == id)
}
