//! The logic of the Code menu that has no widgets (except `lsp`, which drives the editors of the agent window):
//! the language servers (JSON-RPC framing, URIs, UTF-16 positions, text edits), project search and replace, text and
//! folder diffs, 3-way conflict parsing and the snippets library.
pub mod ai;
pub mod edits;
pub mod format;
pub mod index;
pub mod jsonrpc;
pub mod lsp;
pub mod merge;
pub mod patterns;
pub mod pos;
pub mod search;
pub mod servers;
pub mod snippets;
pub mod textdiff;
pub mod uri;
