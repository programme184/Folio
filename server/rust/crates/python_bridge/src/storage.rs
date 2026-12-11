//! Python adapter; the filesystem crate has no interpreter dependency.
use agentsdock_storage::{JournalBatch, append_record, atomic_snapshot};
use pyo3::prelude::*;
use std::path::PathBuf;

#[pyfunction]
pub fn write_session_snapshot(
    py: Python<'_>,
    path: PathBuf,
    text: String,
    durable: bool,
) -> PyResult<()> {
    py.detach(move || atomic_snapshot(&path, text.as_bytes(), durable))?;
    Ok(())
}

#[pyfunction]
pub fn append_journal_record(py: Python<'_>, path: PathBuf, record: Vec<u8>) -> PyResult<u64> {
    Ok(py.detach(move || append_record(&path, &record))?)
}

#[pyfunction]
pub fn append_journal_batch(
    py: Python<'_>,
    path: PathBuf,
    records: Bound<'_, PyAny>,
) -> PyResult<()> {
    let mut batch = py.detach(move || JournalBatch::open(&path))?;
    let result = (|| -> PyResult<()> {
        for record in records.try_iter()? {
            let bytes: Vec<u8> = record?.extract()?;
            py.detach(|| batch.append(&bytes))?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => py.detach(move || batch.commit())?,
        Err(error) => {
            py.detach(move || drop(batch));
            return Err(error);
        }
    }
    Ok(())
}
