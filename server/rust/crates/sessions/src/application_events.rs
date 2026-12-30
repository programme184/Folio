//! Recoverable application-event publication, separate from provider streaming.
//! The registry owns admission; one private intent joins its durable decision
//! with an initial creation/backend-switch journal. No SDK or HTTP dependency.
use crate::registry::{Error, Result, Snapshot};
use agentsdock_storage::private_directory::Directory;
use serde_json::{Value, json};
use std::{io::ErrorKind, path::Path};

#[path = "pruning.rs"]
mod pruning;
pub use pruning::PrunePlan;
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
        if !matches!(intent["version"].as_u64(), Some(1 | 2 | 3))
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
        if intent["version"] == 3 {
            pruning::validate(id, &intent["before"], &intent["after"], before, next)?;
        } else if intent["version"] == 2 {
            validate_native_append(id, &intent["before"], &intent["after"], before, next)?;
        } else {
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
        self.prepare_inner(snapshot, after, events, None)
    }
    pub fn prepare_native_import(
        &self,
        snapshot: &Snapshot,
        after: &Value,
        events: &[Value],
        seen: &[Value],
    ) -> Result<()> {
        self.prepare_inner(snapshot, after, events, Some(seen))
    }
    fn prepare_inner(
        &self,
        snapshot: &Snapshot,
        after: &Value,
        events: &[Value],
        native: Option<&[Value]>,
    ) -> Result<()> {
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
        if let Some(seen) = native {
            let prior = previous
                .as_deref()
                .ok_or_else(|| invalid("native journal missing"))?;
            if native_ids(id, prior)?
                .iter()
                .map(String::as_str)
                .ne(seen.iter().map(|v| v["id"].as_str().unwrap_or("")))
            {
                return Err(invalid("native journal changed during import"));
            }
        } else if !before.is_null() {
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

        if events.is_empty() {
            return Err(invalid("empty application event publication"));
        }
        if native.is_some() {
            validate_native_append(id, &before, after, previous.as_deref(), &next)?;
        } else {
            validate_tip(after, &decode(id, Some(&next))?)?;
        }
        self.publish_intent(
            id,
            &before,
            after,
            previous.as_deref(),
            &next,
            if native.is_some() { 2 } else { 1 },
        )
    }
    fn publish_intent(
        &self,
        id: &str,
        before: &Value,
        after: &Value,
        previous: Option<&[u8]>,
        next: &[u8],
        version: u64,
    ) -> Result<()> {
        let previous_text = previous
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|_| invalid("journal is not UTF-8"))?;
        let next_text = std::str::from_utf8(&next).map_err(|_| invalid("journal is not UTF-8"))?;
        let intent = json!({"version":version,"id":id,"before":before,"after":after,"previous":previous_text,"next":next_text});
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

// Native turn journals are verified by the live reader under the lifecycle
// gate. Recovery never interprets or replaces that prefix. Only a complete
// import run may be appended, with the same provider and session identity.
fn native_ids(id: &str, raw: &[u8]) -> Result<Vec<String>> {
    let data = raw
        .strip_suffix(b"\n")
        .ok_or_else(|| invalid("incomplete native journal"))?;
    data.split(|b| *b == b'\n')
        .enumerate()
        .map(|(i, line)| {
            let v: Value =
                serde_json::from_slice(line).map_err(|_| invalid("invalid native record"))?;
            if v["session_id"] != id
                || v["seq"] != i + 1
                || i == 0 && v["type"] != "session_created"
            {
                return Err(invalid("invalid native sequence"));
            }
            v["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("missing native event id"))
        })
        .collect()
}
fn validate_native_append(
    id: &str,
    before: &Value,
    after: &Value,
    prior: Option<&[u8]>,
    next: &[u8],
) -> Result<()> {
    let raw = prior.ok_or_else(|| invalid("native import requires existing history"))?;
    let count = native_ids(id, raw)?.len();
    let extra = next
        .strip_prefix(raw)
        .and_then(|s| s.strip_suffix(b"\n"))
        .ok_or_else(|| invalid("invalid native import boundary"))?;
    if before["_native_text_send"] != 1
        || before["backend"] != "codex"
        || !before["session_id"].is_string()
        || [
            "id",
            "session_id",
            "backend",
            "codex_thread_id",
            "_native_text_send",
        ]
        .iter()
        .any(|key| before[*key] != after[*key])
    {
        return Err(invalid("native provider binding changed"));
    }
    let mut run = ImportPrefix::default();
    let mut tip = Value::Null;
    for (i, line) in extra.split(|b| *b == b'\n').enumerate() {
        let v: Value =
            serde_json::from_slice(line).map_err(|_| invalid("invalid import record"))?;
        if v["session_id"] != id
            || v["seq"] != count + i + 1
            || v["backend"] != "codex"
            || !v["ts"].is_string()
            || !v["id"].is_string()
            || i == 0 && v["provider_session_id"] != before["session_id"]
            || i != 0 && run.complete()
            || run.consume(&v) != Some(true)
        {
            return Err(invalid("invalid imported sequence"));
        }
        tip = v;
    }
    if !run.complete()
        || tip["type"] != "turn_finished"
        || after["latest_event_seq"] != tip["seq"]
        || after["latest_event_type"] != tip["type"]
        || after["latest_event_at"] != tip["ts"]
    {
        return Err(invalid("uncommitted import boundary"));
    }
    Ok(())
}

fn validate_tip(row: &Value, events: &[Value]) -> Result<()> {
    for header in events
        .iter()
        .filter(|v| v["type"] == "history_imported" && v["pruned"] != true && !fork_boundary(v))
    {
        if row["_native_import"] != 1
            || header["provider_session_id"] != row["session_id"]
            || header["backend"] != row["backend"]
        {
            return Err(invalid("import owner mismatch"));
        }
    }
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

/// Only inert copies are allowed in the fork prefix. No outstanding
/// requests, native run ownership, schedules or delivery state transfer.
pub fn fork_copy(e: &Value) -> bool {
    e["forked"] == true
        && e["forked_from_session_id"].is_string()
        && e["forked_from_seq"].is_u64()
        && !e["client_request_id"].is_string()
        && e["provider_thread_id"].is_null()
        && matches!(
            e["type"].as_str(),
            Some(
                "turn_started"
                    | "turn_steered"
                    | "assistant_text"
                    | "reasoning_summary"
                    | "reasoning_text"
                    | "tool_started"
                    | "tool_finished"
                    | "turn_finished"
                    | "turn_stopped"
                    | "file_uploaded"
                    | "artifact_created"
                    | "artifact_error"
                    | "code_diff"
                    | "error"
                    | "codex_compaction_started"
                    | "codex_compaction_completed"
            )
        )
}
pub fn fork_boundary(e: &Value) -> bool {
    e["forked"] == true
        && e["forked_from_session_id"].is_string()
        && e["copied_events"].is_u64()
        && matches!(
            e["type"].as_str(),
            Some("provider_session" | "history_imported")
        )
}
/// Every import must be a closed run between other journal events.
/// Never use arbitrary provider JSON as an application event.
#[derive(Default)]
pub struct ImportPrefix {
    run: Option<String>,
    backend: String,
    count: usize,
}
impl ImportPrefix {
    pub fn complete(&self) -> bool {
        self.run.is_none()
    }
    pub fn consume(&mut self, event: &Value) -> Option<bool> {
        if event["type"] != "history_imported" && event["imported"] != true {
            return self.complete().then_some(false);
        }
        let run = event["run_id"].as_str()?;
        let backend = event["backend"].as_str()?;
        if event["imported"] != true || !run.starts_with("import_") {
            return None;
        }
        if let Some(active) = &self.run {
            if active != run || self.backend != backend {
                return None;
            }
            match event["type"].as_str()? {
                "turn_started"
                    if event["prompt"].is_string()
                        && event["provider_history_sanitized"] == true => {}
                "assistant_text" if event["text"].is_string() => {}
                "reasoning_summary"
                    if backend == "codex"
                        && event["phase"] == "commentary"
                        && event["text"].is_string() => {}
                "provider_interruption" if backend == "claude" => {}
                "turn_finished" if self.count > 0 && event["result_text"] == "" => self.run = None,
                _ => return None,
            }
            self.count += 1;
        } else {
            if event["seq"].as_u64().is_none_or(|n| n < 2)
                || event["type"] != "history_imported"
                || !event["provider_session_id"].is_string()
                || !matches!(backend, "codex" | "claude" | "cursor" | "gemini")
            {
                return None;
            }
            self.count = 0;
            self.run = Some(run.into());
            self.backend = backend.into();
        }
        Some(true)
    }
}

fn decode(id: &str, bytes: Option<&[u8]>) -> Result<Vec<Value>> {
    let Some(bytes) = bytes else {
        return Ok(vec![]);
    };
    if bytes.is_empty() || !bytes.ends_with(b"\n") {
        return Err(invalid("incomplete application event journal"));
    }
    let mut events: Vec<Value> = vec![];
    let mut prefix = ImportPrefix::default();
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
        {
            return Err(invalid("application event provenance unavailable"));
        }
        if index > 0
            && (event["type"] == "_event_sequence_checkpoint"
                || prefix.complete()
                    && event["type"] == "history_imported"
                    && event["pruned"] == true)
        {
            events.push(event);
            continue;
        }
        if index > 0 && prefix.complete() && (fork_copy(&event) || fork_boundary(&event)) {
            events.push(event);
            continue;
        }
        if prefix
            .consume(&event)
            .ok_or_else(|| invalid("invalid import event"))?
        {
            if events
                .first()
                .is_none_or(|v| v["session"]["backend"] != event["backend"])
            {
                return Err(invalid("import backend mismatch"));
            }
            events.push(event);
            continue;
        }
        if index > 0 && (event["type"] != "backend_changed" || !prefix.backend.is_empty()) {
            return Err(invalid("unexpected application event"));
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
    if !prefix.complete() {
        return Err(invalid("incomplete import"));
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn import_requires_matching_owner_and_closed_run() {
        let mut rows = vec![
            json!({"session":{"backend":"codex"},"type":"session_created"}),
            json!({"type":"history_imported","provider_session_id":"abc"}),
            json!({"type":"turn_started","provider_history_sanitized":true,"prompt":"question"}),
            json!({"type":"turn_finished","result_text":""}),
        ];
        for (n, row) in rows.iter_mut().enumerate() {
            row["seq"] = json!(n + 1);
            row["session_id"] = json!("s");
            if n > 0 {
                row["run_id"] = json!("import_123");
                row["imported"] = json!(true);
                row["backend"] = json!("codex");
            }
        }
        let check = |items: &[Value]| {
            let mut bytes = Vec::new();
            for row in items {
                serde_json::to_writer(&mut bytes, row).unwrap();
                bytes.push(b'\n');
            }
            decode("s", Some(&bytes))
        };
        let events = check(&rows).unwrap();
        let mut owner = json!({"backend":"codex","session_id":"abc","_native_import":1,"latest_event_type":"turn_finished","latest_event_seq":4});
        assert!(validate_tip(&owner, &events).is_ok());
        owner["session_id"] = json!("unrelated");
        assert!(validate_tip(&owner, &events).is_err());
        assert!(check(&rows[..3]).is_err());
        rows[2]["type"] = json!("tool_started");
        assert!(check(&rows).is_err());
        rows[2]["type"] = json!("turn_started");
        rows[3]["run_id"] = json!("import_another");
        assert!(check(&rows).is_err());
    }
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
