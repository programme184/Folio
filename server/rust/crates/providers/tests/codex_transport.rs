#![cfg(all(unix, feature = "fixture-tools"))]
use agentsdock_providers::codex::{Client, Config, Delivery, ErrorKind, Scope};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "agentsdock-codex-rpc-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn config(&self) -> Config {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), self.0.clone().into_os_string());
        env.insert("AGENTSDOCK_CODEX_RPC_FIXTURE".into(), "1".into());
        let mut config = Config::new(
            PathBuf::from(env!("CARGO_BIN_EXE_native-codex-fixture")),
            self.0.clone(),
            env,
        );
        config.request_timeout = Duration::from_secs(2);
        config.process_exit_timeout = Duration::from_millis(30);
        config
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn event(method: &str, thread: &str, turn: &str) -> Value {
    json!({"method":method,"params":{"threadId":thread,"turnId":turn,"text":"native text"}})
}
#[tokio::test]
async fn multiplexes_out_of_order_responses_and_preserves_generation() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    assert!(client.ready());
    assert_eq!(
        client.initialize_result().unwrap()["userAgent"],
        "native-fixture"
    );
    let slow = client
        .begin_request("delayed", json!({"ms":80}), None, None, None)
        .unwrap();
    let fast = client
        .begin_request("echo", json!({"n":9}), None, None, None)
        .unwrap();
    assert_eq!(fast.wait().await.unwrap().value["n"], 9);
    assert_eq!(slow.wait().await.unwrap().value["delayed"], true);
    let error = client.request("reject", json!({})).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Rejected);
    assert!(error.request_sent());
    assert!(error.safe_to_retry());
    client.close().await;
    assert!(!client.ready());
}
#[tokio::test]
async fn wire_notifications_retain_chronology_scopes_and_response_watermarks() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    let mut thread = client
        .subscribe(Scope {
            thread: Some("a".into()),
            turn: None,
        })
        .unwrap();
    let mut turn = client
        .subscribe(Scope {
            thread: Some("a".into()),
            turn: Some("t".into()),
        })
        .unwrap();
    let events = vec![
        event("item/reasoning/textDelta", "a", "t"),
        event("item/agentMessage/delta", "b", "t"),
        event("item/agentMessage/delta", "a", "t"),
        event("turn/completed", "a", "t"),
    ];
    let reply = client
        .begin_request("emit", json!({"events":events}), None, Some(&thread), None)
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(reply.notification_watermark, Some(3));
    for sequence in 1..=3 {
        let a = thread.next().await.unwrap();
        let b = turn.next().await.unwrap();
        assert_eq!(a.sequence, sequence);
        assert_eq!(a.value, b.value);
    }
    assert_eq!(turn.next().await.err().unwrap().kind, ErrorKind::Closed);
    client
        .request("emit", json!({"events":[event("turn/started","a","next")]}))
        .await
        .unwrap();
    assert_eq!(thread.next().await.unwrap().sequence, 4);
    client.close().await;
}
#[tokio::test]
async fn overflow_is_explicit_and_does_not_block_other_threads() {
    let root = Root::new();
    let mut config = root.config();
    config.notification_limit = 2;
    let client = Client::start(config).await.unwrap();
    let mut flooded = client
        .subscribe(Scope {
            thread: Some("a".into()),
            turn: None,
        })
        .unwrap();
    let mut peer = client
        .subscribe(Scope {
            thread: Some("b".into()),
            turn: None,
        })
        .unwrap();
    client.request("emit",json!({"events":[event("delta","a","t"),event("delta","a","t"),event("delta","a","t"),event("delta","b","t")]})).await.unwrap();
    assert_eq!(
        flooded.next().await.err().unwrap().kind,
        ErrorKind::Capacity
    );
    assert_eq!(peer.next().await.unwrap().sequence, 1);
    assert!(client.request("echo", json!({})).await.is_ok());
    client.close().await;
}
#[tokio::test]
async fn expired_and_cancelled_queued_work_sends_nothing_and_sent_timeout_is_ambiguous() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    let request = client
        .begin_request("crash", json!({}), None, None, None)
        .unwrap();
    drop(request);
    let error = client
        .begin_request("crash", json!({}), Some(Duration::ZERO), None, None)
        .unwrap()
        .wait()
        .await
        .err()
        .unwrap();
    assert_eq!(error.delivery, Delivery::Queued);
    assert!(error.safe_to_retry());
    let error = client
        .begin_request(
            "hang",
            json!({}),
            Some(Duration::from_millis(30)),
            None,
            None,
        )
        .unwrap()
        .wait()
        .await
        .err()
        .unwrap();
    assert!(error.request_sent());
    assert!(!error.safe_to_retry());
    assert!(client.request("echo", json!({})).await.is_ok());
    client.close().await;
}
#[tokio::test]
async fn guards_recheck_at_the_writer_boundary_and_admission_is_bounded() {
    let root = Root::new();
    let mut config = root.config();
    config.pending_limit = 1;
    let client = Client::start(config).await.unwrap();
    let allowed = Arc::new(AtomicBool::new(true));
    let guard = allowed.clone();
    let request = client
        .begin_request(
            "crash",
            json!({}),
            None,
            None,
            Some(Arc::new(move || guard.load(Ordering::Acquire))),
        )
        .unwrap();
    allowed.store(false, Ordering::Release);
    assert_eq!(
        client
            .begin_request("echo", json!({}), None, None, None)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Capacity
    );
    let error = request.wait().await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Ownership);
    assert!(!error.request_sent());
    assert!(client.request("echo", json!({})).await.is_ok());
    client.close().await;
}
#[tokio::test]
async fn default_approvals_decline_and_forwarded_callbacks_do_not_block_stdout() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    let mut sub = client.subscribe(Scope::default()).unwrap();
    client
        .request(
            "approve",
            json!({"method":"item/commandExecution/requestApproval"}),
        )
        .await
        .unwrap();
    assert_eq!(
        sub.next().await.unwrap().value["params"]["response"]["result"]["decision"],
        "decline"
    );
    client.close().await;
    let mut config = root.config();
    config.forward_server_requests = true;
    let client = Client::start(config).await.unwrap();
    let mut requests = client.take_server_requests().unwrap();
    let mut sub = client.subscribe(Scope::default()).unwrap();
    client
        .request("approve", json!({"method":"item/tool/requestUserInput"}))
        .await
        .unwrap();
    let request = requests.next().await.unwrap();
    assert!(client.request("echo", json!({})).await.is_ok());
    request
        .respond(json!({"answers":{"q":{"answers":["explicit"]}}}))
        .await
        .unwrap();
    assert_eq!(
        sub.next().await.unwrap().value["params"]["response"]["result"]["answers"]["q"]["answers"]
            [0],
        "explicit"
    );
    client
        .request(
            "approve",
            json!({"method":"item/fileChange/requestApproval","requestId":8}),
        )
        .await
        .unwrap();
    drop(requests.next().await.unwrap());
    assert_eq!(
        sub.next().await.unwrap().value["params"]["response"]["result"]["decision"],
        "decline"
    );
    client.close().await;
}
#[tokio::test]
async fn resolved_callbacks_cannot_approve_stale_authority() {
    let root = Root::new();
    let mut config = root.config();
    config.forward_server_requests = true;
    let client = Client::start(config).await.unwrap();
    let mut requests = client.take_server_requests().unwrap();
    client
        .request(
            "approve",
            json!({"method":"item/commandExecution/requestApproval"}),
        )
        .await
        .unwrap();
    let request = requests.next().await.unwrap();
    client.request("emit",json!({"events":[{"method":"serverRequest/resolved","params":{"requestId":"approval-1"}}]})).await.unwrap();
    assert!(!request.active());
    assert_eq!(
        request
            .respond(json!({"decision":"accept"}))
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::Closed
    );
    client.close().await;
}
#[tokio::test]
async fn auth_data_is_redacted_and_not_exposed_as_chat_events_or_stderr() {
    let root = Root::new();
    let mut config = root.config();
    config.sensitive_values = vec!["credential-marker".into()];
    config.parse_offload_threshold = 1;
    let client = Client::start(config).await.unwrap();
    let mut sub = client.subscribe(Scope::default()).unwrap();
    assert_eq!(
        client
            .request("echo", json!({"nested":["credential-marker"]}))
            .await
            .unwrap()
            .value["nested"][0],
        "[REDACTED]"
    );
    let error = client
        .request("account/reject", json!({}))
        .await
        .err()
        .unwrap();
    assert!(error.upstream.is_none());
    client.request("account/change", json!({})).await.unwrap();
    assert_eq!(client.account_epoch(), 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(15), sub.next())
            .await
            .is_err()
    );
    assert!(client.stderr_tail().is_empty());
    client.close().await;
}
#[tokio::test]
async fn death_oversize_and_truncated_frames_fail_pending_requests_without_replay() {
    for method in ["crash", "oversize", "partial"] {
        let root = Root::new();
        let mut config = root.config();
        config.frame_limit = 1024;
        let client = Client::start(config).await.unwrap();
        let error = client
            .request(method, json!({"bytes":2048}))
            .await
            .err()
            .unwrap();
        assert!(error.request_sent());
        assert!(!error.safe_to_retry());
        client.close().await;
        assert_eq!(unsafe { libc::kill(client.process_id() as i32, 0) }, -1);
    }
}
#[tokio::test]
async fn partial_pipe_timeout_retires_the_generation_and_last_handle_drop_reaps() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    client.request("stall-pipe", json!({})).await.unwrap();
    let error = client
        .begin_request(
            "echo",
            json!({"large":"x".repeat(256*1024)}),
            Some(Duration::from_millis(500)),
            None,
            None,
        )
        .unwrap()
        .wait()
        .await
        .err()
        .unwrap();
    assert!(error.request_sent());
    assert!(!error.safe_to_retry());
    client.close().await;
    assert!(!client.ready());
    let error = client.request("echo", json!({})).await.err().unwrap();
    assert!(!error.request_sent());
    assert!(error.safe_to_retry());
    let client = Client::start(root.config()).await.unwrap();
    let pid = client.process_id();
    drop(client);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if unsafe { libc::kill(pid as i32, 0) } < 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn leader_exit_cleans_its_descendants_even_when_they_retain_stdout() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    // Establish the exact child before terminating its leader. Process exit
    // and stdout dispatch have no ordering guarantee; racing an immediate
    // leader exit against this PID acknowledgement made the fixture flaky.
    let pid = client
        .request("descendant", json!({"holdLeader":true}))
        .await
        .unwrap()
        .value["pid"]
        .as_u64()
        .unwrap();
    // Do not initiate close: SIGCHLD supervision must detect the dead leader
    // even though a descendant is keeping stdout open.
    let error = client.request("crash", json!({})).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !client.ready() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    client.close().await;
    let path = format!("/proc/{pid}/stat");
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let stat = std::fs::read_to_string(&path).unwrap_or_default();
            if stat.is_empty()
                || stat
                    .rsplit_once(") ")
                    .is_some_and(|(_, suffix)| suffix.starts_with('Z'))
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn boundaries_never_cross_generations_and_subscription_admission_is_bounded() {
    let root = Root::new();
    let mut config = root.config();
    config.subscription_limit = 1;
    let client = Client::start(config).await.unwrap();
    let subscription = client.subscribe(Scope::default()).unwrap();
    assert_eq!(
        client.subscribe(Scope::default()).err().unwrap().kind,
        ErrorKind::Capacity
    );
    let other = Client::start(root.config()).await.unwrap();
    assert_eq!(
        other
            .begin_request("echo", json!({}), None, Some(&subscription), None)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Ownership
    );
    drop(subscription);
    assert!(client.subscribe(Scope::default()).is_ok());
    client.close().await;
    other.close().await;
}

async fn wait_pid(path: &std::path::Path) -> u32 {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.parse()
            {
                return pid;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}
async fn wait_reaped(pid: u32) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if unsafe { libc::kill(pid as i32, 0) } < 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn failed_or_cancelled_initialization_always_reaps_its_exact_generation() {
    let root = Root::new();
    for fixture in ["scalar", "hang"] {
        let path = root.0.join(format!("pid-{fixture}"));
        let mut config = root.config();
        config.environment.insert(
            "AGENTSDOCK_CODEX_RPC_PID_FILE".into(),
            path.clone().into_os_string(),
        );
        config.initialize = json!({"fixture":fixture});
        if fixture == "scalar" {
            assert_eq!(
                Client::start(config).await.err().unwrap().kind,
                ErrorKind::Protocol
            );
            wait_reaped(wait_pid(&path).await).await;
        } else {
            let start = tokio::spawn(Client::start(config));
            let pid = wait_pid(&path).await;
            start.abort();
            assert!(start.await.err().unwrap().is_cancelled());
            wait_reaped(pid).await;
        }
    }
    let mut config = root.config();
    config.executable = root.0.join("no-executable");
    let error = Client::start(config).await.err().unwrap();
    assert!(!error.request_sent());
    assert!(error.safe_to_retry());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_callers_and_receivers_preserve_every_reply_without_event_copying() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    let mut first = client.subscribe(Scope::default()).unwrap();
    let mut second = client.subscribe(Scope::default()).unwrap();
    let mut tasks = Vec::new();
    for n in 0..64 {
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            assert_eq!(
                client.request("echo", json!({"n":n})).await.unwrap().value["n"],
                n
            );
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    client
        .request(
            "emit",
            json!({"events":[event("item/agentMessage/delta","a","turn")]}),
        )
        .await
        .unwrap();
    let first = first.next().await.unwrap();
    let second = second.next().await.unwrap();
    assert!(Arc::ptr_eq(&first.value, &second.value));
    client.close().await;
}
#[tokio::test]
async fn duplicate_server_request_identity_closes_authority_without_sending_an_approval() {
    let root = Root::new();
    let mut config = root.config();
    config.forward_server_requests = true;
    let client = Client::start(config).await.unwrap();
    let mut requests = client.take_server_requests().unwrap();
    client
        .request(
            "approve",
            json!({"method":"item/commandExecution/requestApproval"}),
        )
        .await
        .unwrap();
    let request = requests.next().await.unwrap();
    let error = client
        .request(
            "approve",
            json!({"method":"item/commandExecution/requestApproval"}),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Protocol);
    assert!(!request.active());
    client.close().await;
}
#[tokio::test]
async fn a_final_unterminated_stderr_line_is_not_a_protocol_disconnect() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    client.request("stderr-partial", json!({})).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if !client.stderr_tail().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(client.stderr_tail(), vec!["partial diagnostic"]);
    assert!(client.ready());
    assert!(client.request("echo", json!({})).await.is_ok());
    client.close().await;
}
#[tokio::test]
async fn a_status_write_deadline_does_not_retire_unrelated_live_threads() {
    let root = Root::new();
    let client = Client::start(root.config()).await.unwrap();
    client.request("stall-pipe", json!({})).await.unwrap();
    let error = client
        .begin_request(
            "account/read",
            json!({"large":"x".repeat(256*1024)}),
            Some(Duration::from_millis(500)),
            None,
            None,
        )
        .unwrap()
        .wait()
        .await
        .err()
        .unwrap();
    assert!(error.request_sent());
    assert!(!error.safe_to_retry());
    assert!(client.ready());
    client.close().await;
    assert!(!client.ready());
}
