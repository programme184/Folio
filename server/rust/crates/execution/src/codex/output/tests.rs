use super::*;
fn notice(method: &str, turn: &str, params: Value) -> Value {
    let mut params = params;
    params["turnId"] = json!(turn);
    params["threadId"] = json!("thread");
    json!({"method":method,"params":params})
}
fn push(p: &mut Projector, n: u64, method: &str, params: Value, stopped: bool) -> Effects {
    p.push(
        n,
        &notice(method, "t", params),
        stopped,
        json!(10),
        "2030-01-01T00:00:00Z",
    )
    .unwrap()
}
fn owner() -> Projector {
    let mut p = Projector::new("run".into(), "thread".into()).unwrap();
    push(&mut p, 1, "turn/started", json!({}), false);
    p
}
#[test]
fn distinct_exposed_channels_keep_tool_anchor_and_authoritative_completion() {
    let mut p = owner();
    push(
        &mut p,
        2,
        "item/reasoning/textDelta",
        json!({"itemId":"r","delta":"plain partial"}),
        false,
    );
    p.push(
        3,
        &notice(
            "item/reasoning/summaryTextDelta",
            "t",
            json!({"itemId":"r","delta":"summary"}),
        ),
        false,
        json!(11),
        "2030-01-01T00:00:01Z",
    )
    .unwrap();
    let items = p.snapshot();
    assert_eq!(items[0]["phase"], "summary");
    assert_eq!(items[0]["after_seq"], 11);
    assert_eq!(items[1]["phase"], "reasoning");
    assert_eq!(items[1]["after_seq"], 10);
    let done = push(
        &mut p,
        4,
        "item/completed",
        json!({"item":{"id":"r","type":"reasoning","summary":["authoritative"],"content":["native plaintext"],"encrypted_content":"must never render"}}),
        false,
    );
    assert_eq!(done.durable.len(), 2);
    assert_eq!(done.durable[0]["text"], "authoritative");
    assert_eq!(done.durable[1]["type"], "reasoning_text");
    assert_eq!(done.durable[1]["text"], "native plaintext");
    assert!(p.snapshot().is_empty());
    assert!(
        push(
            &mut p,
            5,
            "item/reasoning/textDelta",
            json!({"itemId":"r","delta":"late"}),
            false
        )
        .durable
        .is_empty()
    );
    assert!(p.snapshot().is_empty());
}
#[test]
fn phase_less_messages_wait_for_native_context_and_stop_cannot_promote_them() {
    let mut p = owner();
    let msg = |id: &str, text: &str| json!({"item":{"id":id,"type":"agentMessage","text":text}});
    assert!(
        push(&mut p, 2, "item/completed", msg("a", "progress"), false)
            .durable
            .is_empty()
    );
    let tool = push(
        &mut p,
        3,
        "item/started",
        json!({"item":{"id":"c","type":"commandExecution","command":"pwd"}}),
        false,
    );
    assert_eq!(tool.durable[0]["type"], "reasoning_summary");
    assert_eq!(tool.durable[0]["phase"], "commentary");
    assert_eq!(tool.durable[1]["type"], "tool_started");
    push(
        &mut p,
        4,
        "item/completed",
        msg("b", "unacknowledged final"),
        false,
    );
    let terminal = push(
        &mut p,
        5,
        "turn/completed",
        json!({"turn":{"id":"t","status":"interrupted"}}),
        true,
    );
    assert!(terminal.durable.is_empty());
    assert_eq!(terminal.terminal.unwrap()["result_text"], "");
}
#[test]
fn interruption_retains_received_thinking_once_with_original_anchor() {
    let mut p = owner();
    push(
        &mut p,
        2,
        "item/reasoning/summaryTextDelta",
        json!({"itemId":"r","delta":"visible summary"}),
        false,
    );
    let done = push(
        &mut p,
        3,
        "turn/completed",
        json!({"turn":{"id":"t","status":"interrupted"}}),
        true,
    );
    assert_eq!(done.durable[0]["partial"], true);
    assert_eq!(done.durable[0]["reasoning_after_seq"], 10);
    assert_eq!(done.durable[0]["text"], "visible summary");
    assert!(
        push(
            &mut p,
            4,
            "turn/completed",
            json!({"turn":{"id":"t","status":"interrupted"}}),
            true
        )
        .durable
        .is_empty()
    );
}
#[test]
fn live_bound_does_not_truncate_retained_completion_and_unicode_sections_keep_order() {
    let mut p = owner();
    push(
        &mut p,
        2,
        "item/reasoning/summaryTextDelta",
        json!({"itemId":"r","summaryIndex":1,"delta":"尾"}),
        false,
    );
    let large = "思".repeat(1_000_001);
    push(
        &mut p,
        3,
        "item/reasoning/summaryTextDelta",
        json!({"itemId":"r","summaryIndex":0,"delta":large}),
        false,
    );
    let items = p.snapshot();
    assert_eq!(
        items[0]["text"].as_str().unwrap().chars().count(),
        1_000_000
    );
    assert_eq!(items[0]["text_truncated"], true);
    let done = push(
        &mut p,
        4,
        "item/completed",
        json!({"item":{"id":"r","type":"reasoning"}}),
        false,
    );
    assert_eq!(done.durable[0]["text"], format!("{large}\n尾"));
}
#[test]
fn native_failure_scope_and_late_prior_turns_cannot_replace_successor_output() {
    let mut p = owner();
    push(
        &mut p,
        2,
        "error",
        json!({"message":"Reconnecting... 2/2"}),
        false,
    );
    assert!(
        push(
            &mut p,
            3,
            "turn/completed",
            json!({"turn":{"id":"t","status":"failed"}}),
            false
        )
        .terminal
        .unwrap()["error"]
            .is_null()
    );
    p.push(
        4,
        &notice("turn/started", "next", json!({})),
        false,
        json!(10),
        "t",
    )
    .unwrap();
    let stale = p
        .push(
            5,
            &notice(
                "turn/completed",
                "t",
                json!({"turn":{"id":"t","status":"completed"}}),
            ),
            false,
            json!(10),
            "t",
        )
        .unwrap();
    assert!(stale.terminal.is_none());
    assert!(
        p.push(
            5,
            &notice("turn/started", "next", json!({})),
            false,
            json!(10),
            "t"
        )
        .is_err()
    );
    assert!(
        p.push(
            6,
            &notice("turn/started", "next", json!({})),
            false,
            json!(10),
            "t"
        )
        .is_err()
    );
}

#[tokio::test]
async fn completed_unicode_thinking_survives_actual_journal_commit_and_reopen() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let ownership = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(root.path()).unwrap());
    let journal = agentsdock_chat::delivery::Journal::open(ownership.clone(), "chat".into())
        .await
        .unwrap();
    let mut p = owner();
    let full = "思".repeat(1_000_001);
    push(
        &mut p,
        2,
        "item/reasoning/textDelta",
        json!({"itemId":"r","delta":full}),
        false,
    );
    let completion = push(
        &mut p,
        3,
        "item/completed",
        json!({"item":{"id":"r","type":"reasoning"}}),
        false,
    );
    completion
        .commit(&journal, "2030-01-01T00:00:00Z")
        .await
        .unwrap();
    journal.close().await.unwrap();
    let bytes = std::fs::read(root.path().join("sessions/chat/events.jsonl")).unwrap();
    let stored: Value =
        agentsdock_contracts::json::parse(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert_eq!(stored["type"], "reasoning_text");
    assert_eq!(stored["text"], full);
    assert_eq!(stored["seq"], 1);
    let reopened = agentsdock_chat::delivery::Journal::open(ownership, "chat".into())
        .await
        .unwrap();
    assert_eq!(reopened.tip().as_str(), "1");
    reopened.close().await.unwrap();
}
