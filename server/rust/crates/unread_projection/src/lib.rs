//! Live unread provenance, operating on the existing session object in place.
//! Use Python integer operations at the bridge to preserve unbounded cursors.
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt};

const COUNTER: &str = "latest_non_job_agent_event_seq";
const CHECKPOINT: &str = "_non_job_agent_event_checkpoint_seq";
const PENDING: &str = "_non_job_agent_event_pending_seq";
const LAST_RUN: &str = "_non_job_agent_last_run";

fn text(dict: &Bound<'_, PyDict>, key: &str) -> PyResult<String> {
    match dict.get_item(key)? {
        Some(value) if value.is_truthy()? => Ok(value.str()?.to_str()?.to_owned()),
        _ => Ok(String::new()),
    }
}

fn exact_true(dict: &Bound<'_, PyDict>, key: &str) -> PyResult<bool> {
    Ok(dict.get_item(key)?.is_some_and(|value| {
        value.is_instance_of::<PyBool>() && value.is_truthy().unwrap_or(false)
    }))
}

fn integer<'py>(dict: &Bound<'py, PyDict>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    let py = dict.py();
    let value = match dict.get_item(key)? {
        Some(value) if value.is_truthy()? => value,
        _ => 0_i32.into_pyobject(py)?.into_any(),
    };
    py.get_type::<PyInt>().call1((value,))
}

fn advance(dict: &Bound<'_, PyDict>, key: &str, seq: &Bound<'_, PyAny>) -> PyResult<()> {
    let current = integer(dict, key)?;
    if seq.gt(&current)? {
        dict.set_item(key, seq)?;
    } else {
        dict.set_item(key, current)?;
    }
    Ok(())
}

fn scheduled(dict: &Bound<'_, PyDict>) -> PyResult<bool> {
    let nested_job = match dict.get_item("job")? {
        Some(job) => match job.cast::<PyDict>() {
            Ok(job) => !text(job, "id")?.trim().is_empty(),
            Err(_) => false,
        },
        None => false,
    };
    Ok(text(dict, "purpose")? == "scheduled_job"
        || !text(dict, "job_id")?.trim().is_empty()
        || nested_job
        || text(dict, "type")?.starts_with("job_"))
}

#[pyfunction]
pub fn project_unread_event(
    session: &Bound<'_, PyDict>,
    event: &Bound<'_, PyDict>,
    visible: bool,
    run_metadata: &Bound<'_, PyDict>,
) -> PyResult<()> {
    let py = session.py();
    let seq = integer(event, "seq")?;
    if seq.le(0)? {
        return Ok(());
    }
    if seq.eq(1)? && !integer(session, "latest_event_seq")?.is_truthy()? {
        if !session.contains(COUNTER)? {
            session.set_item(COUNTER, 0)?;
        }
        if !session.contains(CHECKPOINT)? {
            session.set_item(CHECKPOINT, 0)?;
        }
    }
    let known = session
        .get_item(COUNTER)?
        .is_some_and(|v| v.is_instance_of::<PyInt>())
        && session.contains(CHECKPOINT)?;
    let run_id = text(event, "run_id")?;
    let mut is_scheduled = scheduled(event)? || scheduled(run_metadata)?;
    if text(event, "type")? == "turn_started" && !run_id.is_empty() {
        let context = PyDict::new(py);
        context.set_item("run_id", &run_id)?;
        context.set_item("scheduled_job", is_scheduled)?;
        session.set_item(LAST_RUN, context)?;
    } else if !run_id.is_empty() {
        for key in ["active_run", LAST_RUN] {
            if let Some(candidate) = session.get_item(key)?
                && let Ok(context) = candidate.cast::<PyDict>()
                && context
                    .get_item("run_id")?
                    .is_some_and(|v| v.eq(&run_id).unwrap_or(false))
            {
                is_scheduled |= scheduled(context)? || exact_true(context, "scheduled_job")?;
            }
        }
    }
    if is_scheduled
        && !run_id.is_empty()
        && let Some(last) = session.get_item(LAST_RUN)?
        && let Ok(last) = last.cast::<PyDict>()
        && last
            .get_item("run_id")?
            .is_some_and(|v| v.eq(&run_id).unwrap_or(false))
    {
        let context = PyDict::new(py);
        context.set_item("run_id", &run_id)?;
        context.set_item("scheduled_job", true)?;
        session.set_item(LAST_RUN, context)?;
    }
    let imported = exact_true(event, "imported")? || run_id.starts_with("import_");
    if visible && !is_scheduled && !imported {
        advance(session, if known { COUNTER } else { PENDING }, &seq)?;
    }
    if known {
        advance(session, CHECKPOINT, &seq)?;
    }
    Ok(())
}

use pyo3::exceptions::PyInterruptedError;
use pyo3::types::PyTuple;
use std::collections::HashMap;

struct Run<'py> {
    first: Bound<'py, PyAny>,
    visible: Bound<'py, PyAny>,
    scheduled: bool,
    origin: bool,
}

fn maximum<'py>(a: Bound<'py, PyAny>, b: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    Ok(if b.gt(&a)? { b.clone() } else { a })
}

fn finish<'py>(
    id: String,
    run: Run<'py>,
    latest: &mut Bound<'py, PyAny>,
    unresolved: &mut HashMap<String, Vec<Run<'py>>>,
) -> PyResult<()> {
    if run.scheduled || !run.visible.is_truthy()? {
        return Ok(());
    }
    if run.origin {
        *latest = maximum(latest.clone(), &run.visible)?;
    } else {
        unresolved.entry(id).or_default().push(run);
    }
    Ok(())
}

/// Consume a fixed journal iterator and resolve missing run provenance with
/// at most one reverse pass. File ownership and extent stay in the facade.
#[pyfunction]
#[allow(clippy::too_many_arguments)]
pub fn recover_unread_events<'py>(
    records: Bound<'py, PyAny>,
    after: Bound<'py, PyAny>,
    mut latest: Bound<'py, PyAny>,
    last_run: Bound<'py, PyDict>,
    visible: Bound<'py, PyAny>,
    prior_events: Bound<'py, PyAny>,
    cancelled: Bound<'py, PyAny>,
    inode: Bound<'py, PyAny>,
    mut complete_offset: Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let py = records.py();
    let mut through = after.clone();
    let mut last_run = last_run.copy()?;
    let mut runs: HashMap<String, Run<'py>> = HashMap::new();
    let mut unresolved: HashMap<String, Vec<Run<'py>>> = HashMap::new();
    for row in records.try_iter()? {
        let row = row?;
        let row = row.cast::<PyTuple>()?;
        if !row.get_item(2)?.getattr("complete")?.is_truthy()? {
            break;
        }
        complete_offset = row.get_item(1)?;
        let event = row.get_item(0)?;
        let Ok(event) = event.cast::<PyDict>() else {
            continue;
        };
        let seq = integer(event, "seq")?;
        if seq.le(&after)? {
            continue;
        }
        through = maximum(through, &seq)?;
        let kind = text(event, "type")?;
        let run_id = text(event, "run_id")?;
        let is_visible = visible.call1((&kind, event))?.is_truthy()?
            && !exact_true(event, "imported")?
            && !run_id.starts_with("import_");
        let is_scheduled = scheduled(event)?;
        if run_id.is_empty() {
            if is_visible && !is_scheduled {
                latest = maximum(latest, &seq)?;
            }
            continue;
        }
        if kind == "turn_started"
            && let Some(run) = runs.remove(&run_id)
        {
            finish(run_id.clone(), run, &mut latest, &mut unresolved)?;
        }
        let run = runs.entry(run_id.clone()).or_insert_with(|| Run {
            first: seq.clone(),
            visible: 0_i32.into_pyobject(py).unwrap().into_any(),
            scheduled: false,
            origin: false,
        });
        run.scheduled |= is_scheduled;
        if kind == "turn_started" {
            run.origin = true;
            last_run = PyDict::new(py);
            last_run.set_item("run_id", &run_id)?;
            last_run.set_item("scheduled_job", is_scheduled)?;
        } else if is_scheduled
            && last_run
                .get_item("run_id")?
                .is_some_and(|v| v.eq(&run_id).unwrap_or(false))
        {
            last_run.set_item("scheduled_job", true)?;
        }
        if is_visible {
            run.visible = maximum(run.visible.clone(), &seq)?;
        }
        if matches!(kind.as_str(), "turn_finished" | "turn_stopped")
            && (run.scheduled || !run.visible.is_truthy()?)
        {
            runs.remove(&run_id);
        }
    }
    for (id, run) in runs {
        finish(id, run, &mut latest, &mut unresolved)?;
    }
    if !unresolved.is_empty() {
        for event in prior_events.call0()?.try_iter()? {
            let event = event?;
            let event = event.cast::<PyDict>()?;
            if cancelled.call0()?.is_truthy()? {
                return Err(PyInterruptedError::new_err("unread projection cancelled"));
            }
            let id = text(event, "run_id")?;
            if !unresolved.contains_key(&id) {
                continue;
            }
            let seq = integer(event, "seq")?;
            let is_scheduled = scheduled(event)?;
            if !is_scheduled && text(event, "type")? != "turn_started" {
                continue;
            }
            let candidates = unresolved.remove(&id).unwrap();
            let mut remaining = Vec::new();
            for run in candidates {
                if seq.ge(&run.first)? {
                    remaining.push(run);
                } else if !is_scheduled {
                    latest = maximum(latest, &run.visible)?;
                }
            }
            if !remaining.is_empty() {
                unresolved.insert(id, remaining);
            }
            if unresolved.is_empty() {
                break;
            }
        }
        for runs in unresolved.values() {
            for run in runs {
                latest = maximum(latest, &run.visible)?;
            }
        }
    }
    let result = PyDict::new(py);
    result.set_item(COUNTER, latest)?;
    result.set_item(CHECKPOINT, through)?;
    result.set_item(LAST_RUN, last_run)?;
    let journal = PyDict::new(py);
    journal.set_item("inode", inode)?;
    journal.set_item("offset", complete_offset)?;
    result.set_item("_non_job_agent_event_journal", journal)?;
    Ok(result)
}
