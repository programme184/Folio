//! Interpreter adapter for the native process-lifetime state lease.
use agentsdock_lifecycle::{LeaseError, StateLease};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use std::path::PathBuf;

#[pyclass]
pub struct NativeStateLease {
    lease: Option<StateLease>,
}

#[pymethods]
impl NativeStateLease {
    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }
    fn __exit__(
        &mut self,
        _exc_type: &Bound<'_, PyAny>,
        _exc_value: &Bound<'_, PyAny>,
        _traceback: &Bound<'_, PyAny>,
    ) {
        self.lease.take();
    }
}

#[pyfunction]
pub fn acquire_state_lease(py: Python<'_>, path: PathBuf) -> PyResult<NativeStateLease> {
    let lease = py
        .detach(move || StateLease::acquire(&path))
        .map_err(|error| match error {
            LeaseError::Io(error) => PyErr::from(error),
            other => PyValueError::new_err(other.to_string()),
        })?;
    Ok(NativeStateLease { lease: Some(lease) })
}
