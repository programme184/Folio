//! Registered API inventory shared by migration tests and feature ownership.
//! This is a route contract, not a declaration of implemented Rust handlers.
pub mod json;
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    Chat,
    Execution,
    Providers,
    Workspace,
    Files,
    Scheduling,
    Team,
    Sharing,
    Messaging,
    AgentTools,
    Diagnostics,
    Notifications,
    Updates,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Http,
    Websocket,
    AsgiMount,
}

#[derive(Debug, Deserialize)]
pub struct Route {
    pub path: String,
    pub methods: Vec<String>,
    pub transport: Transport,
    pub handler: String,
    pub source_module: String,
    pub status_code: Option<u16>,
    pub feature: Feature,
}

#[derive(Debug, Deserialize)]
pub struct Inventory {
    pub format_version: u32,
    pub api_contract_version: u32,
    pub routes: Vec<Route>,
}

pub fn baseline() -> Result<Inventory, serde_json::Error> {
    serde_json::from_str(baseline_json())
}

pub fn baseline_json() -> &'static str {
    include_str!("../baseline/routes.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn every_registered_route_has_one_feature_owner() {
        let inventory = baseline().unwrap();
        assert_eq!(inventory.format_version, 1);
        assert_eq!(inventory.api_contract_version, 28);
        let mut identities: HashMap<(&String, &String), &Route> = HashMap::new();
        for route in &inventory.routes {
            assert!(route.path.starts_with('/'));
            assert!(!route.source_module.is_empty());
            if route.transport == Transport::Http {
                assert!(!route.methods.is_empty());
            } else {
                assert!(route.methods.is_empty());
            }
            for method in &route.methods {
                if let Some(previous) = identities.insert((method, &route.path), route) {
                    // Legacy stacked decorators register overlapping methods.
                    // Preserve that inventory, but reject conflicting owners.
                    assert_eq!(previous.handler, route.handler);
                    assert_eq!(previous.source_module, route.source_module);
                    assert_eq!(previous.status_code, route.status_code);
                    assert_eq!(previous.feature, route.feature);
                }
            }
        }
        // Included feature routers must be present along with root routes.
        for module in [
            "codex_auth",
            "gemini_runner",
            "provider_connections",
            "public_chat_share_routes",
            "interactive_chat_share_routes",
            "workspace_git",
        ] {
            assert!(
                inventory
                    .routes
                    .iter()
                    .any(|route| route.source_module == module),
                "missing router {module}"
            );
        }
        // These are ASGI boundaries, not fully expanded Team Hub API coverage.
        assert_eq!(
            inventory
                .routes
                .iter()
                .filter(|route| route.transport == Transport::AsgiMount)
                .count(),
            2
        );
    }
}
