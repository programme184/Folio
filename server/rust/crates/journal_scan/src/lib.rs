//! Bounded JSONL grammar and projection independent of the host runtime.
//! I/O, cancellation and clocks are ports supplied by the caller.
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};

#[derive(Debug)]
pub enum ScanError {
    Budget(String),
    Invalid,
    Value(String),
    Input(Box<dyn std::error::Error + Send + Sync>),
}
impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Budget(message) | Self::Value(message) => f.write_str(message),
            Self::Invalid => f.write_str("malformed transcript record"),
            Self::Input(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for ScanError {}
impl From<std::io::Error> for ScanError {
    fn from(error: std::io::Error) -> Self {
        Self::Input(Box::new(error))
    }
}
pub type ScanResult<T> = Result<T, ScanError>;

pub trait ScanInput {
    fn position(&mut self) -> ScanResult<u64>;
    fn seek(&mut self, position: u64) -> ScanResult<()>;
    fn read_chunk(&mut self, maximum: usize) -> ScanResult<Vec<u8>>;
    fn check_budget(&mut self) -> ScanResult<()>;
}

/// Native files and cursors use this adapter; it never calls an interpreter.
pub struct ReaderInput<R, F> {
    reader: R,
    check: F,
}
impl<R, F> ReaderInput<R, F> {
    pub fn new(reader: R, check: F) -> Self {
        Self { reader, check }
    }
    pub fn into_inner(self) -> R {
        self.reader
    }
}
impl<R: Read + Seek, F: FnMut() -> ScanResult<()>> ScanInput for ReaderInput<R, F> {
    fn position(&mut self) -> ScanResult<u64> {
        Ok(self.reader.stream_position()?)
    }
    fn seek(&mut self, position: u64) -> ScanResult<()> {
        self.reader.seek(SeekFrom::Start(position))?;
        Ok(())
    }
    fn read_chunk(&mut self, maximum: usize) -> ScanResult<Vec<u8>> {
        let mut bytes = vec![0; maximum];
        let length = self.reader.read(&mut bytes)?;
        bytes.truncate(length);
        Ok(bytes)
    }
    fn check_budget(&mut self) -> ScanResult<()> {
        (self.check)()
    }
}

#[derive(Clone)]
pub struct ScanOptions {
    pub end: u64,
    pub chunk_bytes: usize,
    pub project: bool,
    pub strict: bool,
    pub require_newline: bool,
    pub allow_nul_padding: bool,
    pub retained_fields: Option<HashSet<String>>,
    pub max_retained_bytes: usize,
    pub max_nodes: Option<usize>,
    pub max_depth: usize,
    pub max_key_bytes: usize,
    pub max_scalar_bytes: usize,
}
impl ScanOptions {
    pub fn native_import(end: u64) -> Self {
        Self {
            end,
            chunk_bytes: 65536,
            project: true,
            strict: false,
            require_newline: true,
            allow_nul_padding: false,
            retained_fields: None,
            max_retained_bytes: 32 * 1024 * 1024,
            max_nodes: Some(250_000),
            max_depth: 96,
            max_key_bytes: 4096,
            max_scalar_bytes: 1024,
        }
    }
}

// An internal depth override cannot exhaust the native thread stack. The
// normal reader limit is 96; an iterative parser can remove this ceiling.
const MAX_NATIVE_RECURSION: usize = 1024;

#[derive(Clone)]
enum Segment {
    Key(Option<String>),
    Index,
}

struct Scanner<'a, I: ScanInput> {
    input: &'a mut I,
    end: u64,
    chunk_bytes: usize,
    project: bool,
    retained_fields: Option<HashSet<String>>,
    max_retained: usize,
    retained: usize,
    max_nodes: Option<usize>,
    nodes: usize,
    max_depth: usize,
    max_key: usize,
    max_scalar: usize,
    buffer: Vec<u8>,
    index: usize,
    final_chunk: bool,
    complete: bool,
    sequence: Option<String>,
    collect_sequence: bool,
}

fn byte_amount(size: usize) -> String {
    let digits = size.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if size >= 1024 * 1024 {
        format!(
            "{grouped} bytes ({:.2} MiB)",
            size as f64 / (1024 * 1024) as f64
        )
    } else {
        format!("{grouped} bytes")
    }
}

fn is_opaque(path: &[Segment]) -> bool {
    let key = |i: usize, text: &str| matches!(path.get(i), Some(Segment::Key(Some(value))) if value == text);
    if path.len() == 2 && key(0, "payload") && key(1, "output") {
        return true;
    }
    if path.len() > 3 {
        let content = (key(0, "message") || key(0, "payload")) && key(1, "content");
        if content && matches!(path.get(2), Some(Segment::Index)) {
            let tail = &path[3..];
            if key(0, "message")
                && tail.len() == 1
                && matches!(&tail[0], Segment::Key(Some(v)) if v == "content" || v == "input")
            {
                return true;
            }
            if tail.len() == 2
                && matches!((&tail[0], &tail[1]), (Segment::Key(Some(a)), Segment::Key(Some(b))) if (a == "source" && b == "data") || (a == "image_url" && b == "url"))
            {
                return true;
            }
            if tail.len() == 1 && matches!(&tail[0], Segment::Key(Some(v)) if v == "image_url") {
                return true;
            }
        }
    }
    false
}

impl<I: ScanInput> Scanner<'_, I> {
    fn tell(&mut self) -> ScanResult<u64> {
        self.input.position()
    }
    fn check(&mut self) -> ScanResult<()> {
        self.input.check_budget()
    }
    fn fill(&mut self) -> ScanResult<bool> {
        if self.index < self.buffer.len() {
            return Ok(true);
        }
        if self.final_chunk {
            return Ok(false);
        }
        self.check()?;
        let remaining = self.end.saturating_sub(self.tell()?);
        let size = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(self.chunk_bytes);
        self.buffer = if size > 0 {
            self.input.read_chunk(size)?
        } else {
            Vec::new()
        };
        if self.buffer.len() > size {
            return Err(ScanError::Value("transcript stream over-read".into()));
        }
        if let Some(newline) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let excess = self.buffer.len() - newline - 1;
            if excess > 0 {
                let position = self.input.position()?;
                self.input.seek(position - excess as u64)?;
                self.buffer.truncate(newline + 1);
            }
        }
        self.index = 0;
        self.complete = self.buffer.ends_with(b"\n");
        self.final_chunk = self.complete || self.buffer.is_empty() || self.tell()? >= self.end;
        Ok(!self.buffer.is_empty())
    }

    fn peek(&mut self) -> ScanResult<Option<u8>> {
        Ok(if self.fill()? {
            Some(self.buffer[self.index])
        } else {
            None
        })
    }

    fn take(&mut self) -> ScanResult<u8> {
        let byte = self.peek()?.ok_or(ScanError::Invalid)?;
        self.index += 1;
        Ok(byte)
    }

    fn space(&mut self) -> ScanResult<()> {
        while matches!(self.peek()?, Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.index += 1;
        }
        Ok(())
    }

    fn reserve(&mut self, size: usize) -> ScanResult<()> {
        self.retained = self.retained.saturating_add(size);
        if self.retained > self.max_retained {
            return Err(ScanError::Budget(format!(
                "Single transcript record retained text/metadata exceeds its import budget: observed at least {}; limit {}. This includes accounting overhead, not the total conversation file size.",
                byte_amount(self.retained),
                byte_amount(self.max_retained)
            )));
        }
        Ok(())
    }

    fn validate_utf8(pending: &mut Vec<u8>, piece: &[u8]) -> ScanResult<()> {
        if piece.is_empty() {
            return Ok(());
        }
        let mut combined = Vec::with_capacity(pending.len() + piece.len());
        combined.extend_from_slice(pending);
        combined.extend_from_slice(piece);
        pending.clear();
        if let Err(error) = std::str::from_utf8(&combined) {
            if error.error_len().is_some() {
                return Err(ScanError::Invalid);
            }
            pending.extend_from_slice(&combined[error.valid_up_to()..]);
        }
        Ok(())
    }

    fn string(&mut self, retain: bool, key: bool) -> ScanResult<Option<Vec<u8>>> {
        if self.take()? != b'"' {
            return Err(ScanError::Invalid);
        }
        let mut output = retain.then(|| vec![b'"']);
        let mut size = 0usize;
        let mut pending = Vec::new();
        loop {
            if !self.fill()? {
                return Err(ScanError::Invalid);
            }
            let stop = self.buffer[self.index..]
                .iter()
                .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
                .map(|relative| self.index + relative)
                .unwrap_or(self.buffer.len());
            let piece = &self.buffer[self.index..stop];
            Self::validate_utf8(&mut pending, piece)?;
            if retain {
                let copied = piece.to_vec();
                self.reserve(copied.len())?;
                if let Some(out) = &mut output {
                    out.extend_from_slice(&copied);
                }
                size += copied.len();
                if key && size > self.max_key {
                    return Err(ScanError::Budget(format!(
                        "Single transcript record contains an oversized JSON field name: observed at least {}; limit {}.",
                        byte_amount(size),
                        byte_amount(self.max_key)
                    )));
                }
            }
            self.index = stop;
            if stop == self.buffer.len() {
                continue;
            }
            let special = self.take()?;
            if special == b'"' {
                if !pending.is_empty() {
                    return Err(ScanError::Invalid);
                }
                if let Some(out) = &mut output {
                    out.push(b'"');
                }
                return Ok(output);
            }
            if special != b'\\' || !pending.is_empty() {
                return Err(ScanError::Invalid);
            }
            let escape = self.take()?;
            let mut raw = vec![b'\\', escape];
            if escape == b'u' {
                for _ in 0..4 {
                    let digit = self.take()?;
                    if !digit.is_ascii_hexdigit() {
                        return Err(ScanError::Invalid);
                    }
                    raw.push(digit);
                }
            } else if !b"\"\\/bfnrt".contains(&escape) {
                return Err(ScanError::Invalid);
            }
            if retain {
                self.reserve(raw.len())?;
                size += raw.len();
                if key && size > self.max_key {
                    return Err(ScanError::Budget(format!(
                        "Single transcript record contains an oversized JSON field name: observed at least {}; limit {}.",
                        byte_amount(size),
                        byte_amount(self.max_key)
                    )));
                }
                if let Some(out) = &mut output {
                    out.extend_from_slice(&raw);
                }
            }
        }
    }

    fn value(
        &mut self,
        path: &mut Vec<Segment>,
        mut retain: bool,
        depth: usize,
    ) -> ScanResult<Option<Vec<u8>>> {
        let sequence_field = self.collect_sequence
            && path.len() == 1
            && matches!(&path[0], Segment::Key(Some(key)) if key == "seq");
        if sequence_field {
            // JSON duplicate-key semantics: only the last root seq is evidence.
            self.sequence = None;
        }
        self.nodes += 1;
        let depth_limit = self.max_depth.min(MAX_NATIVE_RECURSION);
        if depth > depth_limit {
            return Err(ScanError::Budget(format!(
                "Single transcript record exceeds the JSON nesting limit: observed depth {depth}; limit {}.",
                depth_limit
            )));
        }
        if self.max_nodes.is_some_and(|limit| self.nodes > limit) {
            return Err(ScanError::Budget(format!(
                "Single transcript record exceeds the JSON value-count limit: observed at least {} values; limit {}.",
                self.nodes,
                self.max_nodes.unwrap()
            )));
        }
        self.space()?;
        if let (Some(fields), Some(Segment::Key(Some(first)))) =
            (&self.retained_fields, path.first())
        {
            if !fields.contains(first) {
                retain = false;
            }
        } else if self.retained_fields.is_some() && !path.is_empty() {
            retain = false;
        }
        if self.project && is_opaque(path) {
            retain = false;
        }
        if retain {
            self.reserve(64)?;
        }
        match self.peek()? {
            Some(b'"') => self.string(retain, false),
            Some(b'{' | b'[') => {
                let open = self.take()?;
                let object = open == b'{';
                let close = if object { b'}' } else { b']' };
                let mut out = retain.then(|| vec![open]);
                self.space()?;
                if self.peek()? == Some(close) {
                    self.take()?;
                    if let Some(bytes) = &mut out {
                        bytes.push(close);
                    }
                    return Ok(out);
                }
                let mut index = 0;
                loop {
                    let key_bytes = if object {
                        self.space()?;
                        let keep_key = retain || self.retained_fields.is_none() || self.project;
                        let key_bytes = self.string(keep_key, true)?;
                        self.space()?;
                        if self.take()? != b':' {
                            return Err(ScanError::Invalid);
                        }
                        key_bytes
                    } else {
                        None
                    };
                    if object {
                        let key = key_bytes
                            .as_ref()
                            .and_then(|bytes| serde_json::from_slice::<String>(bytes).ok());
                        path.push(Segment::Key(key));
                    } else {
                        path.push(Segment::Index);
                    }
                    let value = self.value(path, retain, depth + 1)?;
                    path.pop();
                    if let Some(bytes) = &mut out {
                        if index > 0 {
                            bytes.push(b',');
                        }
                        if object {
                            bytes.extend_from_slice(key_bytes.as_ref().ok_or(ScanError::Invalid)?);
                            bytes.push(b':');
                        }
                        bytes.extend_from_slice(value.as_deref().unwrap_or(b"null"));
                    }
                    self.space()?;
                    let delimiter = self.take()?;
                    if delimiter == close {
                        if let Some(bytes) = &mut out {
                            bytes.push(close);
                        }
                        return Ok(out);
                    }
                    if delimiter != b',' {
                        return Err(ScanError::Invalid);
                    }
                    index += 1;
                }
            }
            _ => {
                let mut token = Vec::new();
                while let Some(byte) = self.peek()? {
                    if b" \r\n\t,]}".contains(&byte) {
                        break;
                    }
                    token.push(self.take()?);
                    if token.len() > self.max_scalar {
                        return Err(ScanError::Budget(format!(
                            "Single transcript record contains an oversized JSON scalar (number or literal): observed at least {}; limit {}.",
                            byte_amount(token.len()),
                            byte_amount(self.max_scalar)
                        )));
                    }
                }
                if !matches!(
                    token.as_slice(),
                    b"true" | b"false" | b"null" | b"NaN" | b"Infinity" | b"-Infinity"
                ) && !valid_number(&token)
                {
                    return Err(ScanError::Invalid);
                }
                if sequence_field
                    && token
                        .first()
                        .is_some_and(|byte| matches!(byte, b'1'..=b'9'))
                    && token.iter().all(u8::is_ascii_digit)
                {
                    // Keep decimal digits rather than narrowing a Python cursor
                    // to u64. The parser's scalar budget still applies.
                    self.sequence = Some(String::from_utf8(token.clone()).expect("ASCII digits"));
                }
                Ok(retain.then_some(token))
            }
        }
    }

    fn drain(&mut self) -> ScanResult<()> {
        while self.fill()? {
            self.index = self.buffer.len();
        }
        Ok(())
    }
}

fn valid_number(token: &[u8]) -> bool {
    let mut i = 0;
    if token.first() == Some(&b'-') {
        i += 1;
    }
    if i >= token.len() {
        return false;
    }
    if token[i] == b'0' {
        i += 1;
    } else if (b'1'..=b'9').contains(&token[i]) {
        while i < token.len() && token[i].is_ascii_digit() {
            i += 1;
        }
    } else {
        return false;
    }
    if i < token.len() && token[i] == b'.' {
        i += 1;
        let begin = i;
        while i < token.len() && token[i].is_ascii_digit() {
            i += 1;
        }
        if i == begin {
            return false;
        }
    }
    if i < token.len() && matches!(token[i], b'e' | b'E') {
        i += 1;
        if i < token.len() && matches!(token[i], b'+' | b'-') {
            i += 1;
        }
        let begin = i;
        while i < token.len() && token[i].is_ascii_digit() {
            i += 1;
        }
        if i == begin {
            return false;
        }
    }
    i == token.len()
}

pub type RecordResult = (Option<Vec<u8>>, u64, bool, bool, bool);

pub fn scan_record<I: ScanInput>(input: &mut I, options: ScanOptions) -> ScanResult<RecordResult> {
    let record = scan_record_impl(input, options, false)?;
    Ok((
        record.projected,
        record.end,
        record.complete,
        record.blank,
        record.malformed,
    ))
}

/// Metadata needed by native journal recovery without decoding through Python.
pub struct ScannedRecord {
    pub projected: Option<Vec<u8>>,
    pub end: u64,
    pub complete: bool,
    pub blank: bool,
    pub malformed: bool,
    pub sequence: Option<String>,
}

pub fn scan_record_details<I: ScanInput>(
    input: &mut I,
    options: ScanOptions,
) -> ScanResult<ScannedRecord> {
    scan_record_impl(input, options, true)
}

fn scan_record_impl<I: ScanInput>(
    input: &mut I,
    options: ScanOptions,
    collect_sequence: bool,
) -> ScanResult<ScannedRecord> {
    let ScanOptions {
        end,
        chunk_bytes,
        project,
        strict,
        require_newline,
        allow_nul_padding,
        retained_fields,
        max_retained_bytes,
        max_nodes,
        max_depth,
        max_key_bytes,
        max_scalar_bytes,
    } = options;
    let mut scanner = Scanner {
        input,
        end,
        chunk_bytes: chunk_bytes.max(1),
        project,
        retained_fields,
        max_retained: max_retained_bytes,
        retained: 0,
        max_nodes,
        nodes: 0,
        max_depth,
        max_key: max_key_bytes,
        max_scalar: max_scalar_bytes,
        buffer: Vec::new(),
        index: 0,
        final_chunk: false,
        complete: false,
        sequence: None,
        collect_sequence,
    };
    let start = scanner.tell()?;
    let mut path = Vec::new();
    let mut blank = false;
    let mut malformed = false;
    let mut padding = false;
    let parsed = (|| -> ScanResult<Option<Vec<u8>>> {
        if allow_nul_padding && scanner.peek()? == Some(0) {
            while scanner.peek()? == Some(0) {
                scanner.index += 1;
            }
            if scanner.take()? != b'\n' || scanner.peek()?.is_some() {
                return Err(ScanError::Invalid);
            }
            padding = true;
            malformed = true;
            return Ok(None);
        }
        scanner.space()?;
        blank = scanner.peek()?.is_none();
        if blank {
            return Ok(None);
        }
        let value = scanner.value(&mut path, true, 0)?;
        scanner.space()?;
        if scanner.peek()?.is_some() {
            return Err(ScanError::Invalid);
        }
        Ok(value)
    })();
    let value = match parsed {
        Ok(value) => value,
        Err(ScanError::Invalid) if !strict => {
            scanner.drain()?;
            malformed = true;
            None
        }
        Err(error) => return Err(error),
    };
    let stop = scanner.tell()?;
    if stop <= start {
        return Err(ScanError::Value(
            "transcript was truncated during reading".into(),
        ));
    }
    if require_newline && !scanner.complete {
        return Err(ScanError::Value(
            "transcript cursor does not end on a complete line".into(),
        ));
    }
    if strict
        && !padding
        && !value
            .as_ref()
            .is_some_and(|bytes| bytes.first() == Some(&b'{'))
    {
        return Err(ScanError::Value("transcript object expected".into()));
    }
    let sequence = if malformed || blank {
        None
    } else {
        scanner.sequence
    };
    Ok(ScannedRecord {
        projected: value,
        end: stop,
        complete: scanner.complete,
        blank,
        malformed: malformed || blank,
        sequence,
    })
}

/// Hash an exact raw extent and restore the caller's cursor on all outcomes.
pub fn hash_record<I: ScanInput, F: FnMut(&[u8]) -> ScanResult<()>>(
    input: &mut I,
    start: u64,
    end: u64,
    chunk_bytes: usize,
    mut update: F,
) -> ScanResult<()> {
    let saved = input.position()?;
    let operation = (|| {
        input.seek(start)?;
        let mut remaining = end.saturating_sub(start);
        while remaining > 0 {
            input.check_budget()?;
            let amount = usize::try_from(remaining)
                .unwrap_or(usize::MAX)
                .min(chunk_bytes.max(1));
            let chunk = input.read_chunk(amount)?;
            if chunk.is_empty() {
                return Err(ScanError::Value(
                    "transcript was truncated during record hashing".into(),
                ));
            }
            if chunk.len() > amount {
                return Err(ScanError::Value(
                    "transcript stream over-read during record hashing".into(),
                ));
            }
            update(&chunk)?;
            remaining -= chunk.len() as u64;
        }
        Ok(())
    })();
    input.seek(saved)?;
    operation
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn number_grammar() {
        for input in [b"0".as_slice(), b"-1", b"1.2e+3", b"9E-2"] {
            assert!(valid_number(input));
        }
        for input in [b"".as_slice(), b"01", b"1.", b"+1", b"1e", b"1a"] {
            assert!(!valid_number(input));
        }
    }
    #[test]
    fn opaque_paths() {
        assert!(is_opaque(&[
            Segment::Key(Some("payload".into())),
            Segment::Key(Some("output".into()))
        ]));
        assert!(!is_opaque(&[
            Segment::Key(Some("unknown".into())),
            Segment::Key(Some("text".into()))
        ]));
    }
}
