//! Terminals: a program in a pseudo-terminal (session.rs) and its view on screen (view.rs).
pub mod daemon;
pub mod palette;
pub mod remote;
pub mod session;
pub mod shape;
pub mod trace;
pub mod view;

pub use session::{Activity, Launch, Session, State};
pub use view::TermView;
