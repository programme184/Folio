//! Passive mailbox feature on the existing cross-chat SQLite ledger.
//! No provider launch, credentials, route grants, replies or commits occur here.
mod identifiers;
mod messages;
mod model;
mod reads;
pub use reads::ReadRequest;
mod sql;
mod wakes;
pub use model::{MAX_PAGE_BYTES, MAX_PAGE_ITEMS, validate_message_response_size};
use rusqlite::Connection;
use std::fmt;

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    Entropy(getrandom::Error),
    Invalid(&'static str),
    Conflict(&'static str),
    TransactionRequired,
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Entropy(e) => write!(f, "Mailbox receipt entropy unavailable: {e}"),
            Self::Sql(e) => e.fmt(f),
            Self::Json(e) => e.fmt(f),
            Self::Invalid(s) | Self::Conflict(s) => f.write_str(s),
            Self::TransactionRequired => {
                f.write_str("Mailbox mutations require a caller-owned transaction")
            }
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// Borrow the caller's connection, preserving the envelope/pair authorization
/// transaction. The application owns BEGIN IMMEDIATE, commit and rollback.
pub struct Mailbox<'a> {
    connection: &'a Connection,
}
impl<'a> Mailbox<'a> {
    pub fn new(connection: &'a Connection) -> Self {
        Self { connection }
    }
    pub fn initialize(&self) -> Result<()> {
        // Execute one statement at a time: never use executescript semantics
        // that could implicitly commit an enclosing transaction.
        for statement in include_str!("schema.sql")
            .split(';')
            .filter(|s| !s.trim().is_empty())
        {
            self.connection.execute(statement, [])?;
        }
        Ok(())
    }
    fn transaction(&self) -> Result<()> {
        if self.connection.is_autocommit() {
            Err(Error::TransactionRequired)
        } else {
            Ok(())
        }
    }
}
