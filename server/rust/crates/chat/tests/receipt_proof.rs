#![cfg(unix)]
use agentsdock_chat::{
    delivery::Journal,
    receipts::{Error, Prepared, Store},
};
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};
fn state() -> (tempfile::TempDir, Arc<ProcessOwnership>) {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let owner = Arc::new(ProcessOwnership::acquire(root.path()).unwrap());
    (root, owner)
}
fn prepare(store: &Store) -> agentsdock_chat::receipts::Pending {
    match store.prepare("request_1234", &"a".repeat(64)).unwrap() {
        Prepared::Pending(p) => p,
        _ => panic!("unexpected cache"),
    }
}
fn marker() -> Value {
    json!({"id":"marker","ts":"t","type":"turn_started","client_request_id":"request_1234","run_id":"run-one"})
}
#[tokio::test]
async fn root_session_and_boundary_proof_reject_foreign_and_stale_publications() {
    for case in ["root", "session", "stale", "unrelated"] {
        let (_root, owner) = state();
        let (_other_root, other) = state();
        let store = Store::open(owner.clone(), "chat").unwrap();
        let pending = if case != "stale" {
            Some(prepare(&store))
        } else {
            None
        };
        let journal = Journal::open(
            if case == "root" { other } else { owner },
            if case == "session" { "other" } else { "chat" }.into(),
        )
        .await
        .unwrap();
        let mut event = marker();
        if case == "unrelated" {
            event["type"] = json!("assistant_text");
        }
        let proof = journal.append(vec![event]).unwrap().wait().await.unwrap();
        journal.close().await.unwrap();
        let pending = pending.unwrap_or_else(|| prepare(&store));
        assert!(
            matches!(
                store.finish_proven(pending, json!({"run_id":"run-one","queued":false}), &proof),
                Err(Error::Uncertain)
            ),
            "{case}"
        );
    }
}
#[tokio::test]
async fn healthy_admission_uses_publication_proof_even_after_suffix_grows_beyond_recovery_limit() {
    let (root, owner) = state();
    let store = Store::open(owner.clone(), "chat").unwrap();
    let pending = prepare(&store);
    let journal = Journal::open(owner, "chat".into()).await.unwrap();
    let proof = journal
        .append(vec![marker()])
        .unwrap()
        .wait()
        .await
        .unwrap();
    for index in 0..9 {
        journal.append_wait(vec![json!({"id":format!("out-{index}"),"ts":"t","type":"assistant_text","text":"x".repeat(4*1024*1024)})]).await.unwrap().wait().await.unwrap();
    }
    assert!(
        fs::metadata(root.path().join("sessions/chat/events.jsonl"))
            .unwrap()
            .len()
            > 32 * 1024 * 1024
    );
    assert_eq!(
        store
            .finish_proven(pending, json!({"run_id":"run-one","queued":false}), &proof)
            .unwrap()["run_id"],
        "run-one"
    );
    assert!(matches!(
        store.prepare("request_1234", &"a".repeat(64)).unwrap(),
        Prepared::Accepted(_)
    ));
    journal.close().await.unwrap();
}
