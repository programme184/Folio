//! Reverse sequence discovery and crash-tail framing repair.
//! Callers hold the state lease and per-chat delivery ownership.
use crate::sequence::Sequence;
use agentsdock_journal_scan::{ReaderInput, ScanOptions, ScanResult, scan_record_details};
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

const CHUNK: usize = 256 * 1024;

/// Decoder policy is an application port. The compatibility adapter can use
/// the legacy JSON policy while the native host supplies bounded parsing.
pub trait SequenceDecoder {
    fn sequence(&mut self, record: &[u8], strict_utf8: bool) -> ScanResult<Option<Sequence>>;
}

pub struct NativeSequenceDecoder {
    pub options: ScanOptions,
}
impl SequenceDecoder for NativeSequenceDecoder {
    fn sequence(&mut self, record: &[u8], strict_utf8: bool) -> ScanResult<Option<Sequence>> {
        let text = if strict_utf8 {
            match std::str::from_utf8(record) {
                Ok(text) => std::borrow::Cow::Borrowed(text),
                Err(_) => return Ok(None),
            }
        } else {
            String::from_utf8_lossy(record)
        };
        let mut input = ReaderInput::new(Cursor::new(text.as_bytes()), || Ok(()));
        let mut options = self.options.clone();
        options.end = text.len() as u64;
        options.require_newline = false;
        let record = scan_record_details(&mut input, options)?;
        Ok(record.sequence.and_then(Sequence::positive))
    }
}

fn inspect<D: SequenceDecoder>(
    reversed: &mut [u8],
    decoder: &mut D,
) -> ScanResult<Option<Sequence>> {
    if reversed
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
    {
        return Ok(None);
    }
    reversed.reverse();
    decoder.sequence(reversed, false)
}

/// Retain only one candidate line. Reverse-byte accumulation avoids repeatedly
/// copying an ever-growing suffix for records larger than the read chunk.
pub fn last_sequence<D: SequenceDecoder>(path: &Path, decoder: &mut D) -> ScanResult<Sequence> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Sequence::zero()),
        Err(error) => return Err(error.into()),
    };
    let mut position = file.seek(SeekFrom::End(0))?;
    let mut reversed = Vec::new();
    let mut chunk = vec![0; CHUNK];
    while position > 0 {
        let length = (position.min(CHUNK as u64)) as usize;
        position -= length as u64;
        file.seek(SeekFrom::Start(position))?;
        file.read_exact(&mut chunk[..length])?;
        for byte in chunk[..length].iter().rev() {
            if *byte == b'\n' {
                if let Some(seq) = inspect(&mut reversed, decoder)? {
                    return Ok(seq);
                }
                reversed.clear();
            } else {
                reversed.push(*byte);
            }
        }
    }
    Ok(inspect(&mut reversed, decoder)?.unwrap_or_default())
}

pub fn repair_tail<D: SequenceDecoder>(path: &Path, decoder: &mut D) -> ScanResult<Sequence> {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Sequence::zero()),
        Err(error) => return Err(error.into()),
    };
    let size = file.seek(SeekFrom::End(0))?;
    if size == 0 {
        return Ok(Sequence::zero());
    }
    file.seek(SeekFrom::Start(size - 1))?;
    let mut final_byte = [0];
    file.read_exact(&mut final_byte)?;
    if final_byte[0] == b'\n' {
        return last_sequence(path, decoder);
    }
    let mut cursor = size;
    let mut line_start = 0;
    let mut chunk = vec![0; CHUNK];
    while cursor > 0 {
        let length = (cursor.min(CHUNK as u64)) as usize;
        cursor -= length as u64;
        file.seek(SeekFrom::Start(cursor))?;
        file.read_exact(&mut chunk[..length])?;
        if let Some(offset) = chunk[..length].iter().rposition(|byte| *byte == b'\n') {
            line_start = cursor + offset as u64 + 1;
            break;
        }
    }
    file.seek(SeekFrom::Start(line_start))?;
    let mut tail = Vec::new();
    Read::by_ref(&mut file)
        .take(size - line_start)
        .read_to_end(&mut tail)?;
    match decoder.sequence(&tail, true)? {
        Some(sequence) => {
            file.seek(SeekFrom::End(0))?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            Ok(sequence)
        }
        None => {
            file.set_len(line_start)?;
            file.sync_all()?;
            let _ = fs::remove_file(path.with_extension("idx"));
            last_sequence(path, decoder)
        }
    }
}
