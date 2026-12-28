//! Session adapters. Projection transfers existing Python values by reference;
//! large prompts/cursors never cross a JSON serialization round-trip.
use agentsdock_sessions::{
    self as sessions,
    projection::{self, Metadata, Source},
};
use pyo3::{
    exceptions::{PyOSError, PyRuntimeError, PyValueError},
    prelude::*,
    types::{PyBool, PyDict, PyInt, PyString},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
fn selected_keys(dict: &Bound<'_, PyDict>, keys: &[&str]) -> PyResult<BTreeSet<String>> {
    keys.iter()
        .filter_map(|key| match dict.contains(*key) {
            Ok(true) => Some(Ok((*key).into())),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}
fn get<'py>(dict: &Bound<'py, PyDict>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    Ok(dict
        .get_item(key)?
        .unwrap_or_else(|| dict.py().None().into_bound(dict.py())))
}
fn truth(dict: &Bound<'_, PyDict>, key: &str) -> PyResult<bool> {
    get(dict, key)?.is_truthy()
}
fn positive(dict: &Bound<'_, PyDict>, key: &str) -> PyResult<bool> {
    let v = get(dict, key)?;
    Ok(v.is_instance_of::<PyInt>() && !v.is_instance_of::<PyBool>() && v.gt(0)?)
}
fn resolve<'py>(
    source: &Source,
    session: &Bound<'py, PyDict>,
    facts: &Bound<'py, PyDict>,
    maintenance: bool,
) -> PyResult<Bound<'py, PyAny>> {
    let py = session.py();
    match source {
        Source::Session(k) => get(session, k),
        Source::SessionOrDefault(k, fallback) => {
            let v = get(session, k)?;
            Ok(if v.is_truthy()? {
                v
            } else {
                PyString::intern(py, fallback).into_any()
            })
        }
        Source::Fact(k) => {
            if maintenance {
                let value = get(facts, "maintenance")?;
                let map = value.cast::<PyDict>()?;
                get(map, k)
            } else {
                get(facts, k)
            }
        }
        Source::Control(k) => {
            let value = get(facts, "subagent_control")?;
            get(value.cast::<PyDict>()?, k)
        }
        Source::Goal(k) => {
            let goal = get(session, "codex_goal")?;
            if let Ok(map) = goal.cast::<PyDict>() {
                get(map, k)
            } else {
                Ok(py.None().into_bound(py))
            }
        }
        Source::Constant(Value::Null) => Ok(py.None().into_bound(py)),
        Source::Constant(Value::Bool(v)) => Ok(v.into_pyobject(py)?.to_owned().into_any()),
        Source::Constant(Value::String(v)) => Ok(PyString::intern(py, v).into_any()),
        Source::Constant(_) => Err(PyRuntimeError::new_err("Unexpected projection constant")),
    }
}
#[pyfunction]
pub fn session_model_operations() -> Vec<&'static str> {
    let operations = vec![
        "route_projection",
        "delete_pairs_discover",
        "delete_pairs_plan",
        "recovery_staging",
        "recovery_normalize",
        "creation_backend",
        "creation_runtime_source",
        "creation_identities",
        "creation_record",
        "plan_update",
        "permission_catalog",
        "mark_read",
        "mark_unread",
        "mark_backend_started",
        "backend_locked",
        "provider_id",
        "sorted_indices",
        "sorted_ids",
        "missing_orders",
        "reorder",
        "adopt_auto_title",
        "casefold",
        "integer",
    ];
    // Never admit the complete host switch on an unsupported cleanup platform:
    // otherwise an error could occur only after a deletion committed.
    #[cfg(any(unix, windows))]
    let operations = operations
        .into_iter()
        .chain(["cleanup_session_files", "cleanup_session_roots"])
        .collect();
    operations
}
#[cfg(any(unix, windows))]
#[test]
fn session_switch_includes_both_cleanup_operations() {
    let operations = session_model_operations();
    assert!(operations.contains(&"cleanup_session_files"));
    assert!(operations.contains(&"cleanup_session_roots"));
}

#[pyfunction]
pub fn session_public<'py>(
    py: Python<'py>,
    session: Bound<'py, PyDict>,
    facts: Bound<'py, PyDict>,
    summary: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let control = get(&facts, "subagent_control")?;
    let control = control.cast::<PyDict>()?;
    let backend_locked =
        sessions::identity::backend_locked_with(truth(&session, "backend_locked")?, |key| {
            let value = get(&session, key)?;
            Ok::<_, PyErr>(if value.is_truthy()? {
                value.str()?.to_str()?.into()
            } else {
                String::new()
            })
        })?;
    let metadata = Metadata {
        present: selected_keys(
            &session,
            &[
                "latest_non_job_agent_event_seq",
                "_non_job_agent_event_checkpoint_seq",
                "unread_notification_level",
                "unread_notification_seq",
                "latest_notification_level",
                "latest_notification_message",
                "subagent_limit",
                "_codex_subagent_limit_applied",
                "codex_goal",
                "provider_connection",
            ],
        )?,
        ask_only: get(&session, "ask_only")?.is(true.into_pyobject(py)?),
        unread_recovery_pending: truth(&facts, "unread_recovery_pending")?,
        maintenance_present: truth(&facts, "maintenance")?,
        subagent_positive: positive(&session, "subagent_limit")?,
        control_supported: truth(control, "supported")?,
        control_applies_to: get(control, "applies_to")?.extract()?,
        control_application_state: control.contains("application_state")?,
        control_requested: !get(control, "requested_limit")?.is_none(),
        backend_locked,
        new_chat_title: get(&session, "title")?.eq("New chat")?,
        facts_present: selected_keys(
            &facts,
            &[
                "provider_connection_catalog",
                "codex_provider_control",
                "codex_provider_catalog",
            ],
        )?,
        emergency_present: !get(&facts, "emergency_alert")?.is_none(),
    };
    let plan = projection::plan(&metadata, summary);
    let out = PyDict::new(py);
    for field in plan.fields {
        out.set_item(
            PyString::intern(py, field.name),
            resolve(&field.source, &session, &facts, false)?,
        )?;
    }
    for (name, fields) in plan.maps {
        let map = PyDict::new(py);
        for field in fields {
            map.set_item(
                PyString::intern(py, field.name),
                resolve(
                    &field.source,
                    &session,
                    &facts,
                    name == "history_maintenance",
                )?,
            )?;
        }
        out.set_item(PyString::intern(py, name), map)?;
    }
    Ok(out)
}
#[pyfunction]
pub fn session_model_json(py: Python<'_>, operation: String, payload: String) -> PyResult<String> {
    py.detach(|| {
        let a: Value = agentsdock_contracts::json::parse(&payload).map_err(|e| e.to_string())?;
        let text = |k: &str| a[k].as_str().unwrap_or("");
        let rows = || {
            a["sessions"]
                .as_array()
                .ok_or(sessions::Error::Invalid("Session list required"))
        };
        let patches = |changes: std::collections::BTreeMap<String, sessions::Mutation>| {
            json!(
                changes
                    .into_iter()
                    .map(|(id, m)| (id, m.wire()))
                    .collect::<serde_json::Map<_, _>>()
            )
        };
        let result: sessions::Result<Value> = (|| {
            Ok(match operation.as_str() {
                "route_projection" => json!(sessions::deletion::routes::normalize(&a["routes"])),
                "delete_pairs_discover" => json!(sessions::deletion::pairs::discover(
                    a["deleted_routes"]
                        .as_array()
                        .ok_or(sessions::Error::Invalid("Missing delete routes"))?,
                    text("sid"),
                    &a["peers"]
                )?),
                "delete_pairs_plan" => patches(sessions::deletion::pairs::plan(
                    a["members"]
                        .as_array()
                        .ok_or(sessions::Error::Invalid("Missing delete members"))?,
                    &a["peers"],
                    a["audit_ids"]
                        .as_array()
                        .ok_or(sessions::Error::Invalid("Missing delete audit identities"))?,
                    text("now"),
                    a["audit_limit"]
                        .as_u64()
                        .ok_or(sessions::Error::Invalid("Missing delete audit limit"))?
                        as usize,
                )?),
                "recovery_staging" => {
                    let records: Vec<sessions::recovery::staging::Record> =
                        serde_json::from_value(a["records"].clone()).map_err(|_| {
                            sessions::Error::Invalid("Invalid staging observations")
                        })?;
                    let pending = serde_json::from_value(a["pending"].clone())
                        .map_err(|_| sessions::Error::Invalid("Invalid cleanup observations"))?;
                    let durable = serde_json::from_value(a["durable"].clone()).map_err(|_| {
                        sessions::Error::Invalid("Invalid durable cleanup observations")
                    })?;
                    serde_json::to_value(sessions::recovery::staging::plan(
                        &records, &pending, &durable,
                    ))
                    .map_err(|_| sessions::Error::Invalid("Invalid staging plan"))?
                }
                "recovery_normalize" => {
                    let observation = serde_json::from_value(a["observation"].clone())
                        .map_err(|_| sessions::Error::Invalid("Invalid restart observations"))?;
                    serde_json::to_value(sessions::recovery::normalize::plan(
                        &observation,
                        &sessions::recovery::normalize::Context {
                            defaults: &a["defaults"],
                            effort_aliases: &a["effort_aliases"],
                            efforts: &a["efforts"],
                            now: text("now"),
                        },
                    )?)
                    .map_err(|_| sessions::Error::Invalid("Invalid restart plan"))?
                }
                "creation_backend" => json!(sessions::creation::backend(
                    &a["request"],
                    text("default_backend")
                )?),
                "creation_runtime_source" => sessions::creation::runtime_source(
                    &a["request"],
                    text("backend"),
                    &a["defaults"],
                    &a["parent"],
                    a["fork"] == true,
                )?,
                "creation_identities" => sessions::creation::identities(
                    &a["request"],
                    text("backend"),
                    a["importing"] == true,
                )?,
                "creation_record" => sessions::creation::record(
                    &a["request"],
                    &a["identities"],
                    rows()?,
                    &sessions::creation::Context {
                        id: text("id"),
                        now: text("now"),
                        backend: text("backend"),
                        cwd: text("cwd"),
                        runtime: &a["runtime"],
                        defaults: &a["defaults"],
                        parent_id: &a["parent_id"],
                        provider_title: &a["provider_title"],
                        fork: a["fork"] == true,
                        importing: a["importing"] == true,
                        agent_created: a["agent_created"] == true,
                        max_prompt_chars: a["max_prompt_chars"]
                            .as_u64()
                            .ok_or(sessions::Error::Invalid("Missing prompt bound"))?
                            as usize,
                    },
                )?,
                "permission_catalog" => sessions::policy::catalog(),
                "plan_update" => sessions::update::plan(
                    &a["session"],
                    &a["patch"],
                    &a["runtime"],
                    rows()?,
                    &sessions::update::Context {
                        default_backend: text("default_backend"),
                        defaults: &a["defaults"],
                        max_prompt_chars: a["max_prompt_chars"]
                            .as_u64()
                            .ok_or(sessions::Error::Invalid("Missing prompt bound"))?
                            as usize,
                        subagent_control: &a["subagent_control"],
                        now: text("now"),
                    },
                )?
                .wire(),
                "mark_read" => {
                    sessions::read_state::mark_read(&a["session"], a.get("requested"), text("now"))?
                        .wire()
                }
                "mark_unread" => {
                    sessions::read_state::mark_unread(&a["session"], text("now"))?.wire()
                }
                "mark_backend_started" => sessions::identity::mark_backend_started(
                    &a["session"],
                    text("backend"),
                    text("default_backend"),
                    text("now"),
                )?
                .wire(),
                "backend_locked" => json!(sessions::identity::backend_locked(&a["session"])),
                "provider_id" => {
                    sessions::identity::provider_id(&a["session"], text("default_backend")).clone()
                }
                "sorted_indices" => json!(sessions::ordering::sorted_indices(rows()?)),
                "sorted_ids" => json!(
                    sessions::ordering::sorted(rows()?)
                        .into_iter()
                        .map(|r| r["id"].clone())
                        .collect::<Vec<_>>()
                ),
                "missing_orders" => patches(sessions::ordering::missing_orders(rows()?)),
                "reorder" => patches(sessions::ordering::reorder(
                    rows()?,
                    sessions::ordering::Reorder {
                        sid: text("sid"),
                        direction: a["direction"].as_str(),
                        target: a["target_id"].as_str(),
                        placement: a["placement"].as_str(),
                        target_folder: a["target_folder"].as_str(),
                        now: text("now"),
                    },
                )?),
                "adopt_auto_title" => match sessions::title::adopt(
                    &a["session"],
                    &a["request"],
                    &sessions::title::Context {
                        default_backend: text("default_backend"),
                        auto_titles_enabled: a["auto_titles_enabled"].as_bool().unwrap_or(true),
                        shutting_down: a["shutting_down"].as_bool().unwrap_or(false),
                        deleting: a["deleting"].as_bool().unwrap_or(false),
                        now: text("now"),
                    },
                ) {
                    Some(m) => m.wire(),
                    None => Value::Null,
                },
                "casefold" => json!(sessions::scalar::casefold(text("text"))),
                "integer" => sessions::scalar::number(&sessions::scalar::integer(&a["value"])?),
                _ => {
                    return Err(sessions::Error::Invalid(
                        "Unsupported session model operation",
                    ));
                }
            })
        })();
        let response = match result {
            Ok(value) => json!({"ok":value}),
            Err(error) => {
                let status = match error {
                    sessions::Error::Rule(status, _) | sessions::Error::Message(status, _) => {
                        status
                    }
                    _ => 400,
                };
                json!({"error":{"status":status,"message":error.to_string()}})
            }
        };
        serde_json::to_string(&response).map_err(|e| e.to_string())
    })
    .map_err(PyValueError::new_err)
}

#[pyfunction]
pub fn cleanup_session_files(py: Python<'_>, root: String, sid: String) -> PyResult<String> {
    py.detach(|| {
        let report = sessions::deletion::files::owned_files(std::path::Path::new(&root), &sid)
            .map_err(|e| PyOSError::new_err(e.to_string()))?;
        serde_json::to_string(&report).map_err(|e| PyValueError::new_err(e.to_string()))
    })
}
#[pyfunction]
pub fn cleanup_session_roots(
    py: Python<'_>,
    session_parent: String,
    diff_parent: String,
    sid: String,
) -> PyResult<String> {
    py.detach(|| {
        let mut report =
            sessions::deletion::files::local_tree(std::path::Path::new(&session_parent), &sid)
                .map_err(|e| PyOSError::new_err(e.to_string()))?;
        let other = sessions::deletion::files::local_tree(std::path::Path::new(&diff_parent), &sid)
            .map_err(|e| PyOSError::new_err(e.to_string()))?;
        report.removed += other.removed;
        report.failures.extend(other.failures);
        serde_json::to_string(&report).map_err(|e| PyValueError::new_err(e.to_string()))
    })
}
