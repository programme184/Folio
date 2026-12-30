use super::super::{NewSelection, Store};
use super::*;
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

struct Root(std::path::PathBuf);
impl Root {
    fn new() -> Self {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "native-route-{}",
            uuid::Uuid::from_bytes(nonce).simple()
        ));
        std::fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn store(&self) -> Store {
        let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&self.0).unwrap());
        Store::new(crate::codex::persistence::ForkLedger::open(owner).unwrap())
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn selection(store: &Store) -> Selection {
    store.save(NewSelection::parse(&json!({"base_url":"https://route.example.invalid/v1","api_key":"synthetic-key","model":"model-a"})).unwrap(),false).unwrap();
    store.selection(None).unwrap().unwrap()
}
fn proof(selected: &Selection) -> RouteEvidence {
    RouteEvidence {
        authority: selected.binding(),
        identity: selected.route_identity(),
        thread: Some("thread-a".into()),
        provider: "openai".into(),
    }
}
#[test]
fn route_proof_rejects_foreign_thread_before_any_intent() {
    let root = Root::new();
    let store = root.store();
    let selected = selection(&store);
    let evidence = proof(&selected);
    store.validate_route(&evidence).unwrap();
    assert_eq!(
        store
            .begin_handoff_for_route(
                Some("thread-b"),
                &Binding::normal(),
                &selected.binding(),
                json!({}),
                &evidence
            )
            .err()
            .unwrap()
            .status,
        409
    );
    assert!(store.pending_handoff().unwrap().is_none());
}
#[test]
fn key_or_model_substitution_cannot_reuse_started_route_proof() {
    for field in ["api_key", "model"] {
        let root = Root::new();
        let store = root.store();
        let selected = selection(&store);
        let evidence = proof(&selected);
        // Current route model comes from settings; the key remains in its
        // credential file. Mutate the actual selected source for each field.
        let name = if field == "model" {
            "settings.json".into()
        } else {
            format!("credential-{}.json", selected.credential_id())
        };
        let path = root.0.join("admin/codex-provider").join(name);
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record[field] = json!("different-synthetic-value");
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(store.validate_route(&evidence).is_err());
        assert!(
            store
                .begin_handoff_for_route(
                    Some("thread-a"),
                    &Binding::normal(),
                    &selected.binding(),
                    json!({}),
                    &evidence
                )
                .is_err()
        );
        assert!(store.pending_handoff().unwrap().is_none());
    }
}
#[test]
fn revoked_connection_cannot_publish_prepared_native_route() {
    let root = Root::new();
    let store = root.store();
    let selected = selection(&store);
    let evidence = proof(&selected);
    store.reset().unwrap();
    assert!(store.validate_route(&evidence).is_err());
    assert!(
        store
            .begin_handoff_for_route(
                Some("thread-a"),
                &Binding::normal(),
                &selected.binding(),
                json!({}),
                &evidence
            )
            .is_err()
    );
    assert!(store.pending_handoff().unwrap().is_none());
}

#[test]
fn prepared_credentials_do_not_authorize_foreign_committed_thread_binding() {
    let root = Root::new();
    let store = root.store();
    let selected = selection(&store);
    let evidence = proof(&selected);
    store.validate_route(&evidence).unwrap();
    assert!(store.validate_bound_route(&evidence).is_err());
    let path = root
        .0
        .join("admin/codex-provider")
        .join(crate::codex::persistence::binding_name("thread-a"));
    std::fs::write(
        &path,
        serde_json::to_vec(&selected.binding().record()).unwrap(),
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    store.validate_bound_route(&evidence).unwrap();
    std::fs::write(
        &path,
        serde_json::to_vec(&Binding::normal().record()).unwrap(),
    )
    .unwrap();
    assert!(store.validate_bound_route(&evidence).is_err());
}
