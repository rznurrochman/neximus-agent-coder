//! The Docker and Podman menus (legacy/server/docker.js and legacy/public/js/docker.js): the engine API client
//! (http, ssh, engine, tar) and the menus built on it (menu, files, dialogs). Both menus share all of it; each has
//! its own state, keyed by the engine ("docker" or "podman").
pub mod bulkops;
pub mod dialogs;
pub mod engine;
pub mod files;
pub mod http;
pub mod menu;
pub mod ssh;
pub mod tar;
