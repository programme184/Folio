#![cfg(all(unix, feature = "fixture-tools"))]
use agentsdock_providers::codex::{
    Client, Config, ErrorKind, Scope, Subscription,
    runtime::{Options, Runtime},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "agentsdock-codex-fork-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    async fn runtime(&self, options: Options) -> Runtime {
        let env = BTreeMap::from([
            ("HOME".into(), self.0.clone().into_os_string()),
            ("AGENTSDOCK_CODEX_RPC_FIXTURE".into(), "1".into()),
        ]);
        let mut config = Config::new(
            PathBuf::from(env!("CARGO_BIN_EXE_native-codex-fixture")),
            self.0.clone(),
            env,
        );
        config.request_timeout = Duration::from_secs(2);
        config.process_exit_timeout = Duration::from_millis(20);
        Runtime::attach(Client::start(config).await.unwrap(), options).unwrap()
    }
    fn params(&self) -> Value {
        json!({"cwd":self.0,"ephemeral":false})
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn options() -> Options {
    Options {
        lifecycle_timeout: Duration::from_millis(100),
        fork_cleanup_grace: Duration::from_millis(350),
        ..Options::default()
    }
}
async fn plan(runtime: &Runtime, method: &str, plan: Value) {
    runtime
        .client()
        .request("fixture/configure", json!({"method":method,"plan":plan}))
        .await
        .unwrap();
}
async fn calls(runtime: &Runtime, method: &str) -> Vec<Value> {
    runtime
        .client()
        .request("fixture/calls", json!({}))
        .await
        .unwrap()
        .value["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["method"] == method)
        .cloned()
        .collect()
}
async fn received(sub: &mut Subscription) -> String {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = sub.next().await.unwrap();
            if event.value["method"] == "fixture/fork/received" {
                return event.value["params"]["source"].as_str().unwrap().to_owned();
            }
        }
    })
    .await
    .unwrap()
}
fn child(id: &str, source: &str, cwd: &std::path::Path) -> Value {
    json!({"method":"thread/started","params":{"thread":{"id":id,"forkedFromId":source,"cwd":cwd,"createdAt":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()}}})
}

#[tokio::test]
async fn fork_preserves_native_parameters_and_transfers_only_the_accepted_child() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    let child = runtime
        .fork_thread("parent", root.params(), Some("completed-turn"))
        .await
        .unwrap();
    assert!(runtime.is_thread_loaded(&child));
    runtime.drain_forks().await;
    let sent = calls(&runtime, "thread/fork").await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["params"]["threadId"], "parent");
    assert_eq!(sent[0]["params"]["lastTurnId"], "completed-turn");
    assert_eq!(sent[0]["params"]["excludeTurns"], true);
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn a_timeout_retires_its_single_announced_child_without_replaying_the_fork() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(
        &runtime,
        "thread/fork",
        json!({"no_response":true,"child_id":"late-child"}),
    )
    .await;
    let failure = runtime
        .fork_thread("parent", root.params(), None)
        .await
        .err()
        .unwrap();
    assert_eq!(failure.cause.kind, ErrorKind::Timeout);
    assert!(failure.cause.request_sent());
    assert!(!failure.cause.safe_to_retry());
    assert!(failure.unretired_thread_ids.is_empty());
    assert_eq!(calls(&runtime, "thread/fork").await.len(), 1);
    assert_eq!(
        calls(&runtime, "thread/delete").await[0]["params"]["threadId"],
        "late-child"
    );
    runtime.close().await;
}
#[tokio::test]
async fn cleanup_waits_for_a_late_notification_and_keeps_the_source_serialized() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(
        &runtime,
        "thread/fork",
        json!({"no_response":true,"event_delay_ms":200,"child_id":"late-child"}),
    )
    .await;
    let mut notifications = runtime.client().subscribe(Scope::default()).unwrap();
    let first = runtime.begin_fork("parent", root.params(), None).unwrap();
    assert_eq!(received(&mut notifications).await, "parent");
    let second = runtime.begin_fork("parent", root.params(), None).unwrap();
    let other = runtime
        .fork_thread("other", root.params(), None)
        .await
        .unwrap();
    assert!(other.starts_with("native-fork-"));
    assert_eq!(calls(&runtime, "thread/fork").await.len(), 2);
    assert!(first.wait().await.is_err());
    assert!(second.wait().await.is_ok());
    runtime.drain_forks().await;
    let calls = runtime
        .client()
        .request("fixture/calls", json!({}))
        .await
        .unwrap()
        .value["calls"]
        .as_array()
        .unwrap()
        .clone();
    let methods: Vec<_> = calls
        .iter()
        .filter(|call| {
            matches!(
                call["method"].as_str(),
                Some("thread/fork" | "thread/delete")
            )
        })
        .map(|call| call["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        vec!["thread/fork", "thread/fork", "thread/delete", "thread/fork"]
    );
    runtime.close().await;
}
#[tokio::test]
async fn queued_cancellation_sends_nothing_and_dropped_delivered_waiters_keep_cleanup_owned() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    drop(runtime.begin_fork("queued", root.params(), None).unwrap());
    runtime.drain_forks().await;
    assert!(calls(&runtime, "thread/fork").await.is_empty());
    for no_response in [true, false] {
        plan(&runtime, "thread/fork", json!({"no_response":no_response})).await;
        let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
        let operation = runtime.begin_fork("parent", root.params(), None).unwrap();
        received(&mut sub).await;
        drop(operation);
        runtime.drain_forks().await;
    }
    assert_eq!(calls(&runtime, "thread/fork").await.len(), 2);
    assert_eq!(calls(&runtime, "thread/delete").await.len(), 2);
    assert!(runtime.client().ready());
    runtime.close().await;
}
#[tokio::test]
async fn explicit_cancel_joins_cleanup_and_failed_retirement_keeps_a_fenced_retry() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(&runtime, "thread/fork", json!({"child_id":"orphan"})).await;
    plan(
        &runtime,
        "thread/delete",
        json!({"error":{"code":-32000,"message":"temporary failure"}}),
    )
    .await;
    let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
    let operation = runtime.begin_fork("parent", root.params(), None).unwrap();
    received(&mut sub).await;
    let failure = operation.cancel_and_wait().await.err().unwrap();
    assert_eq!(failure.unretired_thread_ids, vec!["orphan"]);
    assert_eq!(runtime.pending_fork_cleanup()[0].source_thread_id, "parent");
    assert_eq!(
        runtime
            .read_thread("orphan", false)
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    assert_eq!(
        runtime
            .resume_thread("orphan", json!({}))
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    assert_eq!(
        runtime
            .begin_fork("orphan", root.params(), None)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    assert!(runtime.retry_fork_cleanup("orphan").await.unwrap());
    assert!(runtime.pending_fork_cleanup().is_empty());
    assert!(!runtime.retry_fork_cleanup("orphan").await.unwrap());
    runtime.close().await;
}
#[tokio::test]
async fn multiple_or_unrelated_candidates_are_never_deleted() {
    let root = Root::new();
    let other = Root::new();
    let runtime = root.runtime(options()).await;
    let cases = vec![
        vec![
            child("one", "parent", &root.0),
            child("two", "parent", &root.0),
        ],
        vec![child("wrong-parent", "elsewhere", &root.0)],
        vec![child("wrong-cwd", "parent", &other.0)],
        vec![
            json!({"method":"thread/started","params":{"thread":{"id":"old-child","forkedFromId":"parent","cwd":root.0,"createdAt":1}}}),
        ],
        vec![
            json!({"method":"thread/started","params":{"thread":{"id":"bad-time","forkedFromId":"parent","cwd":root.0,"createdAt":true}}}),
        ],
    ];
    for events in cases {
        plan(
            &runtime,
            "thread/fork",
            json!({"no_response":true,"events":events}),
        )
        .await;
        assert!(
            runtime
                .fork_thread("parent", root.params(), None)
                .await
                .is_err()
        );
    }
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn preexisting_and_later_claimed_threads_are_preserved() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    runtime.read_thread("existing", false).await.unwrap();
    plan(
        &runtime,
        "thread/fork",
        json!({"no_response":true,"events":[child("existing","parent",&root.0)]}),
    )
    .await;
    assert!(
        runtime
            .fork_thread("parent", root.params(), None)
            .await
            .is_err()
    );
    plan(&runtime,"thread/fork",json!({"no_response":true,"event_delay_ms":200,"events":[child("claimed-later","parent",&root.0)]})).await;
    let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
    let operation = runtime.begin_fork("parent", root.params(), None).unwrap();
    received(&mut sub).await;
    runtime.read_thread("claimed-later", false).await.unwrap();
    assert!(operation.wait().await.is_err());
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn source_and_existing_response_identities_are_never_retired() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    runtime.read_thread("existing", false).await.unwrap();
    for id in ["parent", "existing"] {
        plan(
            &runtime,
            "thread/fork",
            json!({"events":[],"result":{"thread":{"id":id,"forkedFromId":"parent"}}}),
        )
        .await;
        let failure = runtime
            .fork_thread("parent", root.params(), None)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.cause.kind, ErrorKind::Protocol);
        assert!(failure.unretired_thread_ids.is_empty());
    }
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn a_new_response_with_wrong_ancestry_is_retired_without_publishing_it() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(
        &runtime,
        "thread/fork",
        json!({"events":[],"result":{"thread":{"id":"invalid-child","forkedFromId":"other"}}}),
    )
    .await;
    let failure = runtime
        .fork_thread("parent", root.params(), None)
        .await
        .err()
        .unwrap();
    assert_eq!(failure.cause.kind, ErrorKind::Protocol);
    assert_eq!(
        calls(&runtime, "thread/delete").await[0]["params"]["threadId"],
        "invalid-child"
    );
    runtime.close().await;
}
#[tokio::test]
async fn path_aliases_match_but_candidate_overflow_fails_closed() {
    let root = Root::new();
    std::os::unix::fs::symlink(&root.0, root.0.join("alias")).unwrap();
    let runtime = root
        .runtime(Options {
            fork_candidate_limit: 2,
            ..options()
        })
        .await;
    plan(
        &runtime,
        "thread/fork",
        json!({"no_response":true,"events":[child("alias-child","parent",&root.0.join("alias"))]}),
    )
    .await;
    assert!(
        runtime
            .fork_thread("parent", root.params(), None)
            .await
            .is_err()
    );
    assert_eq!(calls(&runtime, "thread/delete").await.len(), 1);
    plan(&runtime,"thread/fork",json!({"no_response":true,"events":[child("overflow1","parent",&root.0),child("overflow2","parent",&root.0),child("overflow3","parent",&root.0)]})).await;
    assert!(
        runtime
            .fork_thread("parent", root.params(), None)
            .await
            .is_err()
    );
    assert_eq!(calls(&runtime, "thread/delete").await.len(), 1);
    runtime.close().await;
}
#[tokio::test]
async fn shutdown_drains_workers_and_distinguishes_durable_from_ephemeral_children() {
    for ephemeral in [false, true] {
        let root = Root::new();
        let runtime = root.runtime(options()).await;
        plan(
            &runtime,
            "thread/fork",
            json!({"no_response":true,"child_id":"shutdown-child"}),
        )
        .await;
        let mut params = root.params();
        params["ephemeral"] = json!(ephemeral);
        let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
        let operation = runtime.begin_fork("parent", params, None).unwrap();
        received(&mut sub).await;
        while sub.next().await.unwrap().value["method"] != "thread/started" {}
        runtime.close().await;
        let failure = operation.wait().await.err().unwrap();
        if ephemeral {
            assert!(runtime.pending_fork_cleanup().is_empty());
        } else {
            assert_eq!(failure.unretired_thread_ids, vec!["shutdown-child"]);
            assert_eq!(runtime.pending_fork_cleanup().len(), 1);
        }
    }
}
#[tokio::test]
async fn admission_is_bounded_and_an_upstream_rejection_is_not_replayed_or_cleaned() {
    let root = Root::new();
    let runtime = root
        .runtime(Options {
            fork_operation_limit: 1,
            ..options()
        })
        .await;
    plan(&runtime, "thread/fork", json!({"no_response":true})).await;
    let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
    let operation = runtime.begin_fork("parent", root.params(), None).unwrap();
    received(&mut sub).await;
    assert_eq!(
        runtime
            .begin_fork("other", root.params(), None)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Capacity
    );
    operation.cancel_and_wait().await.err().unwrap();
    let before = calls(&runtime, "thread/delete").await.len();
    plan(
        &runtime,
        "thread/fork",
        json!({"events":[],"error":{"code":-32600,"message":"fork rejected"}}),
    )
    .await;
    let failure = runtime
        .fork_thread("parent", root.params(), None)
        .await
        .err()
        .unwrap();
    assert_eq!(failure.cause.kind, ErrorKind::Rejected);
    assert!(failure.cause.safe_to_retry());
    assert_eq!(calls(&runtime, "thread/delete").await.len(), before);
    runtime.close().await;
}
#[tokio::test]
async fn observed_and_then_claimed_candidates_are_not_retired_or_fenced() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(
        &runtime,
        "thread/fork",
        json!({"no_response":true,"child_id":"claimed"}),
    )
    .await;
    let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
    let operation = runtime.begin_fork("parent", root.params(), None).unwrap();
    received(&mut sub).await;
    while sub.next().await.unwrap().value["method"] != "thread/started" {}
    runtime.read_thread("claimed", false).await.unwrap();
    let error = operation.wait().await.err().unwrap();
    assert!(error.unretired_thread_ids.is_empty());
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    assert!(runtime.pending_fork_cleanup().is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn identities_seen_in_invalid_read_receipts_still_protect_existing_history() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(
        &runtime,
        "thread/read",
        json!({"result":{"thread":{"id":"observed-other"}}}),
    )
    .await;
    assert!(runtime.read_thread("requested", false).await.is_err());
    plan(
        &runtime,
        "thread/fork",
        json!({"events":[],"result":{"thread":{"id":"observed-other","forkedFromId":"parent"}}}),
    )
    .await;
    assert!(
        runtime
            .fork_thread("parent", root.params(), None)
            .await
            .is_err()
    );
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn cancelling_a_source_lock_waiter_never_cancels_the_active_operation() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(&runtime, "thread/fork", json!({"no_response":true})).await;
    let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
    let active = runtime.begin_fork("parent", root.params(), None).unwrap();
    received(&mut sub).await;
    let queued = runtime.begin_fork("parent", root.params(), None).unwrap();
    let failure = queued.cancel_and_wait().await.err().unwrap();
    assert!(!failure.cause.request_sent());
    assert_eq!(calls(&runtime, "thread/fork").await.len(), 1);
    active.cancel_and_wait().await.err().unwrap();
    runtime.close().await;
}
#[tokio::test]
async fn pending_retirement_blocks_turn_goal_and_history_mutations_before_the_pipe() {
    let root = Root::new();
    let runtime = root.runtime(options()).await;
    plan(
        &runtime,
        "thread/fork",
        json!({"no_response":true,"child_id":"retiring"}),
    )
    .await;
    plan(
        &runtime,
        "thread/delete",
        json!({"error":{"code":-32000,"message":"retry"}}),
    )
    .await;
    runtime
        .fork_thread("parent", root.params(), None)
        .await
        .err()
        .unwrap();
    assert_eq!(
        runtime
            .begin_turn("retiring", vec![], json!({}), false, None)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    assert_eq!(
        runtime.get_goal("retiring").await.err().unwrap().kind,
        ErrorKind::Ownership
    );
    assert_eq!(
        runtime.clear_goal("retiring").await.err().unwrap().kind,
        ErrorKind::Ownership
    );
    assert_eq!(
        runtime.compact_thread("retiring").await.err().unwrap().kind,
        ErrorKind::Ownership
    );
    assert_eq!(
        runtime
            .rollback_thread("retiring", 1)
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    assert!(calls(&runtime, "turn/start").await.is_empty());
    assert!(calls(&runtime, "thread/goal/get").await.is_empty());
    assert!(calls(&runtime, "thread/rollback").await.is_empty());
    runtime.close().await;
}
#[tokio::test]
async fn cancellation_during_policy_preparation_sends_no_fork_and_releases_its_watch() {
    let root = Root::new();
    let runtime = root
        .runtime(Options {
            protected_environment_keys: vec!["PRIVATE".into()],
            ..options()
        })
        .await;
    plan(
        &runtime,
        "config/read",
        json!({"no_response":true,"events":[{"method":"fixture/policy","params":{}}]}),
    )
    .await;
    let mut sub = runtime.client().subscribe(Scope::default()).unwrap();
    let operation = runtime.begin_fork("parent", root.params(), None).unwrap();
    assert_eq!(sub.next().await.unwrap().value["method"], "fixture/policy");
    let failure = operation.cancel_and_wait().await.err().unwrap();
    assert!(!failure.cause.request_sent());
    assert!(calls(&runtime, "thread/fork").await.is_empty());
    assert!(
        runtime
            .fork_thread("parent", root.params(), None)
            .await
            .is_ok()
    );
    runtime.close().await;
}
