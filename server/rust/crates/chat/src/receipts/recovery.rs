//! Read only the receipt's fixed, bounded suffix. Never resend after a replaced,
//! shrunken, incomplete or unbounded journal boundary.
use super::*;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
};
const SCAN_LIMIT: u64 = 32 * 1024 * 1024;
const RECORD_LIMIT: u64 = 16 * 1024 * 1024;
pub struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: i128,
}
impl Stamp {
    fn read(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(windows)]
        let (device, inode) = agentsdock_storage::private_directory::identity(file)?;
        let modified = metadata
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos() as i128;
        Ok(Self {
            device,
            inode,
            size: metadata.len(),
            modified,
        })
    }
    pub(super) fn value(&self) -> Value {
        json!([self.device, self.inode, self.size, self.modified])
    }
    pub(super) fn parse(value: &Value) -> Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        let values = value
            .as_array()
            .filter(|values| values.len() == 4)
            .ok_or(Error::Uncertain)?;
        Ok(Some(Self {
            device: values[0].as_u64().ok_or(Error::Uncertain)?,
            inode: values[1].as_u64().ok_or(Error::Uncertain)?,
            size: values[2].as_u64().ok_or(Error::Uncertain)?,
            modified: values[3]
                .as_number()
                .and_then(|n| n.to_string().parse().ok())
                .ok_or(Error::Uncertain)?,
        }))
    }
}
pub(super) fn proves(
    chat: &Directory,
    session: &str,
    root: &Path,
    receipt: &Value,
    proof: &crate::delivery::Publication,
    result: &Value,
) -> Result<()> {
    let origin = &proof.origin;
    if origin.root != root || origin.session != session || proof.start > origin.end {
        return Err(Error::Uncertain);
    }
    if let Some(before) = Stamp::parse(&receipt["journal"])?
        && (before.device != origin.device
            || before.inode != origin.inode
            || before.size > proof.start)
    {
        return Err(Error::Uncertain);
    }
    let latest = stamp(chat)?.ok_or(Error::Uncertain)?;
    if latest.device != origin.device
        || latest.inode != origin.inode
        || latest.size < origin.end
        || latest.size == origin.end && latest.modified != origin.modified
    {
        return Err(Error::Uncertain);
    }
    for event in proof.iter() {
        if event["session_id"] != session || event["client_request_id"] != receipt["request_id"] {
            continue;
        }
        let accepted = match event["type"].as_str() {
            Some("turn_started") => json!({"queued":false,"run_id":event["run_id"]}),
            Some("turn_queued") => {
                json!({"queued":true,"queued_id":event["queued_id"],"position":event.get("position").cloned().unwrap_or(json!(1))})
            }
            _ => continue,
        };
        return if &super::response(&accepted)? == result {
            Ok(())
        } else {
            Err(Error::Uncertain)
        };
    }
    Err(Error::Uncertain)
}
fn open(chat: &Directory) -> Result<Option<File>> {
    match chat.open_read("events.jsonl") {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Uncertain),
    }
}
pub(super) fn stamp(chat: &Directory) -> Result<Option<Stamp>> {
    open(chat)?
        .map(|file| Stamp::read(&file).map_err(disk))
        .transpose()
}
pub(super) fn recover(chat: &Directory, session: &str, receipt: &Value) -> Result<Option<Value>> {
    let before = Stamp::parse(&receipt["journal"])?;
    let Some(mut file) = open(chat)? else {
        return if before.is_some() {
            Err(Error::Uncertain)
        } else {
            Ok(None)
        };
    };
    let through = Stamp::read(&file).map_err(disk)?;
    let offset = before.as_ref().map_or(0, |stamp| stamp.size);
    if let Some(before) = &before
        && (before.device != through.device
            || before.inode != through.inode
            || before.size > through.size
            || before.size == through.size && before.modified != through.modified)
    {
        return Err(Error::Uncertain);
    }
    if through.size.saturating_sub(offset) > SCAN_LIMIT {
        return Err(Error::Uncertain);
    }
    file.seek(SeekFrom::Start(offset)).map_err(disk)?;
    let mut reader = BufReader::new(file.take(through.size - offset));
    let mut response: Option<Value> = None;
    loop {
        let mut line = Vec::new();
        let count = Read::by_ref(&mut reader)
            .take(RECORD_LIMIT + 1)
            .read_until(b'\n', &mut line)
            .map_err(disk)?;
        if count == 0 {
            break;
        }
        if count as u64 > RECORD_LIMIT || line.last() != Some(&b'\n') {
            return Err(Error::Uncertain);
        }
        let event = decode(&line)?;
        if event["session_id"] != session {
            return Err(Error::Uncertain);
        }
        if event["client_request_id"] != receipt["request_id"] {
            continue;
        }
        let next = match event["type"].as_str() {
            Some("turn_started") => Some(json!({"queued":false,"run_id":event["run_id"]})),
            Some("turn_queued") => Some(
                json!({"queued":true,"queued_id":event["queued_id"],"position":event.get("position").cloned().unwrap_or(json!(1))}),
            ),
            _ => None,
        };
        if let Some(next) = next {
            let next = super::response(&next)?;
            if let Some(previous) = &response {
                let queue_transition = previous["queued"] == true
                    && next["queued"] == false
                    && event["queued_id"] == previous["queued_id"];
                let same_queue = previous["queued"] == true
                    && next["queued"] == true
                    && previous["queued_id"] == next["queued_id"];
                if previous != &next && !queue_transition && !same_queue {
                    return Err(Error::Uncertain);
                }
            } else {
                response = Some(next);
            }
        }
    }
    let latest = stamp(chat)?.ok_or(Error::Uncertain)?;
    if latest.device != through.device
        || latest.inode != through.inode
        || latest.size < through.size
        || latest.size == through.size && latest.modified != through.modified
    {
        return Err(Error::Uncertain);
    }
    Ok(response)
}
