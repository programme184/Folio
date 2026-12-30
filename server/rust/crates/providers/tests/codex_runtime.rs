#![cfg(feature = "fixture-tools")]
use agentsdock_providers::codex::{
    Client, Config, ErrorKind, Scope,
    runtime::{GoalPatch, Options, Runtime},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
static NEXT: AtomicU64 = AtomicU64::new(0);
#[tokio::test]
async fn thread_creation_rejects_existing_identity_without_replacing_loaded_metadata() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let thread = runtime.start_thread(json!({})).await.unwrap();
    let original = runtime.cached_thread_name(&thread);
    plan(
        &runtime,
        "thread/start",
        json!({"result":{"thread":{"id":thread,"name":"wrong replacement"}}}),
    )
    .await;
    let failure = runtime.start_thread(json!({})).await.unwrap_err();
    assert_eq!(
        failure.delivery,
        agentsdock_providers::codex::Delivery::Sent
    );
    assert!(runtime.is_thread_loaded(&thread));
    assert_eq!(runtime.cached_thread_name(&thread), original);
    assert!(calls(&runtime, "thread/delete").await.is_empty());
    runtime.close().await;
}
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "agentsdock-codex-owner-{}-{}",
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
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn event(method: &str, thread: &str, turn: &str) -> Value {
    json!({"method":method,"params":{"threadId":thread,"turnId":turn,"delta":method}})
}
async fn plan(runtime: &Runtime, method: &str, plan: Value) {
    runtime
        .client()
        .request("fixture/configure", json!({"method":method,"plan":plan}))
        .await
        .unwrap();
}
async fn emit(runtime: &Runtime, events: Vec<Value>) {
    runtime
        .client()
        .request("emit", json!({"events":events}))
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
        .filter(|call| call["method"] == method)
        .cloned()
        .collect()
}
async fn start(
    runtime: &Runtime,
    thread: &str,
    retained: bool,
) -> agentsdock_providers::codex::runtime::Turn {
    runtime
        .begin_turn(
            thread,
            vec![json!({"type":"text","text":"explicit user input"})],
            json!({}),
            retained,
            None,
        )
        .unwrap()
        .accept()
        .await
        .unwrap()
}

#[tokio::test]
async fn thread_lifecycle_caches_names_without_polling_and_rejects_identity_changes() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let id = runtime.start_thread(json!({"cwd":root.0})).await.unwrap();
    assert!(runtime.is_thread_loaded(&id));
    assert_eq!(
        runtime.cached_thread_name(&id).as_deref(),
        Some("Native thread")
    );
    assert_eq!(runtime.read_thread(&id, false).await.unwrap()["id"], id);
    assert_eq!(runtime.resume_thread(&id, json!({})).await.unwrap(), id);
    assert_eq!(calls(&runtime, "thread/read").await.len(), 1);
    assert_eq!(
        calls(&runtime, "thread/resume").await[0]["params"]["excludeTurns"],
        true
    );
    emit(&runtime,vec![json!({"method":"thread/name/updated","params":{"threadId":id,"threadName":"Updated native name"}})]).await;
    assert_eq!(
        runtime.cached_thread_name(&id).as_deref(),
        Some("Updated native name")
    );
    plan(
        &runtime,
        "thread/read",
        json!({"result":{"thread":{"id":"another"}}}),
    )
    .await;
    let error = runtime.read_thread(&id, false).await.err().unwrap();
    assert!(error.request_sent());
    assert!(!error.safe_to_retry());
    assert_eq!(
        runtime.unsubscribe_thread(&id).await.unwrap(),
        "unsubscribed"
    );
    assert!(!runtime.is_thread_loaded(&id));
    runtime.delete_thread(&id).await.unwrap();
    runtime.close().await;
}
#[tokio::test]
async fn thread_starts_merge_verified_environment_exclusions_and_fail_closed() {
    let root = Root::new();
    let runtime = root
        .runtime(Options {
            protected_environment_keys: vec!["PRIVATE".into(), "BASE".into()],
            ..Options::default()
        })
        .await;
    runtime.start_thread(json!({"cwd":root.0,"config":{"shell_environment_policy.exclude":["USER","BASE"],"unrelated":17}})).await.unwrap();
    let actual = calls(&runtime, "thread/start").await;
    assert_eq!(
        actual[0]["params"]["config"],
        json!({"shell_environment_policy.exclude":["BASE","USER","PRIVATE"],"unrelated":17})
    );
    runtime
        .client()
        .request(
            "fixture/configure",
            json!({"config":{"shell_environment_policy":{"exclude":"invalid"}}}),
        )
        .await
        .unwrap();
    let error = runtime.start_thread(json!({})).await.err().unwrap();
    assert!(!error.request_sent());
    assert_eq!(calls(&runtime, "thread/start").await.len(), 1);
    runtime.close().await;
}
#[tokio::test]
async fn goal_omission_null_integer_and_native_receipt_validation_stay_distinct() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let huge = agentsdock_contracts::json::parse("1208925819614629174706176").unwrap();
    let goal = runtime
        .set_goal(
            "a",
            GoalPatch {
                objective: Some(json!("objective")),
                status: Some(json!("paused")),
                token_budget: Some(huge.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(goal["tokenBudget"], huge);
    assert_eq!(goal["unknown"]["retained"], true);
    runtime
        .set_goal(
            "a",
            GoalPatch {
                token_budget: Some(Value::Null),
                ..GoalPatch::default()
            },
        )
        .await
        .unwrap();
    let actual = calls(&runtime, "thread/goal/set").await;
    assert_eq!(
        actual[1]["params"],
        json!({"threadId":"a","tokenBudget":null})
    );
    assert!(runtime.get_goal("a").await.unwrap().is_some());
    assert!(runtime.clear_goal("a").await.unwrap());
    assert!(!runtime.clear_goal("a").await.unwrap());
    for patch in [
        GoalPatch {
            objective: Some(json!("x".repeat(4001))),
            ..GoalPatch::default()
        },
        GoalPatch {
            token_budget: Some(json!(true)),
            ..GoalPatch::default()
        },
        GoalPatch {
            status: Some(json!("unknown")),
            ..GoalPatch::default()
        },
    ] {
        let error = runtime.set_goal("a", patch).await.err().unwrap();
        assert!(!error.request_sent());
    }
    plan(&runtime,"thread/goal/get",json!({"result":{"goal":{"threadId":"a","objective":"goal","status":"paused","createdAt":1,"updatedAt":2,"tokensUsed":true,"timeUsedSeconds":0}}})).await;
    let error = runtime.get_goal("a").await.err().unwrap();
    assert!(error.request_sent());
    assert!(!error.safe_to_retry());
    runtime.close().await;
}
#[tokio::test]
async fn goal_resume_owns_early_native_turns_without_sending_a_prompt() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    plan(&runtime,"thread/goal/set",json!({"events":[event("turn/started","a","A"),event("turn/completed","a","A"),event("turn/started","a","B")]})).await;
    let patch = || GoalPatch {
        status: Some(json!("active")),
        ..GoalPatch::default()
    };
    let mut start = runtime.begin_goal_resume("a", patch(), None).unwrap();
    let turn = start.turn();
    assert!(runtime.begin_goal_resume("a", patch(), None).is_err());
    assert_eq!(start.accept().await.unwrap()["status"], "active");
    let snap = turn.snapshot().unwrap();
    assert!(snap.retained && !snap.completed);
    assert_eq!(snap.initial_turn_id, "A");
    assert_eq!(snap.turn_id, "B");
    assert_eq!(calls(&runtime, "thread/goal/set").await.len(), 1);
    assert!(calls(&runtime, "turn/start").await.is_empty());
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn early_turn_completion_preserves_initial_identity_and_new_retained_owner() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    plan(&runtime,"turn/start",json!({"turn":"A","events":[event("turn/started","a","A"),event("item/reasoning/textDelta","a","A"),event("turn/completed","a","A"),event("turn/started","a","B")]})).await;
    let turn = start(&runtime, "a", true).await;
    let snapshot = turn.snapshot().unwrap();
    assert_eq!(
        (snapshot.initial_turn_id.as_str(), snapshot.turn_id.as_str()),
        ("A", "B")
    );
    assert!(!snapshot.completed);
    let mut all = runtime
        .client()
        .subscribe(Scope {
            thread: Some("a".into()),
            turn: None,
        })
        .unwrap();
    emit(
        &runtime,
        vec![
            event("turn/started", "a", "A"),
            event("item/agentMessage/delta", "a", "B"),
        ],
    )
    .await;
    assert_eq!(
        all.next().await.unwrap().value["method"],
        "item/agentMessage/delta"
    );
    assert_eq!(turn.snapshot().unwrap().turn_id, "B");
    for sequence in 1..=5 {
        assert_eq!(turn.next().await.unwrap().sequence, sequence);
    }
    turn.interrupt().await.unwrap();
    assert_eq!(
        calls(&runtime, "turn/interrupt").await[0]["params"]["turnId"],
        "B"
    );
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn completion_closes_only_its_stream_and_old_handles_never_control_successors() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let old = start(&runtime, "a", false).await;
    let id = old.snapshot().unwrap().turn_id;
    emit(&runtime, vec![event("turn/completed", "a", &id)]).await;
    assert!(runtime.active_turn("a").is_none());
    assert_eq!(old.next().await.unwrap().sequence, 1);
    assert_eq!(old.next().await.unwrap().sequence, 2);
    assert_eq!(old.next().await.err().unwrap().kind, ErrorKind::Closed);
    let next = start(&runtime, "a", false).await;
    let error = old.interrupt().await.err().unwrap();
    assert!(!error.request_sent());
    old.close();
    assert_eq!(
        runtime
            .active_turn("a")
            .unwrap()
            .snapshot()
            .unwrap()
            .turn_id,
        next.snapshot().unwrap().turn_id
    );
    assert!(calls(&runtime, "turn/interrupt").await.is_empty());
    next.close();
    runtime.close().await;
}
#[tokio::test]
async fn ambiguous_start_keeps_provisional_identity_and_can_be_reclaimed_without_replay() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    plan(
        &runtime,
        "turn/start",
        json!({"turn":"A","no_response":true}),
    )
    .await;
    let mut admission = runtime
        .begin_turn(
            "a",
            vec![],
            json!({}),
            false,
            Some(Duration::from_millis(30)),
        )
        .unwrap();
    let error = admission.accept().await.err().unwrap();
    assert!(error.request_sent());
    assert!(!error.safe_to_retry());
    drop(admission);
    let turn = runtime.owned_turn("a").unwrap();
    assert_eq!(turn.snapshot().unwrap().turn_id, "A");
    assert_eq!(calls(&runtime, "turn/start").await.len(), 1);
    turn.interrupt().await.unwrap();
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn cancelled_wait_keeps_a_delivered_owner_but_queued_drop_sends_no_request() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    drop(
        runtime
            .begin_turn("queued", vec![], json!({}), false, None)
            .unwrap(),
    );
    assert!(runtime.owned_turn("queued").is_none());
    assert!(calls(&runtime, "turn/start").await.is_empty());
    plan(&runtime, "turn/start", json!({"turn":"A","delay_ms":80})).await;
    let mut start = runtime
        .begin_turn("a", vec![], json!({}), false, None)
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), start.accept())
            .await
            .is_err()
    );
    drop(start);
    let turn = runtime.owned_turn("a").unwrap();
    assert_eq!(turn.snapshot().unwrap().turn_id, "A");
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn steer_watermark_is_the_response_boundary_even_if_later_events_arrive_first() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let turn = start(&runtime, "a", false).await;
    let id = turn.snapshot().unwrap().turn_id;
    plan(&runtime,"turn/steer",json!({"events":[event("item/reasoning/textDelta","a",&id)],"after":[event("item/agentMessage/delta","a",&id),event("turn/completed","a",&id)]})).await;
    let (resolved, watermark) = turn
        .steer(
            vec![json!({"type":"text","text":"steer"})],
            Some("message-id"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(resolved, id);
    assert_eq!(watermark, 2);
    for sequence in 1..=4 {
        assert_eq!(turn.next().await.unwrap().sequence, sequence);
    }
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn continuation_cannot_resurrect_a_completed_turn_from_a_delayed_response() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let turn = start(&runtime, "a", true).await;
    let id = turn.snapshot().unwrap().turn_id;
    emit(&runtime, vec![event("turn/completed", "a", &id)]).await;
    plan(&runtime,"turn/start",json!({"turn":"B","events":[event("turn/started","a","B"),event("turn/completed","a","B"),event("turn/started","a","C")]})).await;
    assert_eq!(
        turn.continue_after_subagents(
            Some("generated-id"),
            Some(json!({"owner":"explicit"})),
            Arc::new(|| true)
        )
        .await
        .unwrap(),
        Some("B".into())
    );
    let snapshot = turn.snapshot().unwrap();
    assert_eq!(snapshot.turn_id, "C");
    assert_eq!(snapshot.initial_turn_id, id);
    assert!(!snapshot.completed);
    let actual = calls(&runtime, "turn/start").await;
    assert_eq!(actual[1]["params"]["input"], json!([]));
    assert_eq!(actual[1]["params"]["clientUserMessageId"], "generated-id");
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn continuation_rechecks_the_external_owner_at_the_actual_stdin_boundary() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let turn = start(&runtime, "a", true).await;
    let id = turn.snapshot().unwrap().turn_id;
    emit(&runtime, vec![event("turn/completed", "a", &id)]).await;
    let counter = Arc::new(AtomicU64::new(0));
    let guard = counter.clone();
    assert_eq!(
        turn.continue_after_subagents(
            None,
            None,
            Arc::new(move || guard.fetch_add(1, Ordering::Relaxed) == 0)
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(calls(&runtime, "turn/start").await.len(), 1);
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn stale_unsubscribe_response_never_closes_a_successor_or_new_subscription() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    runtime.resume_thread("a", json!({})).await.unwrap();
    let old = start(&runtime, "a", false).await;
    let id = old.snapshot().unwrap().turn_id;
    plan(
        &runtime,
        "thread/unsubscribe",
        json!({"events":[event("turn/completed","a",&id)],"delay_ms":60}),
    )
    .await;
    let task = {
        let runtime = runtime.clone();
        tokio::spawn(async move { runtime.unsubscribe_thread("a").await })
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        while runtime.active_turn("a").is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let next = start(&runtime, "a", false).await;
    assert_eq!(task.await.unwrap().unwrap(), "unsubscribed");
    assert!(runtime.is_thread_loaded("a"));
    assert!(runtime.active_turn("a").is_some());
    assert_eq!(next.next().await.unwrap().value["method"], "turn/started");
    next.close();
    old.close();
    runtime.close().await;
}
#[tokio::test]
async fn unsubscribe_cannot_retire_a_retained_owner_that_advanced_natively() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    runtime.resume_thread("a", json!({})).await.unwrap();
    let turn = start(&runtime, "a", true).await;
    let id = turn.snapshot().unwrap().turn_id;
    plan(
        &runtime,
        "thread/unsubscribe",
        json!({"events":[event("turn/completed","a",&id),event("turn/started","a","B")]}),
    )
    .await;
    runtime.unsubscribe_thread("a").await.unwrap();
    assert_eq!(turn.snapshot().unwrap().turn_id, "B");
    assert!(!turn.snapshot().unwrap().closed);
    assert!(runtime.is_thread_loaded("a"));
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn generation_and_owner_admission_are_exclusive_and_disconnect_clears_metadata() {
    let root = Root::new();
    let runtime = root
        .runtime(Options {
            turn_owner_limit: 1,
            ..Options::default()
        })
        .await;
    assert_eq!(
        Runtime::attach(runtime.client().clone(), Options::default())
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    runtime.resume_thread("a", json!({})).await.unwrap();
    let turn = start(&runtime, "a", true).await;
    assert_eq!(
        runtime
            .begin_turn("b", vec![], json!({}), false, None)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Capacity
    );
    runtime.close().await;
    assert!(turn.snapshot().unwrap().closed);
    assert!(runtime.active_turn("a").is_none());
    assert!(!runtime.is_thread_loaded("a"));
    turn.close();
}
#[tokio::test]
async fn a_waiting_stream_consumer_never_blocks_steer_admission_or_its_watermark() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let turn = start(&runtime, "a", false).await;
    let id = turn.snapshot().unwrap().turn_id;
    turn.next().await.unwrap();
    let reader = {
        let turn = turn.clone();
        tokio::spawn(async move { turn.next().await })
    };
    tokio::task::yield_now().await;
    plan(
        &runtime,
        "turn/steer",
        json!({"events":[],"after":[event("item/agentMessage/delta","a",&id)]}),
    )
    .await;
    let (_, watermark) =
        tokio::time::timeout(Duration::from_secs(1), turn.steer(vec![], None, None))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(watermark, 1);
    assert_eq!(reader.await.unwrap().unwrap().sequence, 2);
    turn.close();
    runtime.close().await;
}
#[tokio::test]
async fn completed_unclaimed_turns_release_the_bounded_owner_admission() {
    let root = Root::new();
    let runtime = root
        .runtime(Options {
            turn_owner_limit: 1,
            ..Options::default()
        })
        .await;
    plan(
        &runtime,
        "turn/start",
        json!({"turn":"A","no_response":true}),
    )
    .await;
    let mut admission = runtime
        .begin_turn(
            "a",
            vec![],
            json!({}),
            false,
            Some(Duration::from_millis(20)),
        )
        .unwrap();
    assert!(admission.accept().await.is_err());
    drop(admission);
    emit(&runtime, vec![event("turn/completed", "a", "A")]).await;
    let next = start(&runtime, "b", false).await;
    next.close();
    runtime.close().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_admissions_cannot_leave_sent_turns_without_a_reclaimable_owner() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    for n in 0..100 {
        drop(
            runtime
                .begin_turn(&format!("thread-{n}"), vec![], json!({}), false, None)
                .unwrap(),
        );
    }
    for call in calls(&runtime, "turn/start").await {
        let thread = call["params"]["threadId"].as_str().unwrap();
        let turn = runtime
            .owned_turn(thread)
            .expect("delivered input retains its owner");
        assert!(!turn.snapshot().unwrap().turn_id.is_empty());
        turn.close();
    }
    runtime.close().await;
}
#[tokio::test]
async fn the_last_domain_owner_retires_its_generation_even_with_a_transport_clone() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    let client = runtime.client().clone();
    plan(&runtime, "turn/start", json!({"no_response":true})).await;
    let mut admission = runtime
        .begin_turn(
            "a",
            vec![],
            json!({}),
            false,
            Some(Duration::from_millis(20)),
        )
        .unwrap();
    assert!(admission.accept().await.is_err());
    drop(admission);
    drop(runtime);
    assert!(!client.ready());
    assert_eq!(
        Runtime::attach(client.clone(), Options::default())
            .err()
            .unwrap()
            .kind,
        ErrorKind::Disconnected
    );
    client.close().await;
}
#[tokio::test]
async fn invalid_start_receipts_preserve_observed_ownership_instead_of_replaying_input() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    for result in [json!({}), json!({"turn":{"id":"another"}})] {
        plan(&runtime, "turn/start", json!({"turn":"A","result":result})).await;
        let mut admission = runtime
            .begin_turn("a", vec![], json!({}), false, None)
            .unwrap();
        let error = admission.accept().await.err().unwrap();
        assert!(error.request_sent());
        assert!(!error.safe_to_retry());
        let turn = admission.turn();
        assert_eq!(turn.snapshot().unwrap().turn_id, "A");
        turn.interrupt().await.unwrap();
        turn.close();
    }
    assert_eq!(calls(&runtime, "turn/start").await.len(), 2);
    runtime.close().await;
}
#[tokio::test]
async fn native_acknowledgements_accept_future_fields_without_accepting_scalars() {
    let root = Root::new();
    let runtime = root.runtime(Options::default()).await;
    for method in ["thread/compact/start", "thread/delete"] {
        plan(
            &runtime,
            method,
            json!({"result":{"future":{"retained":true}}}),
        )
        .await;
        if method == "thread/delete" {
            runtime.delete_thread("a").await.unwrap();
        } else {
            runtime.compact_thread("a").await.unwrap();
        }
        plan(&runtime, method, json!({"result":true})).await;
        let error = if method == "thread/delete" {
            runtime.delete_thread("a").await.err().unwrap()
        } else {
            runtime.compact_thread("a").await.err().unwrap()
        };
        assert!(error.request_sent());
        assert!(!error.safe_to_retry());
    }
    runtime.close().await;
}
