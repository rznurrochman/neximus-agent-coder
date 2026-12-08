//! Work of the Konsole, Accounts and Settings menus that is not UI: the agent CLIs of this machine, the accounts'
//! profile folders, the token usage of the CLIs, backups (.nxbackup) and the small crypto they need.
//!
//! Declared from src/views/settings.rs (`#[path = "../local/mod.rs"] pub mod local;`), so its path is
//! `crate::views::settings::local`.
pub mod accounts;
pub mod backup;
pub mod clis;
pub mod crypto;
pub mod env;
pub mod time;
pub mod usage;
pub mod widgets;
