//! Compatibility extension assembly. Feature logic lives in workspace crates.
use agentsdock_unread_projection as unread;
use pyo3::prelude::*;
mod chat_journal;
mod cross_chat;
mod event_catchup;
mod event_lines;
mod event_page;
mod identity;
mod journal_scan;
mod lifecycle;
mod sessions;
mod storage;

#[pyfunction]
fn api_contract_inventory_json() -> &'static str {
    agentsdock_contracts::baseline_json()
}

#[pymodule]
fn _agentsdock_journal_scan(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(
        chat_journal::journal_last_sequence,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(chat_journal::journal_repair_tail, module)?)?;
    module.add_function(wrap_pyfunction!(event_page::event_page, module)?)?;
    module.add_function(wrap_pyfunction!(event_lines::event_lines_fd, module)?)?;
    module.add_function(wrap_pyfunction!(event_catchup::event_catchup, module)?)?;
    module.add_class::<lifecycle::NativeStateLease>()?;
    module.add_class::<cross_chat::NativeCrossChatStore>()?;
    module.add_function(wrap_pyfunction!(
        sessions::session_model_operations,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(sessions::session_public, module)?)?;
    module.add_function(wrap_pyfunction!(sessions::session_model_json, module)?)?;
    module.add_function(wrap_pyfunction!(sessions::cleanup_session_files, module)?)?;
    module.add_function(wrap_pyfunction!(sessions::cleanup_session_roots, module)?)?;
    module.add_function(wrap_pyfunction!(lifecycle::acquire_state_lease, module)?)?;
    module.add_function(wrap_pyfunction!(api_contract_inventory_json, module)?)?;
    module.add_function(wrap_pyfunction!(identity::identity_token_matches, module)?)?;
    module.add_function(wrap_pyfunction!(identity::identity_bearer_token, module)?)?;
    module.add_function(wrap_pyfunction!(
        identity::identity_exact_header_secret,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        identity::identity_exact_native_header_authorized,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        identity::identity_ordinary_request_authorized,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        identity::identity_websocket_authorized,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        identity::identity_websocket_token_subprotocol,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(
        identity::identity_websocket_endpoint_subprotocol,
        module
    )?)?;
    module.add_function(wrap_pyfunction!(storage::write_session_snapshot, module)?)?;
    module.add_function(wrap_pyfunction!(storage::append_journal_record, module)?)?;
    module.add_function(wrap_pyfunction!(storage::append_journal_batch, module)?)?;
    module.add_function(wrap_pyfunction!(unread::project_unread_event, module)?)?;
    module.add_function(wrap_pyfunction!(unread::recover_unread_events, module)?)?;
    module.add(
        "BudgetExceeded",
        module.py().get_type::<journal_scan::BudgetExceeded>(),
    )?;
    module.add_function(wrap_pyfunction!(journal_scan::scan_record, module)?)?;
    module.add_function(wrap_pyfunction!(journal_scan::hash_record, module)?)?;
    Ok(())
}
