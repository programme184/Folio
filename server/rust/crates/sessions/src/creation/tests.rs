use super::*;
pub(crate) fn prepared(id: &str) -> Request {
    Request {
        request: json!({}),
        id: id.into(),
        now: "now".into(),
        default_backend: "codex".into(),
        cwd: "/fixture".into(),
        runtime: json!({"codex_provider":"default","provider_connection":"default","model":"model","effort":"high"}),
        defaults: json!({"provider_jobs_access":"blocked","codex_permission_profile":null}),
        parent_id: Value::Null,
        provider_title: Value::Null,
        fork: false,
        importing: false,
        agent_created: false,
        max_prompt_chars: 100,
    }
}
#[test]
fn placeholders_and_explicit_import_titles_have_distinct_ownership() {
    let mut input = prepared("a");
    input.request =
        json!({"provider_session_id":"abcdefgh-thread","title":"Resumed Codex abcdefgh"});
    let row = input.prepare(&[]).unwrap();
    assert_eq!(row["_title_source"], "placeholder");
    assert_eq!(row["backend_locked"], true);
    assert_eq!(row["session_id"], "abcdefgh-thread");
    assert!(row.get("_empty_chat_cleanup").is_none());
    input.importing = true;
    let row = input.prepare(&[]).unwrap();
    assert_eq!(row["_title_source"], "manual");
    assert_eq!(row["_fork_initializing"], true);
    assert_eq!(row["_history_import_initializing"], true);
}
#[test]
fn agent_and_fork_creation_never_inherit_chat_route_authority() {
    let mut input = prepared("a");
    input.agent_created = true;
    input.fork = true;
    input.parent_id = json!("parent");
    let row = input.prepare(&[]).unwrap();
    assert_eq!(row["provider_cross_chat_routes"], json!([]));
    assert_eq!(row["provider_cross_chat_route_audit"], json!([]));
    assert!(row.get("_empty_chat_cleanup").is_none());
    assert_eq!(row["_fork_initializing"], true);
}
#[test]
fn bounded_ascii_provider_identifiers_are_checked_even_when_parked() {
    for id in ["../escape", "a/b", "中文", "", " abc-123 "] {
        let request = json!({"backend":"claude","cursor_session_id":id});
        let result = identities(&request, "claude", false);
        assert_eq!(result.is_ok(), id.is_empty() || id == " abc-123 ");
    }
    assert!(identities(&json!({}), "", false).is_err());
    assert!(
        identities(
            &json!({"opencode_session_id":"a".repeat(257)}),
            "claude",
            false
        )
        .is_err()
    );
}
#[test]
fn section_order_and_unicode_prompt_policy_are_shared_with_settings() {
    let mut input = prepared("a");
    input.request = json!({"pinned":true,"archived":true,"system_prompt":"\u{1c}😀\u{1f}"});
    let row = input
        .prepare(&[json!({"id":"peer","archived":true,"sort_order":-2000})])
        .unwrap();
    assert_eq!(row["pinned"], false);
    assert_eq!(row["archived_at"], "now");
    assert_eq!(row["sort_order"], -3000.0);
    assert_eq!(row["system_prompt"], "😀");
    input.max_prompt_chars = 0;
    assert!(input.prepare(&[]).is_err());
}
