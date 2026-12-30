use super::*;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
struct Root(std::path::PathBuf);
impl Root {
    fn new() -> Self {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "native-capabilities-{}",
            uuid::Uuid::from_bytes(nonce).simple()
        ));
        std::fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[test]
fn clones_share_ephemeral_evidence_restart_keeps_only_summary_and_foreign_keys_cannot_reuse_it() {
    let root = Root::new();
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&root.0).unwrap());
    let ledger = crate::codex::persistence::ForkLedger::open(owner).unwrap();
    let store = Store::new(ledger.clone());
    store.save(NewSelection::parse(&json!({"base_url":"https://capability.example.invalid/v1","api_key":"original-synthetic-key","model":"model"})).unwrap(),false).unwrap();
    let selected = store.selection(None).unwrap().unwrap();
    let subject = Subject::saved(&selected);
    let clone = store.clone();
    store
        .record_observation(
            &subject,
            &json!({"compatibility":"verified","reasoning_summary_supported":true}),
        )
        .unwrap();
    let public = clone.cached_catalog(Some(&subject), 1000.0).unwrap();
    assert_eq!(
        public["model_capabilities"]["model"]["compatibility"],
        "verified"
    );
    let restarted = Store::new(ledger);
    let public = restarted.cached_catalog(Some(&subject), 1000.0).unwrap();
    assert_eq!(
        public["model_capabilities"]["model"]["compatibility"],
        "unverified"
    );
    assert_eq!(
        public["model_capabilities"]["model"]["reasoning_summary_supported"],
        true
    );
    // An otherwise valid manual credential substitution must not turn cached
    // revision data into evidence for a different endpoint/key identity.
    let path = root
        .0
        .join("admin/codex-provider")
        .join(format!("credential-{}.json", selected.credential_id()));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["api_key"] = json!("foreign-synthetic-key");
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(
        store
            .cached_catalog(Some(&subject), 1000.0)
            .unwrap_err()
            .status,
        409
    );
    let foreign = Subject::saved(&store.selection(None).unwrap().unwrap());
    let public = store.cached_catalog(Some(&foreign), 1000.0).unwrap();
    assert_eq!(
        public["model_capabilities"]["model"]["reasoning_summary_supported"],
        Value::Null
    );
    assert_eq!(
        public["model_capabilities"]["model"]["compatibility"],
        "unverified"
    );
}
