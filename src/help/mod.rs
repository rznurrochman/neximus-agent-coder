//! The work of the Help menu that is not UI: the distro, the dependencies (detection and install commands), the
//! tutorial pages and their search, the texts in English and Indonesian.
//!
//! Declared from src/views/help.rs (`#[path = "../help/mod.rs"] pub mod helpcore;`), so its path is
//! `crate::views::help::helpcore`.
pub mod deps;
pub mod distro;
pub mod text;
pub mod topics;
