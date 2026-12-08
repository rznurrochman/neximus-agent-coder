//! The engine of the Redis & MongoDB menu: hand-written clients for both servers (RESP2/RESP3 for Redis, OP_MSG
//! with BSON and SCRAM for MongoDB), their connection strings, the saved connections (the "nosqlConnections"
//! collection), the live connections with their SSH tunnels, the console's parsers and import / export.
//! The screens are in src/views/nosql.rs and src/nosql/ui/.
pub mod bson;
pub mod bulkops;
pub mod console;
#[cfg(test)]
mod demo;
pub mod dns;
pub mod ejson;
pub mod manager;
pub mod mongo;
pub mod net;
pub mod records;
pub mod redis;
pub mod resp;
pub mod rvalue;
pub mod scram;
pub mod transfer;
pub mod uri;

pub use crate::views::sql::sqlcore::{HostKey, Res, SqlError as Error};

/// 400: the input is wrong
pub fn bad(m: impl Into<String>) -> Error {
    Error::new(400, m)
}

/// 502: the server cannot be reached or talked to
pub fn io(m: impl Into<String>) -> Error {
    Error::new(502, m)
}
