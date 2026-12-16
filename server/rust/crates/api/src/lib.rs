//! Native transport assembly. Feature handlers live in separate modules.
mod admin_codex_goals;
#[cfg(unix)]
mod admin_codex_provider;
mod native_control;
#[cfg(unix)]
mod native_turn_events;
mod public_client;
mod session_creation;
mod session_events;
mod session_facts;
mod session_metadata;
mod session_page;
mod session_updates;
#[cfg(unix)]
mod turn_admission;
#[cfg(unix)]
mod turn_control;
#[cfg(unix)]
mod turn_queue;
#[cfg(unix)]
mod working_directories;
#[cfg(unix)]
mod workspace;
use agentsdock_lifecycle::ProcessOwnership;
use axum::{Router, middleware};
pub use session_events::Hub as EventHub;
use std::sync::Arc;
#[cfg(unix)]
pub use turn_queue::{recover_started as recover_native_turns, resume as resume_native_queues};

pub struct ServiceState {
    pub token: String,
    pub ownership: Arc<ProcessOwnership>,
    pub sessions: agentsdock_sessions::registry::Registry,
    pub state_directory: std::path::PathBuf,
    pub default_backend: String,
    pub events: EventHub,
    pub native_desktop_preview: bool,
    #[cfg(unix)]
    pub codex_manager: Option<agentsdock_execution::codex::manager::Manager>,
    #[cfg(unix)]
    pub codex_connections: Option<agentsdock_execution::codex::Connections>,
    #[cfg(unix)]
    pub turn_receipts: Option<agentsdock_execution::receipts::Receipts>,
    #[cfg(unix)]
    pub turn_control: turn_control::Controls,
}

/// Diagnostic transport only until legacy API feature cutovers are accepted.
/// Never claim the legacy health contract on a partially migrated host.
pub fn router(state: Arc<ServiceState>) -> Router {
    let strict = native_control::routes().merge(admin_codex_goals::routes());
    #[cfg(unix)]
    let strict = strict.merge(admin_codex_provider::routes());
    let strict = strict.route_layer(middleware::from_fn_with_state(
        state.clone(),
        native_control::authorize,
    ));
    strict
        .merge(session_events::routes())
        .merge(
            public_client::routes().route_layer(middleware::from_fn_with_state(
                state.clone(),
                public_client::authorize,
            )),
        )
        .with_state(state)
}
