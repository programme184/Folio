//! Forward event pages for a fixed WebSocket catch-up boundary.
//! The HTTP host supplies the client visibility and redaction policy.
use crate::sequence::Sequence;
use serde_json::Value;
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Continuation {
    pub offset: u64,
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    /// Highest raw sequence scanned, including events hidden from the client.
    pub scanned: Sequence,
}

impl Continuation {
    fn initial(after: &Sequence) -> Self {
        Self {
            offset: 0,
            device: 0,
            inode: 0,
            size: 0,
            scanned: after.clone(),
        }
    }

    fn matches(&self, metadata: &Metadata) -> bool {
        self.device == metadata.dev()
            && self.inode == metadata.ino()
            && self.size <= metadata.len()
            && self.offset <= metadata.len()
    }
}

pub struct Page<T = Value> {
    pub events: Vec<T>,
    pub continuation: Continuation,
    /// True only when the fixed boundary was scanned.
    pub exhausted: bool,
}

/// Read at most `limit` client events. A failed projection is returned to the
/// caller; silently dropping it would advance the cursor past undelivered data.
/// The caller must send all returned events before advancing its sequence cursor.
pub fn read_page<E, F, T>(
    path: &Path,
    after: &Sequence,
    through: &Sequence,
    previous: Option<&Continuation>,
    limit: usize,
    mut project: F,
) -> Result<Page<T>, E>
where
    E: From<io::Error>,
    F: FnMut(Value) -> Result<Option<T>, E>,
{
    let mut continuation = previous
        .cloned()
        .unwrap_or_else(|| Continuation::initial(after));
    if through <= after {
        return Ok(Page {
            events: Vec::new(),
            continuation,
            exhausted: true,
        });
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Page {
                events: Vec::new(),
                continuation: Continuation::initial(after),
                exhausted: false,
            });
        }
        Err(error) => return Err(error.into()),
    };
    let opened = file.metadata().map_err(E::from)?;
    // A byte offset is valid only for the exact sequence cursor produced by
    // that page. Reusing it after a failed send with an older `after` would
    // silently skip rows even if the inode has not changed.
    let start =
        if previous.is_some_and(|cursor| cursor.matches(&opened) && cursor.scanned == *after) {
            continuation.offset
        } else {
            0
        };
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(start)).map_err(E::from)?;
    let mut events = Vec::new();
    let mut next_offset = start;
    let mut scanned = after.clone();
    let mut line = Vec::new();
    loop {
        let line_start = next_offset;
        line.clear();
        let count = reader.read_until(b'\n', &mut line).map_err(E::from)?;
        if count == 0 {
            break;
        }
        next_offset = reader.stream_position().map_err(E::from)?;
        let Ok(event) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(seq) = event
            .get("seq")
            .and_then(Value::as_number)
            .and_then(|number| Sequence::positive(number.to_string()))
        else {
            continue;
        };
        if &seq <= after {
            continue;
        }
        if &seq > through {
            next_offset = line_start;
            scanned = scanned.max(through.clone());
            break;
        }
        scanned = scanned.max(seq);
        if let Some(event) = project(event)? {
            events.push(event);
        }
        if events.len() >= limit.max(1) {
            break;
        }
    }
    let finished = reader.get_ref().metadata().map_err(E::from)?;
    let current = fs::metadata(path).ok();
    let stable = opened.dev() == finished.dev()
        && opened.ino() == finished.ino()
        && opened.len() <= finished.len()
        && next_offset <= finished.len()
        && current
            .as_ref()
            .is_some_and(|now| now.dev() == opened.dev() && now.ino() == opened.ino());
    let generation = if stable {
        &finished
    } else {
        current.as_ref().unwrap_or(&finished)
    };
    continuation = Continuation {
        offset: if stable { next_offset } else { 0 },
        device: generation.dev(),
        inode: generation.ino(),
        size: generation.len(),
        scanned: scanned.clone(),
    };
    Ok(Page {
        events,
        continuation,
        exhausted: scanned >= *through,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;
    use std::fs;

    fn seq(value: &str) -> Sequence {
        if value == "0" {
            Sequence::zero()
        } else {
            Sequence::positive(value.into()).unwrap()
        }
    }
    fn page(
        path: &Path,
        after: &str,
        through: &str,
        previous: Option<&Continuation>,
        limit: usize,
    ) -> Page {
        read_page::<io::Error, _, _>(path, &seq(after), &seq(through), previous, limit, |event| {
            Ok((event["type"] != "internal").then_some(event))
        })
        .unwrap()
    }

    #[test]
    fn pages_across_hidden_records_and_preserves_boundary() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"{\"seq\":1,\"type\":\"public\"}\n{\"seq\":2,\"type\":\"internal\"}\n{\"seq\":3,\"type\":\"public\"}\n{\"seq\":4,\"type\":\"public\"}\n")?;
        let first = page(&path, "1", "3", None, 1);
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.continuation.scanned.as_str(), "3");
        assert!(first.exhausted);
        assert!(first.continuation.offset < fs::metadata(&path)?.len());
        let next = page(&path, "3", "4", Some(&first.continuation), 1);
        assert_eq!(next.events[0]["seq"], 4);
        assert!(next.exhausted);
        Ok(())
    }

    #[test]
    fn stale_offset_rescans_replacement_by_sequence() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        fs::write(
            &path,
            b"{\"seq\":1,\"type\":\"public\"}\n{\"seq\":2,\"type\":\"public\"}\n",
        )?;
        let first = page(&path, "0", "2", None, 1);
        let replacement = dir.path().join("replacement");
        fs::write(&replacement, b"{\"seq\":2,\"type\":\"public\"}\n")?;
        fs::rename(replacement, &path)?;
        let next = page(&path, "1", "2", Some(&first.continuation), 1);
        assert_eq!(next.events[0]["seq"], 2);
        assert!(next.exhausted);
        Ok(())
    }

    #[test]
    fn shrunken_file_discards_byte_offset() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        fs::write(
            &path,
            b"{\"seq\":1,\"type\":\"public\"}\n{\"seq\":2,\"type\":\"public\"}\n",
        )?;
        let first = page(&path, "0", "2", None, 1);
        fs::write(&path, b"{\"seq\":2}\n")?;
        let second = page(&path, "1", "2", Some(&first.continuation), 1);
        assert_eq!(second.events[0]["seq"], 2);
        assert!(second.exhausted);
        Ok(())
    }

    #[test]
    fn retry_from_older_sequence_discards_byte_offset() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"{\"seq\":1}\n{\"seq\":2}\n{\"seq\":3}\n")?;
        let first = page(&path, "0", "3", None, 2);
        assert_eq!(first.continuation.scanned.as_str(), "2");
        let retry = page(&path, "0", "3", Some(&first.continuation), 3);
        assert_eq!(
            retry
                .events
                .iter()
                .map(|event| event["seq"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        Ok(())
    }

    #[test]
    fn huge_decimal_cursor_is_not_truncated() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        let huge = format!("1{}", "0".repeat(100));
        fs::write(&path, format!("{{\"seq\":{huge}}}\n"))?;
        let result = page(&path, "1", &huge, None, 1);
        assert_eq!(result.continuation.scanned.as_str(), huge);
        assert!(result.exhausted);
        Ok(())
    }

    #[test]
    fn replacement_during_projection_discards_byte_offset() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"{\"seq\":1}\n{\"seq\":2}\n")?;
        let replacement = dir.path().join("replacement");
        let first =
            read_page::<io::Error, _, _>(&path, &Sequence::zero(), &seq("2"), None, 1, |event| {
                fs::write(&replacement, b"{\"seq\":1}\n{\"seq\":2}\n")?;
                fs::rename(&replacement, &path)?;
                Ok(Some(event))
            })?;
        assert_eq!(first.events[0]["seq"], 1);
        assert_eq!(first.continuation.offset, 0);
        let second = page(&path, "1", "2", Some(&first.continuation), 1);
        assert_eq!(second.events[0]["seq"], 2);
        Ok(())
    }

    #[test]
    fn fixed_boundary_does_not_consume_later_event() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        fs::write(&path, b"{\"seq\":1}\n{\"seq\":2}\n")?;
        let first = page(&path, "0", "1", None, 10);
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.continuation.scanned.as_str(), "1");
        let second = page(&path, "1", "2", Some(&first.continuation), 10);
        assert_eq!(second.events[0]["seq"], 2);
        Ok(())
    }
}
