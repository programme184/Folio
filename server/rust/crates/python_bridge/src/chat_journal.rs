//! Compatibility JSON policy adapter for native event-ledger file recovery.
use agentsdock_chat::{
    journal::{self, SequenceDecoder},
    sequence::Sequence,
};
use agentsdock_journal_scan::{ScanError, ScanResult};
use pyo3::exceptions::{PyException, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt};
use std::path::PathBuf;

struct LegacyJsonDecoder {
    loads: Py<PyAny>,
}
impl SequenceDecoder for LegacyJsonDecoder {
    fn sequence(&mut self, record: &[u8], strict_utf8: bool) -> ScanResult<Option<Sequence>> {
        let text = if strict_utf8 {
            match std::str::from_utf8(record) {
                Ok(text) => std::borrow::Cow::Borrowed(text),
                Err(_) => return Ok(None),
            }
        } else {
            String::from_utf8_lossy(record)
        };
        Python::attach(|py| {
            let decoded = (|| -> PyResult<Option<Sequence>> {
                let object = self.loads.call1(py, (text.as_ref(),))?;
                let Ok(event) = object.bind(py).cast::<PyDict>() else {
                    return Ok(None);
                };
                let Some(seq) = event.get_item("seq")? else {
                    return Ok(None);
                };
                if seq.is_instance_of::<PyBool>() || !seq.is_instance_of::<PyInt>() || !seq.gt(0)? {
                    return Ok(None);
                }
                Ok(Sequence::positive(seq.str()?.to_str()?.to_owned()))
            })();
            match decoded {
                Ok(sequence) => Ok(sequence),
                Err(error) if error.is_instance_of::<PyException>(py) => Ok(None),
                Err(error) => Err(ScanError::Input(Box::new(error))),
            }
        })
    }
}
fn to_python(error: ScanError) -> PyErr {
    match error {
        ScanError::Input(error) => match error.downcast::<PyErr>() {
            Ok(error) => *error,
            Err(error) => match error.downcast::<std::io::Error>() {
                Ok(error) => PyErr::from(*error),
                Err(error) => PyValueError::new_err(error.to_string()),
            },
        },
        error => PyValueError::new_err(error.to_string()),
    }
}

#[pyfunction]
pub fn journal_last_sequence(py: Python<'_>, path: PathBuf) -> PyResult<String> {
    let mut decoder = LegacyJsonDecoder {
        loads: py.import("json")?.getattr("loads")?.unbind(),
    };
    let sequence = py
        .detach(move || journal::last_sequence(&path, &mut decoder))
        .map_err(to_python)?;
    Ok(sequence.to_string())
}

#[pyfunction]
pub fn journal_repair_tail(py: Python<'_>, path: PathBuf) -> PyResult<String> {
    let mut decoder = LegacyJsonDecoder {
        loads: py.import("json")?.getattr("loads")?.unbind(),
    };
    let sequence = py
        .detach(move || journal::repair_tail(&path, &mut decoder))
        .map_err(to_python)?;
    Ok(sequence.to_string())
}
