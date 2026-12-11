//! Durable cross-chat ledger. Rust owns SQLite, transactions and mailbox calls.
//! The host still owns current route grants and provider admission.
mod envelopes;
mod exchange;
mod mailbox;
mod queries;
mod schema;
mod sqlite;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::Value;
use std::{fmt, path::PathBuf};
pub struct Context<'a> {
    pub now: &'a str,
    pub epoch: f64,
    pub instance: &'a str,
}
#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    Mailbox(agentsdock_mailbox::Error),
    Invalid(&'static str),
    State(&'static str),
    Rule {
        status: u16,
        detail: &'static str,
        commit: bool,
    },
}
impl Error {
    fn rule(status: u16, detail: &'static str) -> Self {
        Self::Rule {
            status,
            detail,
            commit: false,
        }
    }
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
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<agentsdock_mailbox::Error> for Error {
    fn from(e: agentsdock_mailbox::Error) -> Self {
        Self::Mailbox(e)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sql(e) => e.fmt(f),
            Self::Json(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::Mailbox(e) => e.fmt(f),
            Self::Invalid(s) | Self::State(s) => f.write_str(s),
            Self::Rule { detail, .. } => f.write_str(detail),
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// A store is serialized by its runtime's worker ownership. Construction is
/// inert: imports and pre-lifespan metadata probes must not create a database.
pub struct Store {
    path: PathBuf,
    initialized: bool,
}
impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            initialized: false,
        }
    }
    pub fn call(&mut self, operation: &str, args: &Value, context: Context<'_>) -> Result<Value> {
        if !supports(operation) {
            return Err(Error::Invalid("Unsupported native cross-chat operation"));
        }
        if operation == "pending_mailbox_migration_candidates" && !self.initialized {
            return Ok(Value::Array(vec![]));
        }
        if operation == "initialize"
            && let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut connection = Connection::open(&self.path)?;
        connection.busy_timeout(std::time::Duration::from_secs(30))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        // All writes (including authorization-sensitive read/modify/write)
        // take the SQLite writer fence before the first record inspection.
        let tx = connection.transaction_with_behavior(if queries::is_query(operation) {
            TransactionBehavior::Deferred
        } else {
            TransactionBehavior::Immediate
        })?;
        let result = match operation {
            "initialize" => schema::initialize(&tx, &context).map(|()| Value::Null),
            "mailbox_call" => mailbox::dispatch(&tx, args),
            _ if queries::is_query(operation) => queries::dispatch(&tx, operation, args),
            _ if exchange::supports(operation) => {
                exchange::dispatch(&tx, operation, args, &context)
            }
            _ => envelopes::dispatch(&tx, operation, args, &context),
        };
        match &result {
            Ok(_) | Err(Error::Rule { commit: true, .. }) => tx.commit()?,
            Err(_) => tx.rollback()?,
        }
        if operation == "initialize" && result.is_ok() {
            self.initialized = true;
        }
        result
    }
}
pub fn supports(operation: &str) -> bool {
    matches!(
        operation,
        "initialize"
            | "mailbox_call"
            | "create_final_obligation"
            | "create_instruction"
            | "migrate_pending_mailbox_message"
            | "admit_direct_instructions"
            | "edit_exact_queued_message"
            | "rebind_source_run"
            | "update"
            | "cancel_exact_queued_envelope"
    ) || queries::is_query(operation)
        || exchange::supports(operation)
}
