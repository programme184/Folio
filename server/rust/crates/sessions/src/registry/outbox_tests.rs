use super::disk::Sink;
use super::{tests::Root, *};
use serde_json::json;
use std::fs;
fn resources(root: &std::path::Path) {
    for name in ["files", "sessions", "code_diffs"] {
        fs::create_dir_all(root.join(name)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    for (file, owner) in [("owned", "deleted"), ("peer", "peer")] {
        let path = root.join("files").join(file);
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join("meta.json"),
            json!({"session_id":owner}).to_string(),
        )
        .unwrap();
        fs::write(path.join("body"), "preserve until retirement").unwrap();
    }
    for name in ["sessions", "code_diffs"] {
        let path = root.join(name).join("deleted");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("body"), "owned").unwrap();
    }
}
async fn retire(registry: &Registry) {
    registry.apply(Command::InsertPrepared(json!({"id":"deleted","provider_cross_chat_routes":[],"private":"retain in undo only"})),None,SaveMode::Durable).await.unwrap();
    let revision = registry.snapshot().await.unwrap().revision;
    let input = crate::deletion::pairs::Request {
        audits: Default::default(),
        audit_ids: vec![],
        now: "now".into(),
        audit_limit: 64,
    };
    registry
        .transact(
            Command::Delete {
                id: "deleted".into(),
                input: Box::new(input),
            },
            Some(revision),
        )
        .await
        .unwrap();
}
#[tokio::test]
async fn committed_cleanup_is_durable_reserved_and_replayable_after_restart() {
    let root = Root::new();
    resources(&root.0);
    let registry = Registry::open(root.owner(), Config::default())
        .await
        .unwrap();
    retire(&registry).await;
    assert_eq!(registry.snapshot().await.unwrap().pending_cleanup, 1);
    assert!(root.0.join("files/owned/body").exists());
    let queue = root.0.join("admin").join(crate::deletion::outbox::NAME);
    assert!(queue.exists());
    assert_eq!(
        registry
            .apply(
                Command::InsertPrepared(json!({"id":"deleted"})),
                None,
                SaveMode::Deferred
            )
            .await
            .unwrap_err()
            .status,
        409
    );
    registry.shutdown().await.unwrap();
    let registry = Registry::open(root.owner(), Config::default())
        .await
        .unwrap();
    assert_eq!(registry.snapshot().await.unwrap().pending_cleanup, 1);
    assert_eq!(
        registry.drain_cleanup().await.unwrap().value,
        json!({"attempted":1,"completed":1,"remaining":0,"failed":0})
    );
    assert!(!queue.exists());
    assert!(!root.0.join("files/owned").exists());
    assert!(!root.0.join("sessions/deleted").exists());
    assert!(!root.0.join("code_diffs/deleted").exists());
    assert!(root.0.join("files/peer/body").exists());
    assert_eq!(
        registry.drain_cleanup().await.unwrap().value["attempted"],
        0
    );
    registry
        .apply(
            Command::InsertPrepared(json!({"id":"deleted","title":"new generation"})),
            None,
            SaveMode::Durable,
        )
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn cleanup_failure_retains_ticket_and_never_reaches_an_external_symlink_target() {
    use std::os::unix::fs::symlink;
    let root = Root::new();
    resources(&root.0);
    let registry = Registry::open(root.owner(), Config::default())
        .await
        .unwrap();
    retire(&registry).await;
    fs::rename(root.0.join("files"), root.0.join("retained-files")).unwrap();
    let outside = Root::new();
    fs::write(outside.0.join("keep"), "outside").unwrap();
    symlink(&outside.0, root.0.join("files")).unwrap();
    let report = registry.drain_cleanup().await.unwrap().value;
    assert_eq!(report["failed"], 1);
    assert_eq!(report["remaining"], 1);
    assert_eq!(
        fs::read_to_string(outside.0.join("keep")).unwrap(),
        "outside"
    );
    assert!(root.0.join("sessions/deleted/body").exists());
    fs::remove_file(root.0.join("files")).unwrap();
    fs::rename(root.0.join("retained-files"), root.0.join("files")).unwrap();
    assert_eq!(
        registry.drain_cleanup().await.unwrap().value["completed"],
        1
    );
    assert!(root.0.join("files/peer/body").exists());
    registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn reappeared_identity_and_corrupt_queue_preserve_all_records_and_resources() {
    let root = Root::new();
    resources(&root.0);
    let registry = Registry::open(root.owner(), Config::default())
        .await
        .unwrap();
    retire(&registry).await;
    registry.shutdown().await.unwrap();
    let snapshot = root.0.join("sessions.json");
    let original = fs::read(&snapshot).unwrap();
    let revived = br#"{"deleted":{"id":"deleted","title":"preserve restored state"}}"#;
    fs::write(&snapshot, revived).unwrap();
    assert!(
        Registry::open(root.owner(), Config::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read(&snapshot).unwrap(), revived);
    assert!(root.0.join("files/owned/body").exists());
    fs::write(&snapshot, original).unwrap();
    let queue = root.0.join("admin").join(crate::deletion::outbox::NAME);
    fs::write(&queue, b"{broken").unwrap();
    assert!(
        Registry::open(root.owner(), Config::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read(queue).unwrap(), b"{broken");
    assert!(root.0.join("files/owned/body").exists());
}
struct Gate {
    disk: disk::Disk,
    entered: tokio::sync::Notify,
    released: (std::sync::Mutex<bool>, std::sync::Condvar),
}
impl Sink for Gate {
    fn validate(&self) -> Result<()> {
        self.disk.validate()
    }
    fn publish(&self, records: &Records, durable: bool) -> Result<()> {
        self.disk.publish(records, durable)
    }
    fn transact(&self, before: &Records, after: &Records) -> journal::Outcome {
        self.disk.transact(before, after)
    }
    fn transact_cleanup(
        &self,
        before: &Records,
        after: &Records,
        ids: &[String],
    ) -> journal::Outcome {
        self.disk.transact_cleanup(before, after, ids)
    }
    fn recover(&self) -> Result<Records> {
        self.disk.recover()
    }
    fn reserved(&self) -> Arc<std::collections::BTreeSet<String>> {
        self.disk.reserved()
    }
    fn drain_cleanup(&self, records: &Records) -> Result<serde_json::Value> {
        self.entered.notify_one();
        let mut released = self.released.0.lock().unwrap();
        while !*released {
            released = self.released.1.wait(released).unwrap();
        }
        drop(released);
        self.disk.drain_cleanup(records)
    }
}
#[tokio::test]
async fn cancelled_cleanup_keeps_ownership_and_readers_while_reuse_waits_for_acknowledgement() {
    let root = Root::new();
    resources(&root.0);
    let disk = disk::Disk::new(root.0.join("sessions.json"), root.owner());
    let records = disk.recover().unwrap();
    let sink = Arc::new(Gate {
        disk,
        entered: tokio::sync::Notify::new(),
        released: (std::sync::Mutex::new(false), std::sync::Condvar::new()),
    });
    let registry = Registry::start(records, sink.clone(), Config::default());
    retire(&registry).await;
    let caller = tokio::spawn({
        let registry = registry.clone();
        async move { registry.drain_cleanup().await }
    });
    sink.entered.notified().await;
    caller.abort();
    assert_eq!(registry.snapshot().await.unwrap().pending_cleanup, 1);
    let reuse = tokio::spawn({
        let registry = registry.clone();
        async move {
            registry
                .apply(
                    Command::InsertPrepared(json!({"id":"deleted","title":"new generation"})),
                    None,
                    SaveMode::Durable,
                )
                .await
        }
    });
    tokio::task::yield_now().await;
    assert!(!reuse.is_finished());
    *sink.released.0.lock().unwrap() = true;
    sink.released.1.notify_all();
    reuse.await.unwrap().unwrap();
    let snapshot = registry.snapshot().await.unwrap();
    assert_eq!(snapshot.pending_cleanup, 0);
    assert_eq!(snapshot.records["deleted"]["title"], "new generation");
    assert!(!root.0.join("files/owned").exists());
    registry.shutdown().await.unwrap();
}
