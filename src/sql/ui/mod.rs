//! The screens of the SQL menu that sit in its tabs: the SQL editor, a table (data, structure, DDL), the ER
//! diagram, sessions, users and backups, and the grid they share. The menu itself (navigator, tabs, connections)
//! is src/views/sql.rs.
pub mod backup;
pub mod chart;
pub mod compare;
pub mod editor;
pub mod er;
pub mod fake;
pub mod generate;
pub mod gensql;
pub mod grid;
pub mod kit;
pub mod mask;
pub mod migration;
pub mod monitor;
pub mod plan;
pub mod qbuilder;
pub mod saved;
pub mod selftest;
pub mod sync;
pub mod table;
pub mod tables;
pub mod tools;
pub mod xfer;

use raven::Rid;
use std::any::Any;

/// One tab of the SQL menu.
pub trait Tab {
    fn id(&self) -> String;
    /// sql | table | er | sessions | users | backup | qbuilder | plan | chart | compare | transfer | fake | monitor
    fn kind(&self) -> &'static str;
    fn conn_id(&self) -> Option<String>;
    fn title(&self) -> String;
    /// the widget the tab shows
    fn root(&self) -> Rid;
    fn show(&self) {}
    fn hide(&self) {}
    /// May ask first; false keeps the tab open.
    fn close(&self) -> bool {
        true
    }
    /// what comes back after a restart (editor tabs)
    fn state(&self) -> Option<serde_json::Value> {
        None
    }
    /// the connections changed state
    fn on_state(&self) {}
    /// unsaved work
    fn dirty(&self) -> bool {
        false
    }
    fn as_any(&self) -> &dyn Any;
}
