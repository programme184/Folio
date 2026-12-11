use super::{normalize::*, staging};
use serde_json::{Value, json};
pub(crate) fn input() -> Request {
    Request {
        observation: Observation {
            backend: " CODEX ".into(),
            text: [
                ("claude_permission_mode", "invalid"),
                ("cursor_permission_mode", "plan"),
                ("opencode_permission_mode", "default"),
                ("provider_jobs_access", " BLOCKED "),
                ("effort", "Extra-High"),
                ("cursor_identity", "thread"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
            gemini_permission_missing: true,
            cursor_identity_present: true,
            null_defaults: vec!["codex_approval_policy".into()],
            profile_missing: true,
            goal_active: true,
            terminal_marker_present: true,
            provider_id: "thread".into(),
            session_id: "a".into(),
        },
        defaults: json!({"claude_permission_mode":"default","cursor_permission_mode":"default","opencode_permission_mode":"default", "codex_approval_policy":"never","codex_permission_profile":null,"provider_jobs_access":"blocked"}),
        effort_aliases: json!({"extra-high":"xhigh"}),
        efforts: json!(["low", "medium", "high", "xhigh"]),
        now: "now".into(),
    }
}
#[test]
fn codex_restart_resets_only_process_state_and_preserves_goal_payload() {
    let plan = input().plan().unwrap();
    let mut row = json!({"id":"a","codex_goal":{"status":"active","objective":"retain","unknown":{"$serde_json::private::Number":"huge"}},
        "codex_needs_user_action":0,"codex_pending_interaction_count":false,"_codex_token_usage_terminal":true,"private":"retain"});
    assert!(plan.apply(&mut row).unwrap());
    assert_eq!(row["codex_goal"]["status"], "paused");
    assert_eq!(row["codex_goal"]["objective"], "retain");
    assert_eq!(
        row["codex_goal"]["unknown"],
        json!({"$serde_json::private::Number":"huge"})
    );
    assert_eq!(
        row["_codex_goal_reconciliation_required"]["recorded_at"],
        "now"
    );
    assert_eq!(row["codex_needs_user_action"], 0);
    assert_eq!(row["codex_pending_interaction_count"], false);
    assert_eq!(row["codex_thread_status"], json!({"type":"notLoaded"}));
    assert_eq!(row["effort"], "xhigh");
    assert_eq!(row["provider_jobs_access"], "blocked");
    assert_eq!(row["private"], "retain");
    assert!(row.get("_codex_token_usage_terminal").is_none());
    assert_eq!(plan.index, Some(("thread".into(), "a".into())));
}
#[test]
fn invalid_cursor_resume_clears_only_its_runtime_injection_checkpoint() {
    let mut input = input();
    input.observation.backend = "cursor".into();
    input
        .observation
        .text
        .insert("cursor_identity".into(), "../escape".into());
    let mut row = json!({"cursor_session_id":"../escape","session_id":"../escape","cursor_instruction_hash":"old",
        "cursor_instruction_version":3,"_codex_token_usage_terminal":true,"codex_goal":{"status":"active"}});
    input.plan().unwrap().apply(&mut row).unwrap();
    assert_eq!(row["cursor_session_id"], Value::Null);
    assert_eq!(row["session_id"], Value::Null);
    assert!(row.get("cursor_instruction_hash").is_none());
    assert!(row.get("cursor_instruction_version").is_none());
    assert_eq!(row["codex_goal"]["status"], "active");
    assert_eq!(row["_codex_token_usage_terminal"], true);
}
#[test]
fn wrong_goal_shape_cannot_partially_normalize_the_record() {
    let plan = input().plan().unwrap();
    let mut row = json!({"codex_goal":null,"private":"retain"});
    let original = row.clone();
    assert!(plan.apply(&mut row).is_err());
    assert_eq!(row, original);
}
#[test]
fn missing_observations_fail_before_any_record_mutation() {
    let mut input = input();
    input.observation.text.remove("effort");
    assert!(input.plan().is_err());
}
#[test]
fn proposed_cleanup_is_not_a_durable_retirement_receipt() {
    let records = vec![
        staging::Record {
            key: "import".into(),
            import_initializing: true,
            fork_initializing: true,
            backend: "codex".into(),
            provider_id: "source".into(),
        },
        staging::Record {
            key: "fork".into(),
            import_initializing: false,
            fork_initializing: true,
            backend: "codex".into(),
            provider_id: "orphan".into(),
        },
        staging::Record {
            key: "empty".into(),
            import_initializing: false,
            fork_initializing: true,
            backend: "codex".into(),
            provider_id: String::new(),
        },
    ];
    let plan = staging::plan(&records, &Default::default(), &Default::default());
    assert_eq!(plan.imports, vec!["import"]);
    assert_eq!(plan.removable_forks, vec!["empty"]);
    assert_eq!(
        plan.proposed_cleanup.into_iter().collect::<Vec<_>>(),
        vec!["orphan"]
    );
    assert!(plan.persist_cleanup);
    let durable = ["orphan".into()].into_iter().collect();
    let plan = staging::plan(&records, &durable, &durable);
    assert_eq!(plan.removable_forks, vec!["fork", "empty"]);
    assert!(!plan.persist_cleanup);
}
