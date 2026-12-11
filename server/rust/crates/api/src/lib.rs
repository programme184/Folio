//! Native transport assembly. Feature handlers live in separate modules.
mod native_control;
use agentsdock_lifecycle::ProcessOwnership;
use axum::{Router, middleware};
use std::sync::Arc;

pub struct ServiceState {
    pub token: String,
    pub ownership: Arc<ProcessOwnership>,
    pub sessions: agentsdock_sessions::registry::Registry,
}

/// Diagnostic transport only until legacy API feature cutovers are accepted.
/// Never claim the legacy health contract on a partially migrated host.
pub fn router(state: Arc<ServiceState>) -> Router {
    native_control::routes()
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            native_control::authorize,
        ))
        .with_state(state)
}
