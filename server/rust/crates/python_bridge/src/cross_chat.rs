//! Compatibility transport only: all selected SQL/transactions run in Rust.
use agentsdock_cross_chat::{Context, Error, Store};
use pyo3::{exceptions::PyRuntimeError, prelude::*};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Mutex};
#[pyclass]
pub struct NativeCrossChatStore {
    inner: Mutex<Store>,
}
#[pymethods]
impl NativeCrossChatStore {
    #[new]
    fn new(path: PathBuf) -> Self {
        Self {
            inner: Mutex::new(Store::new(path)),
        }
    }
    #[staticmethod]
    fn supports(operation: &str) -> bool {
        agentsdock_cross_chat::supports(operation)
    }
    fn call_json(
        &self,
        py: Python<'_>,
        operation: String,
        arguments: String,
        now: String,
        epoch: f64,
        instance: String,
    ) -> PyResult<String> {
        py.detach(|| {
            let args: Value =
                agentsdock_contracts::json::parse(&arguments).map_err(|e| e.to_string())?;
            let mut store = self
                .inner
                .lock()
                .map_err(|_| "Native cross-chat worker poisoned".to_owned())?;
            let response = match store.call(
                &operation,
                &args,
                Context {
                    now: &now,
                    epoch,
                    instance: &instance,
                },
            ) {
                Ok(value) => json!({"ok":value}),
                Err(error) => {
                    let (kind, status) = match &error {
                        Error::Rule { status, .. } => ("http", Some(*status)),
                        Error::Invalid(_) => ("invalid", None),
                        Error::Sql(rusqlite::Error::SqliteFailure(e, _))
                            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                        {
                            ("integrity", None)
                        }
                        Error::Sql(_) => ("sqlite", None),
                        Error::Io(_) => ("io", None),
                        Error::Mailbox(agentsdock_mailbox::Error::Conflict(_)) => {
                            ("mailbox_conflict", None)
                        }
                        Error::Mailbox(agentsdock_mailbox::Error::Invalid(_)) => ("invalid", None),
                        _ => ("state", None),
                    };
                    json!({"error":{"kind":kind,"status":status,"message":error.to_string()}})
                }
            };
            serde_json::to_string(&response).map_err(|e| e.to_string())
        })
        .map_err(PyRuntimeError::new_err)
    }
}
