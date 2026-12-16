#![cfg(unix)]
use agentsdock_chat::{
    delivery::Journal,
    receipts::{Error, Prepared, Store},
};
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};
const REQUEST: &str = "request_1234";
fn state() -> (tempfile::TempDir, Arc<ProcessOwnership>) {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let owner = Arc::new(ProcessOwnership::acquire(root.path()).unwrap());
    (root, owner)
}
fn pending(store: &Store) -> agentsdock_chat::receipts::Pending {
    match store.prepare(REQUEST, &"a".repeat(64)).unwrap() {
        Prepared::Pending(p) => p,
        Prepared::Accepted(_) => panic!("unexpected acceptance"),
    }
}

#[test]
fn legacy_cached_catalog_larger_than_native_receipt_payload_is_read_without_rewriting() {
    let (root, owner) = state();
    let store = Store::open(owner, "chat").unwrap();
    drop(pending(&store));
    let path = root
        .path()
        .join("sessions/chat/turn-receipts/request_1234.json");
    let old = json!({"request_id":REQUEST,"fingerprint":"a".repeat(64),"status":"accepted","journal":null,
        "response":{"queued":false,"run_id":"legacy-run","session":{"catalog":"x".repeat(1024*1024)}}});
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(&path, &bytes).unwrap();
    let Prepared::Accepted(response) = store.prepare(REQUEST, &"a".repeat(64)).unwrap() else {
        panic!("legacy cache missed")
    };
    assert_eq!(response, json!({"queued":false,"run_id":"legacy-run"}));
    assert_eq!(fs::read(path).unwrap(), bytes);
}
fn event(kind: &str) -> Value {
    json!({"id":"event","ts":"2030-01-01T00:00:00Z","type":kind,"client_request_id":REQUEST,"run_id":"run-one","queued_id":"queued-one","position":2})
}
#[tokio::test]
async fn durable_acceptance_recovers_started_and_queued_responses_without_replay() {
    for queued in [false, true] {
        let (root, owner) = state();
        let store = Store::open(owner.clone(), "chat").unwrap();
        drop(pending(&store));
        let journal = Journal::open(owner.clone(), "chat".into()).await.unwrap();
        journal
            .append(vec![event(if queued {
                "turn_queued"
            } else {
                "turn_started"
            })])
            .unwrap()
            .wait()
            .await
            .unwrap();
        if queued {
            journal
                .append(vec![event("turn_started")])
                .unwrap()
                .wait()
                .await
                .unwrap();
        }
        journal.close().await.unwrap();
        drop(store);
        let store = Store::open(owner, "chat").unwrap();
        let Prepared::Accepted(response) = store.prepare(REQUEST, &"a".repeat(64)).unwrap() else {
            panic!("accepted event not recovered")
        };
        assert_eq!(response["queued"], queued);
        assert_eq!(
            response[if queued { "queued_id" } else { "run_id" }],
            if queued { "queued-one" } else { "run-one" }
        );
        let record: Value = serde_json::from_slice(
            &fs::read(
                root.path()
                    .join("sessions/chat/turn-receipts/request_1234.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(record["status"], "accepted");
        assert!(matches!(
            store.prepare(REQUEST, &"b".repeat(64)),
            Err(Error::Conflict)
        ));
    }
}
#[tokio::test]
async fn cached_response_excludes_stale_session_and_corrupt_receipts_preserve_bytes() {
    let (root, owner) = state();
    let store = Store::open(owner.clone(), "chat").unwrap();
    let receipt = pending(&store);
    let journal = Journal::open(owner, "chat".into()).await.unwrap();
    journal
        .append(vec![event("turn_started")])
        .unwrap()
        .wait()
        .await
        .unwrap();
    journal.close().await.unwrap();
    assert_eq!(
        store
            .finish(
                receipt,
                json!({"run_id":"run-one","queued":false,"session":{"private":"must not return"}})
            )
            .unwrap(),
        json!({"run_id":"run-one","queued":false})
    );
    let path = root
        .path()
        .join("sessions/chat/turn-receipts/request_1234.json");
    let before = fs::read(&path).unwrap();
    let Prepared::Accepted(response) = store.prepare(REQUEST, &"a".repeat(64)).unwrap() else {
        panic!("missing cached response")
    };
    assert!(response.get("session").is_none());
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::write(&path, b"{broken").unwrap();
    assert!(matches!(
        store.prepare(REQUEST, &"a".repeat(64)),
        Err(Error::Uncertain)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
}
#[test]
fn successful_callback_without_matching_durable_acceptance_cannot_create_an_accepted_receipt() {
    let (root, owner) = state();
    let store = Store::open(owner, "chat").unwrap();
    let receipt = pending(&store);
    let path = root
        .path()
        .join("sessions/chat/turn-receipts/request_1234.json");
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        store.finish(receipt, json!({"run_id":"invented","queued":false})),
        Err(Error::Uncertain)
    ));
    assert_eq!(fs::read(path).unwrap(), before);
}
#[tokio::test]
async fn replaced_shrunken_foreign_and_incomplete_journals_fence_uncertain_acceptance() {
    for mode in ["replaced", "shrunken", "foreign", "incomplete", "too-large"] {
        let (root, owner) = state();
        let journal = Journal::open(owner.clone(), "chat".into()).await.unwrap();
        journal
            .append(vec![
                json!({"id":"creation","ts":"t","type":"session_created"}),
            ])
            .unwrap()
            .wait()
            .await
            .unwrap();
        journal.close().await.unwrap();
        let store = Store::open(owner, "chat").unwrap();
        drop(pending(&store));
        let path = root.path().join("sessions/chat/events.jsonl");
        match mode {
            "replaced" => {
                let bytes = fs::read(&path).unwrap();
                fs::remove_file(&path).unwrap();
                fs::write(&path, bytes).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            "shrunken" => fs::write(&path, b"").unwrap(),
            "too-large" => fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(33 * 1024 * 1024)
                .unwrap(),
            _ => {
                use std::io::Write;
                let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
                if mode == "foreign" {
                    let mut e = event("turn_started");
                    e["session_id"] = json!("foreign");
                    writeln!(file, "{e}").unwrap();
                } else {
                    file.write_all(b"{\"client_request_id\":").unwrap();
                }
            }
        }
        let before = fs::read(&path).unwrap();
        let receipt = root
            .path()
            .join("sessions/chat/turn-receipts/request_1234.json");
        let original = fs::read(&receipt).unwrap();
        assert!(
            matches!(
                store.prepare(REQUEST, &"a".repeat(64)),
                Err(Error::Uncertain)
            ),
            "{mode}"
        );
        assert_eq!(fs::read(path).unwrap(), before);
        assert_eq!(fs::read(receipt).unwrap(), original);
    }
}
