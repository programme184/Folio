//! Optional host adapter for Rust page scanning with the maintained Python
//! egress/source-proof policy. It is not the independent HTTP implementation.
use agentsdock_chat::{page, sequence::Sequence};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::path::Path;

type PythonPage = (Vec<Py<PyAny>>, String, usize, usize, usize);

pub(crate) fn sequence(value: &str) -> PyResult<Sequence> {
    if value == "0" {
        return Ok(Sequence::zero());
    }
    Sequence::positive(value.into())
        .ok_or_else(|| PyValueError::new_err("event cursor must be a nonnegative decimal integer"))
}

#[pyfunction]
#[pyo3(signature = (path, after, before, limit, tail, project))]
pub fn event_page<'py>(
    py: Python<'py>,
    path: &str,
    after: &str,
    before: Option<&str>,
    limit: usize,
    tail: bool,
    project: Bound<'py, PyAny>,
) -> PyResult<PythonPage> {
    let after = sequence(after)?;
    let before = before.map(sequence).transpose()?;
    let json = py.import("json")?;
    let result = page::read_projected_page::<PyErr, _, Py<PyAny>>(
        Path::new(path),
        page::Options {
            after: &after,
            before: before.as_ref(),
            limit,
            tail,
        },
        |event| {
            let raw = serde_json::to_string(&event)
                .map_err(|error| PyValueError::new_err(error.to_string()))?;
            let value = json.call_method1("loads", (raw,))?;
            let projected = project.call1((value,))?;
            Ok((!projected.is_none()).then(|| projected.unbind()))
        },
    )?;
    Ok((
        result.events,
        result.latest_seq.as_str().into(),
        result.event_count,
        result.omitted_before,
        result.omitted_after,
    ))
}
