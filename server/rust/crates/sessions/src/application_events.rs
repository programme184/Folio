//! Recoverable application-event publication, separate from provider streaming.
//! The registry owns admission; one private intent joins its durable decision
//! with an initial creation/backend-switch journal. No SDK or HTTP dependency.
use crate::registry::{Error, Result, Snapshot};
use agentsdock_storage::private_directory::Directory;
use serde_json::{Value, json};
use std::{io::ErrorKind, path::Path};

const JOURNAL_LIMIT: usize = 8 * 1024 * 1024;
const INTENT_LIMIT: usize = 32 * 1024 * 1024;
const INTENT: &str = "session-event-transaction.json";

fn invalid(message: &str) -> Error {
    Error {
        status: 503,
        message: message.into(),
    }
}
fn storage(_: std::io::Error) -> Error {
    Error {
        status: 500,
        message: "application event storage failed; recovery may be required".into(),
    }
}

pub struct Store {
    root: Directory,
}
impl Store {
    pub fn open(state: &Path) -> Result<Self> {
        Ok(Self {
            root: Directory::open(state, true).map_err(storage)?,
        })
    }

    pub fn pending(&self) -> Result<bool> {
        match self.root.open_child("admin", true) {
            Ok(admin) => Ok(admin.read(INTENT, INTENT_LIMIT).map_err(storage)?.is_some()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(storage(e)),
        }
    }

    fn directory(&self, id: &str, create: bool) -> Result<Option<Directory>> {
        crate::deletion::files::validate_identity(id).map_err(storage)?;
        let open = |root: &Directory, name: &str| {
            if create {
                root.child(name, true)
            } else {
                root.open_child(name, true)
            }
        };
        let sessions = match open(&self.root, "sessions") {
            Ok(directory) => directory,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(storage(e)),
        };
        match open(&sessions, id) {
            Ok(directory) => Ok(Some(directory)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(storage(e)),
        }
    }

    fn bytes(&self, id: &str) -> Result<Option<Vec<u8>>> {
        match self.directory(id, false)? {
            Some(directory) => directory
                .read("events.jsonl", JOURNAL_LIMIT)
                .map_err(storage),
            None => Ok(None),
        }
    }

    /// Read only verified application-owned journals and their committed tip.
    /// Provider history and general turn events require their own source proof.
    pub fn read(&self, row: &Value) -> Result<Vec<Value>> {
        let id = row["id"]
            .as_str()
            .ok_or_else(|| invalid("session identity unavailable"))?;
        let bytes = self.bytes(id)?;
        let events = decode(id, bytes.as_deref())?;
        validate_tip(row, &events)?;
        Ok(events)
    }

    /// Called under the registry mutation barrier before admitting new work,
    /// and at startup before any other application/provider effects.
    pub fn recover(&self, snapshot: &Snapshot) -> Result<()> {
        let admin = match self.root.open_child("admin", true) {
            Ok(directory) => directory,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(storage(e)),
        };
        let Some(bytes) = admin.read(INTENT, INTENT_LIMIT).map_err(storage)? else {
            return Ok(());
        };
        let intent: Value = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("invalid application event intent"))?;
        let fields = intent
            .as_object()
            .ok_or_else(|| invalid("event intent must be an object"))?;
        if fields.len() != 6
            || ["version", "id", "before", "after", "previous", "next"]
                .iter()
                .any(|key| !fields.contains_key(*key))
            || !intent["after"].is_object()
            || !(intent["before"].is_null() || intent["before"].is_object())
        {
            return Err(invalid("invalid application event intent fields"));
        }
        let id = intent["id"]
            .as_str()
            .ok_or_else(|| invalid("invalid event intent identity"))?;
        if intent["version"] != 1
            || intent["after"]["id"] != id
            || !intent["before"].is_null() && intent["before"]["id"] != id
        {
            return Err(invalid("invalid application event intent"));
        }
        let before = text(&intent["previous"])?;
        let next = text(&intent["next"])?;
        let Some(next) = next else {
            return Err(invalid("event intent has no next journal"));
        };
        let next_events = decode(id, Some(next))?;
        validate_tip(&intent["after"], &next_events)?;
        if next_events.is_empty() || !next.starts_with(before.unwrap_or_default()) {
            return Err(invalid("event intent cannot replace prior history"));
        }
        let prior_events = decode(id, before)?;
        if intent["before"].is_null() {
            if before.is_some() {
                return Err(invalid("new session intent contains prior history"));
            }
        } else {
            validate_tip(&intent["before"], &prior_events)?;
        }
        if next_events.len() <= prior_events.len() {
            return Err(invalid("event intent has no appended event"));
        }
        let actual = snapshot
            .records
            .get(id)
            .map(|row| row.as_ref())
            .unwrap_or(&Value::Null);
        let committed = if actual == &intent["after"] {
            true
        } else if actual == &intent["before"] {
            false
        } else {
            return Err(invalid(
                "application event recovery conflicts with registry",
            ));
        };
        let current = self.bytes(id)?;
        if current.as_deref() != before && current.as_deref() != Some(next) {
            return Err(invalid("application event recovery conflicts with journal"));
        }
        let target = if committed { Some(next) } else { before };
        let directory = self
            .directory(id, true)?
            .ok_or_else(|| invalid("event directory unavailable"))?;
        if current.as_deref() != target {
            match target {
                Some(target) => directory
                    .write("events.jsonl", target, current.as_deref(), JOURNAL_LIMIT)
                    .map_err(storage)?,
                None => directory
                    .remove("events.jsonl", current.as_deref(), JOURNAL_LIMIT)
                    .map_err(storage)?,
            }
        } else {
            directory.sync().map_err(storage)?;
        }
        admin
            .remove(INTENT, Some(&bytes), INTENT_LIMIT)
            .map_err(storage)
    }

    /// The next durable registry command must publish exactly `after`. Failure
    /// leaves the intent for an explicit retry or startup recovery to resolve.
    pub fn prepare(&self, snapshot: &Snapshot, after: &Value, events: &[Value]) -> Result<()> {
        self.recover(snapshot)?;
        let id = after["id"]
            .as_str()
            .ok_or_else(|| invalid("event session identity unavailable"))?;
        let before = snapshot
            .records
            .get(id)
            .map(|row| row.as_ref().clone())
            .unwrap_or(Value::Null);
        let previous = self.bytes(id)?;
        if !before.is_null() {
            self.read(&before)?;
        } else if previous.is_some() {
            return Err(invalid("new session already has a journal"));
        }
        let mut next = previous.clone().unwrap_or_default();
        for event in events {
            serde_json::to_writer(&mut next, event)
                .map_err(|_| invalid("event serialization failed"))?;
            next.push(b'\n');
        }
        if next.len() > JOURNAL_LIMIT {
            return Err(invalid("application journal limit exceeded"));
        }
        let decoded = decode(id, Some(&next))?;
        if events.is_empty() {
            return Err(invalid("empty application event publication"));
        }
        validate_tip(after, &decoded)?;
        let previous_text = previous
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|_| invalid("journal is not UTF-8"))?;
        let next_text = std::str::from_utf8(&next).map_err(|_| invalid("journal is not UTF-8"))?;
        let intent = json!({"version":1,"id":id,"before":before,"after":after,"previous":previous_text,"next":next_text});
        let encoded =
            serde_json::to_vec(&intent).map_err(|_| invalid("intent serialization failed"))?;
        let admin = self.root.child("admin", true).map_err(storage)?;
        admin
            .write(INTENT, &encoded, None, INTENT_LIMIT)
            .map_err(storage)?;
        self.directory(id, true)?
            .ok_or_else(|| invalid("event directory unavailable"))?
            .write("events.jsonl", &next, previous.as_deref(), JOURNAL_LIMIT)
            .map_err(storage)
    }
}

fn text(value: &Value) -> Result<Option<&[u8]>> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .map(|text| Some(text.as_bytes()))
        .ok_or_else(|| invalid("invalid event intent journal"))
}

fn validate_tip(row: &Value, events: &[Value]) -> Result<()> {
    if let Some(event) = events.last() {
        if row["latest_event_seq"] != event["seq"] || row["latest_event_type"] != event["type"] {
            return Err(invalid("application event tip requires recovery"));
        }
        let backend = if event["type"] == "backend_changed" {
            &event["new"]
        } else {
            &event["session"]["backend"]
        };
        if !backend.is_null() && row["backend"] != *backend {
            return Err(invalid("application event backend mismatch"));
        }
    } else if (!row["latest_event_seq"].is_null() && row["latest_event_seq"] != 0)
        || !row["latest_event_type"].is_null()
    {
        return Err(invalid("application creation event is missing"));
    }
    Ok(())
}

fn decode(id: &str, bytes: Option<&[u8]>) -> Result<Vec<Value>> {
    let Some(bytes) = bytes else {
        return Ok(vec![]);
    };
    if bytes.is_empty() || !bytes.ends_with(b"\n") {
        return Err(invalid("incomplete application event journal"));
    }
    let mut events: Vec<Value> = vec![];
    for (index, line) in bytes[..bytes.len() - 1]
        .split(|byte| *byte == b'\n')
        .enumerate()
    {
        let event: Value = serde_json::from_slice(line)
            .map_err(|_| invalid("invalid application event journal"))?;
        if ["id", "ts"]
            .iter()
            .any(|key| event.get(*key).is_some_and(|value| !value.is_string()))
        {
            return Err(invalid("invalid application event header"));
        }
        if event["session_id"] != id
            || event["seq"].as_u64() != Some(index as u64 + 1)
            || (index == 0 && event["type"] != "session_created")
            || (index > 0 && event["type"] != "backend_changed")
        {
            return Err(invalid("application event provenance unavailable"));
        }
        if index > 0
            && (!["codex", "claude", "cursor", "opencode", "gemini"]
                .iter()
                .any(|backend| event["old"] == *backend)
                || !["codex", "claude", "cursor", "opencode", "gemini"]
                    .iter()
                    .any(|backend| event["new"] == *backend))
        {
            return Err(invalid("invalid backend event"));
        }
        if let Some(previous) = events.last() {
            let backend = if previous["type"] == "backend_changed" {
                &previous["new"]
            } else {
                &previous["session"]["backend"]
            };
            if !backend.is_null() && event["old"] != *backend {
                return Err(invalid("backend event chain is inconsistent"));
            }
        }
        events.push(event);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn journal_provenance_requires_complete_contiguous_application_events() {
        let first = json!({"seq":1,"type":"session_created","session_id":"chat"});
        let mut bytes = serde_json::to_vec(&first).unwrap();
        assert!(decode("chat", Some(&bytes)).is_err());
        bytes.push(b'\n');
        assert_eq!(decode("chat", Some(&bytes)).unwrap(), vec![first]);
        assert!(decode("foreign", Some(&bytes)).is_err());
        for event in [
            json!({"seq":3,"type":"backend_changed","session_id":"chat","old":"codex","new":"claude"}),
            json!({"seq":2,"type":"turn_started","session_id":"chat"}),
            json!({"seq":2,"type":"backend_changed","session_id":"chat","old":"codex","new":"unknown"}),
        ] {
            let mut changed = bytes.clone();
            serde_json::to_writer(&mut changed, &event).unwrap();
            changed.push(b'\n');
            assert!(decode("chat", Some(&changed)).is_err());
        }
    }
}
