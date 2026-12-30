//! Native transport assembly. Feature handlers live in separate modules.
mod admin_codex_goals;
mod admin_codex_provider;
mod agent;
mod alerts;
mod auth_import;
mod catalog;
mod claude_login;
pub mod maintenance;
mod release;
mod updates;
pub use updates::managed::{confirm as confirm_update, supervise};
pub use updates::monitor as monitor_updates;
mod codex_controls;
mod codex_runtime;
mod commands;
mod compaction;
mod diagnostics;
mod digest;
mod fork;
mod fork_memory;
mod goal_control;
mod host;
mod inbox;
mod interactions;
mod review;
mod rotation;
#[cfg(feature = "public-shares")]
mod shares;
mod shell;
pub use host::monitor;
pub use inbox::deletion::recover as recover_mailbox;
mod addresses;
mod jobs;
pub use jobs::start as start_scheduler;
mod children;
mod local_sessions;
mod native_control;
mod native_turn_events;
mod pins;
mod placeholder;
mod provider_runtime;
mod provider_settings;
mod public_client;
mod search;
mod session_creation;
mod session_events;
mod session_facts;
mod session_metadata;
mod session_page;
mod session_updates;
pub mod side_chat;
mod subagents;
mod team_network;
pub use team_network::host_admin;
mod terminal;
mod tunnel;
mod turn_admission;
mod turn_control;
mod turn_queue;
mod usage;
mod working_directories;
mod workspace;
use agentsdock_lifecycle::ProcessOwnership;
use axum::{Router, middleware};
pub use local_sessions::maintenance::Maintenance;
pub use session_events::Hub as EventHub;
use std::sync::Arc;
pub use turn_queue::{recover_started as recover_native_turns, resume as resume_native_queues};

pub struct ServiceState {
    pub control: maintenance::Control,
    pub provider_settings: provider_settings::Settings,
    pub tunnels: tunnel::Registry,
    pub listener: std::net::SocketAddr,
    pub codex_observations: codex_runtime::Observations,
    pub subagents: subagents::Settings,
    pub terminals: terminal::Store,
    pub questions: side_chat::Questions,
    pub side_chats: side_chat::Store,
    pub token: String,
    pub ownership: Arc<ProcessOwnership>,
    pub sessions: agentsdock_sessions::registry::Registry,
    pub state_directory: std::path::PathBuf,
    pub codex_home: Option<std::path::PathBuf>,
    pub default_backend: String,
    pub events: EventHub,
    pub maintenance: Maintenance,
    pub native_desktop_preview: bool,
    pub codex_manager: Option<agentsdock_execution::codex::manager::Manager>,
    pub codex_connections: Option<agentsdock_execution::codex::Connections>,
    pub turn_receipts: Option<agentsdock_execution::receipts::Receipts>,
    pub turn_control: turn_control::Controls,
}

/// Diagnostic transport only until legacy API feature cutovers are accepted.
/// Never claim the legacy health contract on a partially migrated host.
pub fn router(state: Arc<ServiceState>) -> Router {
    router_with_host(state, None)
}
/// Attach Team controls only when the embedding host owns the live transport.
pub fn router_with_host(state: Arc<ServiceState>, host: Option<host_admin::Host>) -> Router {
    let strict = native_control::routes().merge(admin_codex_goals::routes());
    let strict = strict.route(
        "/api/sessions/{id}/codex/shell",
        axum::routing::post(shell::post),
    );
    let strict = strict
        .merge(admin_codex_provider::routes())
        .merge(team_network::routes())
        .merge(provider_settings::routes())
        .merge(provider_runtime::routes())
        .merge(claude_login::routes())
        .merge(auth_import::routes())
        .merge(maintenance::routes())
        .merge(updates::routes())
        .merge(subagents::routes());
    let strict = strict.route(
        "/api/connection-addresses",
        axum::routing::get(addresses::get),
    );
    let strict = strict.route("/api/admin/codex/auth", axum::routing::get(catalog::auth));
    let strict = strict
        .route(
            "/api/admin/codex/auth/reload",
            axum::routing::post(catalog::reload_login),
        )
        .route(
            "/api/admin/codex/auth/api-key",
            axum::routing::post(catalog::disabled_key),
        );
    #[cfg(feature = "public-shares")]
    let strict = strict.merge(shares::admin());
    let strict = strict.merge(workspace::absolute::routes());
    let strict = strict.merge(workspace::git::routes());
    let strict = strict.route(
        "/api/sessions/{id}/workspace/intelligence",
        axum::routing::get(workspace::intelligence::status),
    );
    let strict = strict
        .merge(side_chat::routes())
        .route("/api/runtime/usage", axum::routing::get(usage::get));
    let strict = if let Some(h) = host {
        strict.merge(host_admin::routes(h))
    } else {
        strict
    };
    let strict = strict.route_layer(middleware::from_fn_with_state(
        state.clone(),
        native_control::authorize,
    ));
    #[cfg(feature = "public-shares")]
    let strict = strict.merge(shares::guest());
    #[cfg(feature = "team-member")]
    let strict = strict.route(
        "/api/team-mail-hints/events",
        axum::routing::get(team_network::member::hints::upgrade),
    );
    strict
        .merge(agent::routes())
        .route(
            "/api/agent/provider-tools/mcp",
            axum::routing::post(inbox::mcp::endpoint),
        )
        .merge(session_events::routes())
        .merge(terminal::websocket())
        .route(
            "/api/sessions/{id}/workspace/intelligence/{language}",
            axum::routing::get(workspace::intelligence::upgrade),
        )
        .route(
            "/api/sessions/{id}/ports/{port}/tunnel/ws",
            axum::routing::get(tunnel::upgrade),
        )
        .merge(
            public_client::routes().route_layer(middleware::from_fn_with_state(
                state.clone(),
                public_client::authorize,
            )),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            maintenance::gate,
        ))
        .with_state(state)
}
