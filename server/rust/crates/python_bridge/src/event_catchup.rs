//! Optional Rust catch-up scanning with maintained Python egress projection.
use agentsdock_chat::catchup::{self, Continuation};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::path::Path;

type Cursor = (u64, u64, u64, u64, String);
type PythonCatchup = (Vec<Py<PyAny>>, Cursor, bool);

#[pyfunction]
#[pyo3(signature = (path, after, through, previous, limit, project))]
pub fn event_catchup<'py>(
    py: Python<'py>,
    path: &str,
    after: &str,
    through: &str,
    previous: Option<Cursor>,
    limit: usize,
    project: Bound<'py, PyAny>,
) -> PyResult<PythonCatchup> {
    let after = super::event_page::sequence(after)?;
    let through = super::event_page::sequence(through)?;
    let previous = previous
        .map(|(offset, device, inode, size, scanned)| {
            Ok::<_, PyErr>(Continuation {
                offset,
                device,
                inode,
                size,
                scanned: super::event_page::sequence(&scanned)?,
            })
        })
        .transpose()?;
    let json = py.import("json")?;
    let page = catchup::read_page::<PyErr, _, Py<PyAny>>(
        Path::new(path),
        &after,
        &through,
        previous.as_ref(),
        limit,
        |event| {
            let raw = serde_json::to_string(&event)
                .map_err(|error| PyValueError::new_err(error.to_string()))?;
            let value = json.call_method1("loads", (raw,))?;
            let projected = project.call1((value,))?;
            Ok((!projected.is_none()).then(|| projected.unbind()))
        },
    )?;
    let cursor = page.continuation;
    Ok((
        page.events,
        (
            cursor.offset,
            cursor.device,
            cursor.inode,
            cursor.size,
            cursor.scanned.as_str().into(),
        ),
        page.exhausted,
    ))
}
