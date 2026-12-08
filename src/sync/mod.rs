//! Sync between machines (Settings > Sync): the data of Neximus kept the same on several machines, by hand
//! ("Sync now", "Pull only", "Push only"), through a shared folder (Syncthing, Dropbox, Nextcloud), a private Git
//! repository or a saved server (SFTP / FTP).
//!
//! What travels is a *bundle*: one file per item (a setting, an agent, a server, a note file...) so that two machines
//! changing different items never conflict, plus a manifest with the hash of every item and who wrote it last.
//! Everything in the bundle is encrypted end to end with a passphrase that every machine knows (scrypt + AES-256-GCM,
//! the sealing of the backups); the folder, the Git host or the server only ever see ciphertext and random names.
//!
//! Each machine keeps the hashes it last agreed on with the bundle (its *base*), so a sync is a three-way merge per
//! item: changed here only → push, changed there only → pull, changed on both → a conflict the user settles item by
//! item (keep this machine's, take the other's, or keep both).
//!
//! - `config`: where to sync, what, the passphrase, this machine's id and name, the project-folder map
//! - `items`: what is synced, read from and written to this machine's data (secrets decrypted for the bundle and
//!   encrypted again for this machine on the way in)
//! - `merge`: the three-way decision per item (pure, tested)
//! - `transport`: the three places, behind one trait
//! - `engine`: a run (blocking: call it on a thread)
//! - `ui`: the Sync tab of Settings, the top-bar chip and the palette entries
pub mod config;
pub mod engine;
pub mod files;
pub mod items;
pub mod merge;
pub mod projects;
pub mod transport;
pub mod ui;

#[cfg(test)]
mod tests;

/// Palette entries: (label, action).
pub fn palette_entries() -> Vec<(String, String)> {
    vec![("Sync now".into(), "sync.now".into()), ("Sync settings".into(), "sync.open".into())]
}

/// `neximus --sync [now|pull|push|status]`: a run without the window (for scripts and the tests of two machines).
/// Prints a summary and returns the exit code.
pub fn run_cli(arg: &str) -> i32 {
    // scripted set-up (tests of two machines): the passphrase from the environment, the rest from config.json
    if let Ok(p) = std::env::var("NEXIMUS_SYNC_PASSPHRASE") {
        let mut c = config::Config::load();
        if let Err(e) = c.set_passphrase(&p).and_then(|_| c.save()) {
            println!("sync: error {e}");
            return 1;
        }
    }
    let mode = match arg {
        "pull" => engine::Mode::Pull,
        "push" => engine::Mode::Push,
        "status" => {
            let st = config::State::load();
            println!("sync: last {} · conflicts {}", if st.last_at.is_empty() { "never".to_string() } else { st.last_at.clone() }, config::Conflicts::load().items.len());
            return 0;
        }
        _ => engine::Mode::Sync,
    };
    let choices = std::env::var("NEXIMUS_SYNC_RESOLVE")
        .ok()
        .map(|v| {
            // "key=local|remote|both;key=..."
            v.split(';')
                .filter_map(|p| p.rsplit_once('='))
                .filter_map(|(k, c)| merge::Choice::parse(c).map(|c| (k.to_string(), c)))
                .collect()
        })
        .unwrap_or_default();
    match engine::run(mode, &choices, None) {
        Ok(o) => {
            println!("sync: {}", o.summary());
            for c in &o.conflicts {
                println!("sync: conflict {} ({})", c.key, c.label);
            }
            for m in &o.missing_paths {
                println!("sync: missing folder {} for {}", m.path, m.name);
            }
            0
        }
        Err(e) => {
            println!("sync: error {e}");
            1
        }
    }
}
