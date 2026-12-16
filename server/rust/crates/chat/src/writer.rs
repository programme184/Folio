//! Native event journal append ownership. This synchronous disk port belongs
//! on an application-owned blocking worker, never stdout dispatch or Tokio I/O.
//! Existing application journals are scanned once; appends never reread history.
use crate::sequence::Sequence;
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_storage::private_directory::{Append, Directory};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    sync::Arc,
};

const RECORD_LIMIT: usize = 16 * 1024 * 1024;
const BATCH_LIMIT: usize = 16 * 1024 * 1024;
fn invalid() -> io::Error {
    io::Error::other("native event journal requires recovery")
}

pub struct Writer {
    ownership: Arc<ProcessOwnership>,
    id: String,
    file: Append,
    sequence: Sequence,
    failed: bool,
}
pub(crate) struct Origin {
    pub root: std::path::PathBuf,
    pub session: String,
    pub device: u64,
    pub inode: u64,
    pub end: u64,
    pub modified: i128,
}
impl Writer {
    /// Only one application delivery owner may open a chat's writer. Retain
    /// the state lease until this writer closes. This port grants no provider
    /// source proof, public projection, or turn authorization.
    pub fn open(ownership: Arc<ProcessOwnership>, id: &str) -> io::Result<Self> {
        Self::open_inspected(ownership, id, |_| {})
    }

    pub(crate) fn open_inspected(
        ownership: Arc<ProcessOwnership>,
        id: &str,
        observe: impl FnMut(&Value),
    ) -> io::Result<Self> {
        ownership.validate().map_err(|_| invalid())?;
        if id.is_empty()
            || id.len() > 256
            || id == "."
            || id == ".."
            || id.contains('/')
            || id.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let root = Directory::open(ownership.state_directory(), true)?;
        let directory = root.child("sessions", true)?.child(id, true)?;
        let mut file = Append::open(directory, "events.jsonl")?;
        let sequence = file.recover(|file| recover(file, id, observe))?;
        ownership.validate().map_err(|_| invalid())?;
        Ok(Self {
            ownership,
            id: id.into(),
            file,
            sequence,
            failed: false,
        })
    }
    pub fn sequence(&self) -> &Sequence {
        &self.sequence
    }
    pub(crate) fn origin(&self) -> Origin {
        let (device, inode, end, modified) = self.file.checkpoint();
        Origin {
            root: self.ownership.state_directory().into(),
            session: self.id.clone(),
            device,
            inode,
            end,
            modified,
        }
    }

    /// Caller supplies native event IDs/timestamps and payloads. This owner
    /// assigns session/sequence; caller-controlled authority cannot override
    /// those envelope fields. Broadcast only the returned durable receipt.
    pub fn append(&mut self, mut events: Vec<Value>) -> io::Result<Vec<Value>> {
        if self.failed {
            return Err(invalid());
        }
        self.ownership.validate().map_err(|_| invalid())?;
        if events.is_empty() || events.len() > 64 {
            return Err(invalid());
        }
        let mut sequence = self.sequence.clone();
        let mut bytes = Limited(Vec::new());
        for event in &mut events {
            let map = event.as_object_mut().ok_or_else(invalid)?;
            if map.contains_key("seq") || map.contains_key("session_id") {
                return Err(invalid());
            }
            envelope(event)?;
            sequence = sequence.successor();
            event["seq"] = serde_json::from_str(sequence.as_str()).map_err(|_| invalid())?;
            event["session_id"] = Value::String(self.id.clone());
            serde_json::to_writer(&mut bytes, event).map_err(|_| invalid())?;
            bytes.write_all(b"\n")?;
        }
        if self.file.append(&bytes.0).is_err() || self.ownership.validate().is_err() {
            self.failed = true;
            return Err(invalid());
        }
        self.sequence = sequence;
        Ok(events)
    }
}

struct Limited(Vec<u8>);
impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > BATCH_LIMIT.saturating_sub(self.0.len()) {
            return Err(invalid());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn envelope(event: &Value) -> io::Result<()> {
    if !event.is_object()
        || ["id", "ts", "type"].iter().any(|key| {
            event[key].as_str().is_none_or(|text| {
                text.is_empty() || text.len() > 256 || text.chars().any(char::is_control)
            })
        })
    {
        return Err(invalid());
    }
    Ok(())
}

// Bound queued memory before admission. Reserve envelope space for up to 64
// assigned sequences/session IDs; sequence assignment remains writer-owned.
pub(crate) fn check_batch(events: &[Value]) -> io::Result<usize> {
    if events.is_empty() || events.len() > 64 {
        return Err(invalid());
    }
    let mut bytes = Count(0);
    for event in events {
        envelope(event)?;
        if event.get("seq").is_some() || event.get("session_id").is_some() {
            return Err(invalid());
        }
        serde_json::to_writer(&mut bytes, event).map_err(|_| invalid())?;
    }
    let charge = bytes.0 + events.len() * 1024;
    if charge > BATCH_LIMIT {
        return Err(invalid());
    }
    Ok(charge)
}
struct Count(usize);
impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > BATCH_LIMIT.saturating_sub(self.0) {
            return Err(invalid());
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn decode(bytes: &[u8], id: &str, sequence: &Sequence) -> io::Result<Value> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let event = agentsdock_contracts::json::parse(text).map_err(|_| invalid())?;
    envelope(&event)?;
    if event["session_id"] != id
        || event["seq"].as_number().map(ToString::to_string).as_deref() != Some(sequence.as_str())
    {
        return Err(invalid());
    }
    Ok(event)
}
fn recover(file: &mut File, id: &str, mut observe: impl FnMut(&Value)) -> io::Result<Sequence> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::new(&mut *file);
    let mut sequence = Sequence::zero();
    let mut offset = 0;
    let mut repair = None;
    loop {
        let mut line = Vec::new();
        let length = Read::by_ref(&mut reader)
            .take((RECORD_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if length == 0 {
            break;
        }
        if length > RECORD_LIMIT {
            return Err(invalid());
        }
        let next = sequence.successor();
        if line.last() == Some(&b'\n') {
            observe(&decode(&line, id, &next)?);
            sequence = next;
            offset += length as u64;
            continue;
        }
        // A complete valid last event lost only its delimiter. A syntactically
        // incomplete tail may be truncated. Wrong identity/sequence, complete
        // corrupt records or other syntax errors preserve bytes and fail closed.
        if let Ok(event) = decode(&line, id, &next) {
            observe(&event);
            sequence = next;
            repair = Some(None);
        } else if serde_json::from_slice::<Value>(&line).is_err_and(|error| error.is_eof()) {
            repair = Some(Some(offset));
        } else {
            return Err(invalid());
        }
        break;
    }
    drop(reader);
    match repair {
        Some(Some(offset)) => file.set_len(offset)?,
        Some(None) => file.write_all(b"\n")?,
        None => {}
    }
    Ok(sequence)
}
