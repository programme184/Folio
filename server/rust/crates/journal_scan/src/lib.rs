//! Bounded JSONL record projection used during the Python-to-Rust migration.
//! The Python facade still owns cursors and receipt objects; native code now
//! performs their bounded parsing and raw-byte hashing.

use agentsdock_unread_projection as unread;
use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyAny;
use std::collections::HashSet;

create_exception!(_agentsdock_journal_scan, BudgetExceeded, PyValueError);

enum ScanError {
    Budget(String),
    Invalid,
    Value(String),
    Python(PyErr),
}

impl From<PyErr> for ScanError {
    fn from(error: PyErr) -> Self {
        Self::Python(error)
    }
}

type ScanResult<T> = Result<T, ScanError>;
// An internal depth override cannot exhaust the native thread stack. The
// normal reader limit is 96; an iterative parser can remove this ceiling.
const MAX_NATIVE_RECURSION: usize = 1024;

#[derive(Clone)]
enum Segment {
    Key(Option<String>),
    Index,
}

struct Scanner<'py> {
    py: Python<'py>,
    stream: Bound<'py, PyAny>,
    now: Py<PyAny>,
    cancelled: Option<Py<PyAny>>,
    end: u64,
    deadline: f64,
    budget_seconds: Option<f64>,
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

fn check_scan_budget(
    py: Python<'_>,
    now: &Py<PyAny>,
    deadline: f64,
    budget_seconds: Option<f64>,
    cancelled: Option<&Py<PyAny>>,
) -> ScanResult<()> {
    if let Some(callback) = cancelled
        && callback.call0(py)?.extract::<bool>(py)?
    {
        return Err(ScanError::Budget("transcript scan cancelled".into()));
    }
    let current: f64 = now.call0(py)?.extract(py)?;
    if current >= deadline {
        let limit = budget_seconds
            .map(|seconds| format!(" ({seconds} seconds)"))
            .unwrap_or_default();
        return Err(ScanError::Budget(format!(
            "Transcript scan exceeded its processing time budget{limit}. Reading stopped before completion; this is a processing timeout, not a file-size limit."
        )));
    }
    Ok(())
}

impl<'py> Scanner<'py> {
    fn tell(&self) -> ScanResult<u64> {
        Ok(self.stream.call_method0("tell")?.extract()?)
    }

    fn check(&self) -> ScanResult<()> {
        check_scan_budget(
            self.py,
            &self.now,
            self.deadline,
            self.budget_seconds,
            self.cancelled.as_ref(),
        )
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
            self.stream.call_method1("read", (size,))?.extract()?
        } else {
            Vec::new()
        };
        if self.buffer.len() > size {
            return Err(ScanError::Value("transcript stream over-read".into()));
        }
        if let Some(newline) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let excess = self.buffer.len() - newline - 1;
            if excess > 0 {
                self.stream.call_method1("seek", (-(excess as i64), 1))?;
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

type RecordResult = (Option<Vec<u8>>, u64, bool, bool, bool);

/// Scan one record from the stream's current offset without crossing `end`.
/// The caller retains ownership of record count, raw receipts and file identity.
#[pyfunction]
#[pyo3(signature = (stream, end, now, deadline, budget_seconds, cancelled, project, strict, require_newline, allow_nul_padding, max_retained_bytes, retained_fields, max_nodes, max_depth, max_key_bytes, max_scalar_bytes, chunk_bytes))]
#[allow(clippy::too_many_arguments)]
fn scan_record<'py>(
    py: Python<'py>,
    stream: Bound<'py, PyAny>,
    end: u64,
    now: Py<PyAny>,
    deadline: f64,
    budget_seconds: Option<f64>,
    cancelled: Option<Py<PyAny>>,
    project: bool,
    strict: bool,
    require_newline: bool,
    allow_nul_padding: bool,
    max_retained_bytes: usize,
    retained_fields: Option<HashSet<String>>,
    max_nodes: Option<usize>,
    max_depth: usize,
    max_key_bytes: usize,
    max_scalar_bytes: usize,
    chunk_bytes: usize,
) -> PyResult<RecordResult> {
    let mut scanner = Scanner {
        py,
        stream,
        now,
        cancelled,
        end,
        deadline,
        budget_seconds,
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
    };
    let start = scanner.tell().map_err(to_python)?;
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
            scanner.drain().map_err(to_python)?;
            malformed = true;
            None
        }
        Err(error) => return Err(to_python(error)),
    };
    let stop = scanner.tell().map_err(to_python)?;
    if stop <= start {
        return Err(PyValueError::new_err(
            "transcript was truncated during reading",
        ));
    }
    if require_newline && !scanner.complete {
        return Err(PyValueError::new_err(
            "transcript cursor does not end on a complete line",
        ));
    }
    if strict
        && !padding
        && !value
            .as_ref()
            .is_some_and(|bytes| bytes.first() == Some(&b'{'))
    {
        return Err(PyValueError::new_err("transcript object expected"));
    }
    Ok((value, stop, scanner.complete, blank, malformed || blank))
}

fn to_python(error: ScanError) -> PyErr {
    match error {
        ScanError::Budget(message) => BudgetExceeded::new_err(message),
        ScanError::Invalid => PyValueError::new_err("malformed transcript record"),
        ScanError::Value(message) => PyValueError::new_err(message),
        ScanError::Python(error) => error,
    }
}

/// Hash one previously parsed raw record, restoring the stream position even
/// when the source is truncated, cancelled, or the digest raises.
#[pyfunction]
#[pyo3(signature = (stream, start, end, digest, now, deadline, budget_seconds, cancelled, chunk_bytes))]
#[allow(clippy::too_many_arguments)]
fn hash_record<'py>(
    py: Python<'py>,
    stream: Bound<'py, PyAny>,
    start: u64,
    end: u64,
    digest: Bound<'py, PyAny>,
    now: Py<PyAny>,
    deadline: f64,
    budget_seconds: Option<f64>,
    cancelled: Option<Py<PyAny>>,
    chunk_bytes: usize,
) -> PyResult<()> {
    let saved: u64 = stream.call_method0("tell")?.extract()?;
    let operation = (|| -> PyResult<()> {
        stream.call_method1("seek", (start,))?;
        let mut remaining = end.saturating_sub(start);
        while remaining > 0 {
            check_scan_budget(py, &now, deadline, budget_seconds, cancelled.as_ref())
                .map_err(to_python)?;
            let amount = usize::try_from(remaining)
                .unwrap_or(usize::MAX)
                .min(chunk_bytes.max(1));
            let chunk: Vec<u8> = stream.call_method1("read", (amount,))?.extract()?;
            if chunk.is_empty() {
                return Err(PyValueError::new_err(
                    "transcript was truncated during record hashing",
                ));
            }
            if chunk.len() > amount {
                return Err(PyValueError::new_err(
                    "transcript stream over-read during record hashing",
                ));
            }
            digest.call_method1("update", (chunk.as_slice(),))?;
            remaining -= chunk.len() as u64;
        }
        Ok(())
    })();
    stream.call_method1("seek", (saved,))?;
    operation
}

#[pymodule]
fn _agentsdock_journal_scan(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(
        agentsdock_storage::write_session_snapshot,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        agentsdock_storage::append_journal_record,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        agentsdock_storage::append_journal_batch,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(unread::project_unread_event, module)?)?;
    module.add_function(wrap_pyfunction!(unread::recover_unread_events, module)?)?;
    module.add("BudgetExceeded", module.py().get_type::<BudgetExceeded>())?;
    module.add_function(wrap_pyfunction!(scan_record, module)?)?;
    module.add_function(wrap_pyfunction!(hash_record, module)?)?;
    Ok(())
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
