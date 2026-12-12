use super::tests::{Root, insert, long_window};
use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

#[tokio::test]
async fn checked_workflow_rejects_or_short_circuits_before_baseline_publication() {
    let root = Root::new();
    let path = root.0.join("sessions.json");
    let original = b"{ \"kept\": {\"id\": \"kept\", \"future\": true} }\n";
    std::fs::write(&path, original).unwrap();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    for early in [true, false] {
        let result = registry
            .checked_workflow(
                Box::new(move |_| {
                    if early {
                        Ok(Some(json!("deferred")))
                    } else {
                        Err(Error::storage("foreign checkpoint"))
                    }
                }),
                Box::new(|_| Box::pin(async { panic!("rejected effect must not execute") })),
            )
            .await;
        assert_eq!(result.is_ok(), early);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(registry.snapshot().await.unwrap().writes, 0);
    }
    let result = registry
        .checked_workflow(
            Box::new(|_| panic!("preflight fixture panic")),
            Box::new(|_| Box::pin(async { panic!("unreachable effect") })),
        )
        .await;
    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    registry
        .checked_workflow(
            Box::new(|_| Ok(None)),
            Box::new(|snapshot| {
                Box::pin(async move {
                    assert_eq!(snapshot.revision, snapshot.durable_revision);
                    assert_eq!(snapshot.writes, 1);
                    Ok(CommittedStep::Done(json!("accepted")))
                })
            }),
        )
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
}

#[tokio::test]
async fn workflow_publishes_each_durable_step_without_releasing_admitted_ownership() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    let (entered, entry) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let worker = registry.clone();
    let effect = tokio::spawn(async move {
        worker
            .committed_workflow(Box::new(move |_| {
                Box::pin(async move {
                    Ok(CommittedStep::Commit {
                        command: insert("pinned"),
                        next: Box::new(move |snapshot| {
                            Box::pin(async move {
                                assert_eq!(snapshot.durable_revision, snapshot.revision);
                                assert!(snapshot.records.contains_key("pinned"));
                                entered.send(()).unwrap();
                                gate.await.unwrap();
                                Ok(CommittedStep::Commit {
                                    command: insert("pending"),
                                    next: Box::new(move |snapshot| {
                                        Box::pin(async move {
                                            assert_eq!(
                                                snapshot.durable_revision,
                                                snapshot.revision
                                            );
                                            assert!(snapshot.records.contains_key("pending"));
                                            assert!(!snapshot.records.contains_key("later"));
                                            Ok(CommittedStep::Done(json!("done")))
                                        })
                                    }),
                                })
                            })
                        }),
                    })
                })
            }))
            .await
    });
    entry.await.unwrap();
    let snapshot = registry.snapshot().await.unwrap();
    assert!(snapshot.records.contains_key("pinned"));
    assert!(!snapshot.records.contains_key("pending"));
    let disk: Value =
        serde_json::from_slice(&std::fs::read(root.0.join("sessions.json")).unwrap()).unwrap();
    assert!(disk.get("pinned").is_some());
    effect.abort();
    assert!(effect.await.unwrap_err().is_cancelled());
    let writer = registry.clone();
    let mut later =
        tokio::spawn(async move { writer.apply(insert("later"), None, SaveMode::Durable).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut later)
            .await
            .is_err()
    );
    release.send(()).unwrap();
    later.await.unwrap().unwrap();
    registry.shutdown().await.unwrap();
    let reopened = Registry::open(root.owner(), long_window()).await.unwrap();
    let rows = reopened.snapshot().await.unwrap().records;
    assert!(
        rows.contains_key("pinned") && rows.contains_key("pending") && rows.contains_key("later")
    );
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn workflow_failed_command_never_runs_continuation_and_preserves_prior_commit() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    let called = Arc::new(AtomicBool::new(false));
    let flag = called.clone();
    let error = registry
        .committed_workflow(Box::new(move |_| {
            Box::pin(async move {
                Ok(CommittedStep::Commit {
                    command: insert("pinned"),
                    next: Box::new(move |_| {
                        Box::pin(async move {
                            Ok(CommittedStep::Commit {
                                command: insert("pinned"),
                                next: Box::new(move |_| {
                                    Box::pin(async move {
                                        flag.store(true, Ordering::Release);
                                        Ok(CommittedStep::Done(Value::Null))
                                    })
                                }),
                            })
                        })
                    }),
                })
            })
        }))
        .await
        .unwrap_err();
    assert_eq!(error.status, 409);
    assert!(!called.load(Ordering::Acquire));
    assert!(
        registry
            .snapshot()
            .await
            .unwrap()
            .records
            .contains_key("pinned")
    );
    registry
        .apply(insert("retry"), None, SaveMode::Durable)
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
}

#[tokio::test]
async fn workflow_failed_publication_preserves_disk_and_never_runs_next_external_effect() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    let called = Arc::new(AtomicBool::new(false));
    let flag = called.clone();
    let path = root.0.join("sessions.json");
    let held = root.0.join("held-sessions.json");
    let moved = path.clone();
    let saved = held.clone();
    let error = registry
        .committed_workflow(Box::new(move |_| {
            Box::pin(async move {
                std::fs::rename(&moved, &saved).unwrap();
                std::fs::create_dir(&moved).unwrap();
                Ok(CommittedStep::Commit {
                    command: insert("unsafe"),
                    next: Box::new(move |_| {
                        Box::pin(async move {
                            flag.store(true, Ordering::Release);
                            Ok(CommittedStep::Done(Value::Null))
                        })
                    }),
                })
            })
        }))
        .await
        .unwrap_err();
    assert_eq!(error.status, 500);
    assert!(!called.load(Ordering::Acquire));
    assert!(
        !registry
            .snapshot()
            .await
            .unwrap()
            .records
            .contains_key("unsafe")
    );
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&held, &path).unwrap();
    registry
        .apply(insert("retry"), None, SaveMode::Durable)
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn effect_fsyncs_a_baseline_and_keeps_reads_available_while_mutations_queue() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("old"), None, SaveMode::Deferred)
        .await
        .unwrap();
    let (entered, entry) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let worker = registry.clone();
    let effect = tokio::spawn(async move {
        worker
            .committed_effect(Box::new(move |snapshot| {
                Box::pin(async move {
                    assert_eq!(snapshot.revision, snapshot.durable_revision);
                    assert!(snapshot.writes > 0);
                    entered.send(()).unwrap();
                    gate.await.unwrap();
                    assert!(!snapshot.records.contains_key("new"));
                    Ok(json!("finished"))
                })
            }))
            .await
    });
    entry.await.unwrap();
    let writer = registry.clone();
    let mut mutation =
        tokio::spawn(async move { writer.apply(insert("new"), None, SaveMode::Durable).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut mutation)
            .await
            .is_err()
    );
    assert!(
        !registry
            .snapshot()
            .await
            .unwrap()
            .records
            .contains_key("new")
    );
    // After admission, dropping the caller cannot release exclusive ownership.
    effect.abort();
    assert!(effect.await.unwrap_err().is_cancelled());
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut mutation)
            .await
            .is_err()
    );
    release.send(()).unwrap();
    mutation.await.unwrap().unwrap();
    assert!(
        registry
            .snapshot()
            .await
            .unwrap()
            .records
            .contains_key("new")
    );
    registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn failed_baseline_never_runs_external_effect_and_can_be_retried() {
    // A real disk namespace replacement rejects publication under the retained
    // owner, without filling disks or altering an installed service.
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("old"), None, SaveMode::Deferred)
        .await
        .unwrap();
    let file = root.0.join("sessions.json");
    std::fs::create_dir(&file).unwrap();
    let called = Arc::new(AtomicBool::new(false));
    let flag = called.clone();
    assert!(
        registry
            .committed_effect(Box::new(move |_| Box::pin(async move {
                flag.store(true, Ordering::Release);
                Ok(json!(null))
            })))
            .await
            .is_err()
    );
    assert!(!called.load(Ordering::Acquire));
    std::fs::remove_dir(&file).unwrap();
    assert_eq!(
        registry
            .committed_effect(Box::new(move |_| Box::pin(async move {
                called.store(true, Ordering::Release);
                Ok(json!(true))
            })))
            .await
            .unwrap()
            .value,
        true
    );
    registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn loaded_revision_zero_crosses_real_fsync_and_failed_effect_does_not_poison_registry() {
    let root = Root::new();
    std::fs::write(root.0.join("sessions.json"), b"{}").unwrap();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    assert_eq!(registry.snapshot().await.unwrap().writes, 0);
    let error = registry
        .committed_effect(Box::new(|snapshot| {
            Box::pin(async move {
                assert!(snapshot.writes > 0);
                Err(Error::storage("fixture external failure"))
            })
        }))
        .await
        .unwrap_err();
    assert!(error.message.contains("external failure"));
    registry
        .apply(insert("next"), None, SaveMode::Durable)
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
}
