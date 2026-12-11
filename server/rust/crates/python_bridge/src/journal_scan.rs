//! Python stream/clock/digest adapter for the runtime-independent scan engine.
use agentsdock_journal_scan::{RecordResult, ScanError, ScanInput, ScanOptions, ScanResult};
use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use std::collections::HashSet;

create_exception!(_agentsdock_journal_scan, BudgetExceeded, PyValueError);

fn from_python(error: PyErr) -> ScanError {
    ScanError::Input(Box::new(error))
}

fn to_python(error: ScanError) -> PyErr {
    match error {
        ScanError::Budget(message) => BudgetExceeded::new_err(message),
        ScanError::Invalid => PyValueError::new_err("malformed transcript record"),
        ScanError::Value(message) => PyValueError::new_err(message),
        ScanError::Input(error) => match error.downcast::<PyErr>() {
            Ok(error) => *error,
            Err(error) => PyValueError::new_err(error.to_string()),
        },
    }
}

struct PythonInput<'py> {
    py: Python<'py>,
    stream: Bound<'py, PyAny>,
    now: Py<PyAny>,
    deadline: f64,
    budget_seconds: Option<f64>,
    cancelled: Option<Py<PyAny>>,
}

impl ScanInput for PythonInput<'_> {
    fn position(&mut self) -> ScanResult<u64> {
        self.stream
            .call_method0("tell")
            .and_then(|value| value.extract())
            .map_err(from_python)
    }
    fn seek(&mut self, position: u64) -> ScanResult<()> {
        self.stream
            .call_method1("seek", (position,))
            .map(|_| ())
            .map_err(from_python)
    }
    fn read_chunk(&mut self, maximum: usize) -> ScanResult<Vec<u8>> {
        self.stream
            .call_method1("read", (maximum,))
            .and_then(|value| value.extract())
            .map_err(from_python)
    }
    fn check_budget(&mut self) -> ScanResult<()> {
        if let Some(callback) = &self.cancelled
            && callback
                .call0(self.py)
                .and_then(|value| value.extract::<bool>(self.py))
                .map_err(from_python)?
        {
            return Err(ScanError::Budget("transcript scan cancelled".into()));
        }
        let current: f64 = self
            .now
            .call0(self.py)
            .and_then(|value| value.extract(self.py))
            .map_err(from_python)?;
        if current >= self.deadline {
            let limit = self
                .budget_seconds
                .map(|seconds| format!(" ({seconds} seconds)"))
                .unwrap_or_default();
            return Err(ScanError::Budget(format!(
                "Transcript scan exceeded its processing time budget{limit}. Reading stopped before completion; this is a processing timeout, not a file-size limit."
            )));
        }
        Ok(())
    }
}

#[pyfunction]
#[pyo3(signature = (stream, end, now, deadline, budget_seconds, cancelled, project, strict, require_newline, allow_nul_padding, max_retained_bytes, retained_fields, max_nodes, max_depth, max_key_bytes, max_scalar_bytes, chunk_bytes))]
#[allow(clippy::too_many_arguments)]
pub fn scan_record<'py>(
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
    let mut input = PythonInput {
        py,
        stream,
        now,
        deadline,
        budget_seconds,
        cancelled,
    };
    let options = ScanOptions {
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
    };
    agentsdock_journal_scan::scan_record(&mut input, options).map_err(to_python)
}

#[pyfunction]
#[pyo3(signature = (stream, start, end, digest, now, deadline, budget_seconds, cancelled, chunk_bytes))]
#[allow(clippy::too_many_arguments)]
pub fn hash_record<'py>(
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
    let mut input = PythonInput {
        py,
        stream,
        now,
        deadline,
        budget_seconds,
        cancelled,
    };
    agentsdock_journal_scan::hash_record(&mut input, start, end, chunk_bytes, |bytes| {
        digest
            .call_method1("update", (bytes,))
            .map(|_| ())
            .map_err(from_python)
    })
    .map_err(to_python)
}
