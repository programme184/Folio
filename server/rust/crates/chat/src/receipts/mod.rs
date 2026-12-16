//! Private send receipts compatible with the maintained host. The application
//! owns per-chat lifecycle serialization and must commit acceptance before any
//! provider/queue execution. These records confer no routed authority.
mod recovery;
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_storage::private_directory::Directory;
pub use recovery::Stamp;
use serde_json::{Value, json};
use std::{io, path::Path, sync::Arc};
// Legacy accepted receipts embedded full public-session catalogs. Native
// writes retain only IDs but still need to read those larger documents.
const LIMIT: usize = 16 * 1024 * 1024;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Conflict,
    Uncertain,
    Storage,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid native send receipt",
            Self::Conflict => "request ID was already used for a different message",
            Self::Uncertain => "message acceptance is uncertain; retain this request ID",
            Self::Storage => "native send receipt storage requires recovery",
        })
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;
fn disk(_: io::Error) -> Error {
    Error::Storage
}
pub struct Store {
    ownership: Arc<ProcessOwnership>,
    chat: Directory,
    receipts: Directory,
    session: String,
}
pub enum Prepared {
    Accepted(Value),
    Pending(Pending),
}
pub struct Pending {
    name: String,
    bytes: Vec<u8>,
    value: Value,
}
pub fn valid_request_id(id: &str) -> bool {
    (8..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
pub fn valid_fingerprint(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
impl Store {
    pub fn open(ownership: Arc<ProcessOwnership>, session: &str) -> Result<Self> {
        ownership.validate().map_err(|_| Error::Storage)?;
        if session.is_empty()
            || session.len() > 256
            || session == "."
            || session == ".."
            || session.contains('/')
            || session.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let root = Directory::open(ownership.state_directory(), true).map_err(disk)?;
        let chat = root
            .child("sessions", true)
            .and_then(|root| root.child(session, true))
            .map_err(disk)?;
        let receipts = chat.child("turn-receipts", true).map_err(disk)?;
        Ok(Self {
            ownership,
            chat,
            receipts,
            session: session.into(),
        })
    }
    pub fn prepare(&self, request: &str, fingerprint: &str) -> Result<Prepared> {
        self.ownership.validate().map_err(|_| Error::Storage)?;
        if !valid_request_id(request) || !valid_fingerprint(fingerprint) {
            return Err(Error::Invalid);
        }
        let name = format!("{request}.json");
        if let Some(bytes) = self.receipts.read(&name, LIMIT).map_err(disk)? {
            let value = decode(&bytes)?;
            if ["request_id", "fingerprint", "journal", "status"]
                .iter()
                .any(|field| value.get(*field).is_none())
                || value
                    .get("session_id")
                    .is_some_and(|id| id != &self.session)
            {
                return Err(Error::Uncertain);
            }
            if value["request_id"] != request {
                return Err(Error::Uncertain);
            }
            if value["fingerprint"] != fingerprint {
                return Err(Error::Conflict);
            }
            let pending = Pending { name, bytes, value };
            match pending.value["status"].as_str() {
                Some("accepted") => {
                    return Ok(Prepared::Accepted(response(&pending.value["response"])?));
                }
                Some("pending") => {
                    if let Some(response) =
                        recovery::recover(&self.chat, &self.session, &pending.value)?
                    {
                        return self.publish(pending, response).map(Prepared::Accepted);
                    }
                    return Ok(Prepared::Pending(pending));
                }
                _ => return Err(Error::Uncertain),
            }
        }
        let journal = recovery::stamp(&self.chat)?
            .map(|stamp| stamp.value())
            .unwrap_or(Value::Null);
        let value = json!({"request_id":request,"session_id":self.session,"fingerprint":fingerprint,"journal":journal,"status":"pending"});
        let bytes = serde_json::to_vec(&value).map_err(|_| Error::Storage)?;
        self.receipts
            .write(&name, &bytes, None, LIMIT)
            .map_err(disk)?;
        Ok(Prepared::Pending(Pending { name, bytes, value }))
    }
    pub fn finish(&self, pending: Pending, result: Value) -> Result<Value> {
        self.ownership.validate().map_err(|_| Error::Storage)?;
        let result = response(&result)?;
        if recovery::recover(&self.chat, &self.session, &pending.value)?.as_ref() != Some(&result) {
            return Err(Error::Uncertain);
        }
        self.publish(pending, result)
    }
    /// A native journal publication carries unforgeable in-process origin and
    /// byte-boundary evidence. Avoid rescanning a hot/large suffix on the normal
    /// admission path; legacy/restart recovery still uses its bounded scan.
    pub fn finish_proven(
        &self,
        pending: Pending,
        result: Value,
        proof: &crate::delivery::Publication,
    ) -> Result<Value> {
        self.ownership.validate().map_err(|_| Error::Storage)?;
        let result = response(&result)?;
        recovery::proves(
            &self.chat,
            &self.session,
            self.ownership.state_directory(),
            &pending.value,
            proof,
            &result,
        )?;
        self.publish(pending, result)
    }
    fn publish(&self, mut pending: Pending, result: Value) -> Result<Value> {
        self.ownership.validate().map_err(|_| Error::Storage)?;
        let result = response(&result)?;
        pending.value["status"] = json!("accepted");
        pending.value["response"] = result.clone();
        let bytes = serde_json::to_vec(&pending.value).map_err(|_| Error::Storage)?;
        self.receipts
            .write(&pending.name, &bytes, Some(&pending.bytes), LIMIT)
            .map_err(disk)?;
        Ok(result)
    }
    pub fn state_directory(&self) -> &Path {
        self.ownership.state_directory()
    }
}
fn decode(bytes: &[u8]) -> Result<Value> {
    let value = agentsdock_contracts::json::parse(
        std::str::from_utf8(bytes).map_err(|_| Error::Uncertain)?,
    )
    .map_err(|_| Error::Uncertain)?;
    if !value.is_object() {
        return Err(Error::Uncertain);
    }
    Ok(value)
}
fn identity(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
        .ok_or(Error::Uncertain)
}
fn response(value: &Value) -> Result<Value> {
    match value["queued"].as_bool() {
        Some(false) => Ok(json!({"run_id":identity(&value["run_id"])?,"queued":false})),
        Some(true) => {
            let position = value.get("position").cloned().unwrap_or(json!(1));
            if position.as_u64().is_none_or(|n| n == 0) {
                return Err(Error::Uncertain);
            }
            Ok(
                json!({"queued_id":identity(&value["queued_id"])?,"queued":true,"position":position}),
            )
        }
        _ => Err(Error::Uncertain),
    }
}
