//! Persisted event projection shared by future REST and WebSocket handlers.
//! Provider history repair and non-string output rendering are explicit host
//! ports; an API cannot safely bypass them by serializing a raw event.
use serde_json::Value;

pub trait Context {
    type Error;
    fn provider_history(&mut self, event: Value, session_id: &str) -> Result<Value, Self::Error>;
    fn output_text(&mut self, output: &Value) -> Result<String, Self::Error>;
    fn fork_internal_run(&mut self, run_id: &str) -> Result<bool, Self::Error>;
    fn output_limit(&self) -> usize;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimelineMode {
    Client,
    Visible,
    Compact,
}

fn text(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(value) => value.trim().into(),
        Value::Number(value) if value.to_string() == "0" => String::new(),
        value => value.to_string().trim().into(),
    }
}

fn field(event: &Value, key: &str) -> String {
    text(&event[key])
}

/// A file/artifact record with no explicit owner can appear only on a row
/// whose source chat identity proves that it was not copied by a fork.
pub fn event_files_belong_to_session(event: &Value, session_id: &str) -> bool {
    if session_id.is_empty() {
        return true;
    }
    for key in ["file", "artifact"] {
        let Some(record) = event[key].as_object() else {
            continue;
        };
        let owner = record.get("session_id").map(text).unwrap_or_default();
        if !owner.is_empty() && owner != session_id {
            return false;
        }
        if owner.is_empty()
            && (event["forked"] == true
                || !field(event, "session_id").is_empty()
                    && field(event, "session_id") != session_id
                || !field(event, "original_session_id").is_empty()
                    && field(event, "original_session_id") != session_id)
        {
            return false;
        }
    }
    true
}

pub fn is_client_visible_event(event: &Value) -> bool {
    let kind = field(event, "type");
    if matches!(
        kind.as_str(),
        "_event_sequence_checkpoint" | "agent_chat_created"
    ) {
        return false;
    }
    let cross_chat_owner = [
        "cross_chat_envelope_id",
        "cross_chat_exchange_id",
        "cross_chat_exchange_leg_id",
        "exchange_id",
        "exchange_leg_id",
    ]
    .iter()
    .any(|key| !field(event, key).is_empty());
    !(cross_chat_owner
        && event["purpose"] == "cross_chat_handoff_delivery"
        && matches!(
            kind.as_str(),
            "turn_started"
                | "turn_queued"
                | "turn_unqueued"
                | "turn_queue_updated"
                | "turn_queue_reordered"
                | "turn_queue_run_now"
                | "turn_queue_paused"
                | "turn_queue_delivery_fenced"
        ))
}

fn internal_purpose(purpose: &str) -> bool {
    matches!(
        purpose,
        "chat_mailbox_wake"
            | "server_update_continuation"
            | "handoff_digest"
            | "handoff_digest_delivery"
            | "cross_chat_handoff_delivery"
            | "secure_peer_handoff_delivery"
    )
}

fn bounded_output(text: &str, limit: usize) -> String {
    let limit = limit.max(12_000);
    if text.chars().count() <= limit {
        return text.into();
    }
    let marker = "[Earlier tool output truncated by AgentsServer]\n";
    let tail = limit.saturating_sub(marker.chars().count());
    let suffix: String = text
        .chars()
        .rev()
        .take(tail)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{marker}{suffix}")
}

/// Return only a client-safe event. The context must implement source-proven
/// provider-history repair; `visible` applies the timeline subset after that
/// repair. Hidden raw rows still count as scanned by the catch-up reader.
pub fn project<C: Context>(
    event: Value,
    session_id: &str,
    visible: bool,
    context: &mut C,
) -> Result<Option<Value>, C::Error> {
    project_mode(
        event,
        session_id,
        if visible {
            TimelineMode::Visible
        } else {
            TimelineMode::Client
        },
        context,
    )
}

pub fn project_mode<C: Context>(
    event: Value,
    session_id: &str,
    mode: TimelineMode,
    context: &mut C,
) -> Result<Option<Value>, C::Error> {
    if !event.is_object()
        || !event_files_belong_to_session(&event, session_id)
        || !is_client_visible_event(&event)
    {
        return Ok(None);
    }
    let source_id = field(&event, "session_id");
    let mut event = if source_id.is_empty() {
        event
    } else {
        context.provider_history(event, &source_id)?
    };
    let kind = field(&event, "type");
    let Some(record) = event.as_object_mut() else {
        return Ok(None);
    };
    for key in [
        "provider_cross_chat_route_snapshot",
        "secure_peer_route_snapshots",
        "_history_sync_checkpoint",
    ] {
        record.remove(key);
    }
    if kind.starts_with("emergency_alert_") {
        record.remove("emergency_request_id");
        record.remove("emergency_request_digest");
    }
    if kind == "agent_notification" {
        record.remove("notification_request_id");
        record.remove("notification_request_digest");
    }
    if let Some(output) = record.get("output").filter(|value| !value.is_null()) {
        let rendered = match output.as_str() {
            Some(value) => value.to_owned(),
            None => context.output_text(output)?,
        };
        record.insert(
            "output".into(),
            Value::String(bounded_output(&rendered, context.output_limit())),
        );
    }
    if let Some(job) = record.get_mut("job").and_then(Value::as_object_mut)
        && !job.get("prompt").is_some_and(Value::is_string)
    {
        job.insert("prompt".into(), Value::String(String::new()));
    }
    if mode != TimelineMode::Client {
        let hidden = if mode == TimelineMode::Compact {
            matches!(
                kind.as_str(),
                "raw_event"
                    | "reasoning_summary"
                    | "reasoning_text"
                    | "tool_started"
                    | "tool_finished"
                    | "process_started"
                    | "provider_session"
                    | "cwd_fallback"
                    | "history_imported"
                    | "backend_changed"
                    | "session_created"
                    | "code_diff"
            )
        } else {
            kind == "raw_event"
        };
        if hidden {
            return Ok(None);
        }
        if event["forked"] == true {
            if internal_purpose(&field(&event, "purpose")) {
                return Ok(None);
            }
            let run_id = field(&event, "run_id");
            if !run_id.is_empty() && context.fork_internal_run(&run_id)? {
                return Ok(None);
            }
        }
    }
    Ok(Some(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::convert::Infallible;

    struct Fixture;
    impl Context for Fixture {
        type Error = Infallible;
        fn provider_history(&mut self, mut event: Value, _: &str) -> Result<Value, Self::Error> {
            if event["imported"] == true {
                event["prompt"] = json!("");
            }
            Ok(event)
        }
        fn output_text(&mut self, _: &Value) -> Result<String, Self::Error> {
            Ok("rendered".into())
        }
        fn fork_internal_run(&mut self, run_id: &str) -> Result<bool, Self::Error> {
            Ok(run_id == "hidden")
        }
        fn output_limit(&self) -> usize {
            12_000
        }
    }

    #[test]
    fn hides_internal_cross_chat_and_fork_rows() {
        let mut context = Fixture;
        for row in [
            json!({"type":"_event_sequence_checkpoint"}),
            json!({"type":"agent_chat_created"}),
            json!({"type":"turn_started","exchange_id":"x","purpose":"cross_chat_handoff_delivery"}),
        ] {
            assert!(project(row, "chat", false, &mut context).unwrap().is_none());
        }
        assert!(
            project(
                json!({"type":"assistant_text","forked":true,"run_id":"hidden"}),
                "chat",
                true,
                &mut context
            )
            .unwrap()
            .is_none()
        );
        assert!(
            project(
                json!({"type":"assistant_text","forked":true,"run_id":"hidden"}),
                "chat",
                false,
                &mut context
            )
            .unwrap()
            .is_some()
        );
        assert!(
            project(json!({"type":"raw_event"}), "chat", true, &mut context)
                .unwrap()
                .is_none()
        );
        assert!(
            project_mode(
                json!({"type":"reasoning_summary"}),
                "chat",
                TimelineMode::Compact,
                &mut context
            )
            .unwrap()
            .is_none()
        );
        assert!(
            project_mode(
                json!({"type":"assistant_text"}),
                "chat",
                TimelineMode::Compact,
                &mut context
            )
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn rejects_cross_chat_files_and_unproven_fork_origins() {
        let mut context = Fixture;
        for row in [
            json!({"type":"file_uploaded","file":{"session_id":"other"}}),
            json!({"type":"file_uploaded","file":{},"forked":true}),
            json!({"type":"file_uploaded","file":{},"original_session_id":"other"}),
        ] {
            assert!(project(row, "chat", false, &mut context).unwrap().is_none());
        }
        assert!(
            project(
                json!({"type":"file_uploaded","file":{},"session_id":"chat"}),
                "chat",
                false,
                &mut context
            )
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn redacts_authority_and_notification_fields() {
        let mut context = Fixture;
        let event = json!({"type":"agent_notification","session_id":"chat","imported":true,
            "prompt":"private generated prompt","provider_cross_chat_route_snapshot":{"key":"secret"},
            "secure_peer_route_snapshots":["secret"],"_history_sync_checkpoint":1,
            "notification_request_id":"private","notification_request_digest":"private",
            "job":{"id":"job","prompt":42},"output":[{"text":"private"}]});
        let result = project(event, "chat", false, &mut context)
            .unwrap()
            .unwrap();
        assert_eq!(result["prompt"], "");
        assert_eq!(result["job"]["prompt"], "");
        assert_eq!(result["output"], "rendered");
        for key in [
            "provider_cross_chat_route_snapshot",
            "secure_peer_route_snapshots",
            "_history_sync_checkpoint",
            "notification_request_id",
            "notification_request_digest",
        ] {
            assert!(result.get(key).is_none(), "{key}");
        }
        let emergency = project(json!({"type":"emergency_alert_created","emergency_request_id":"private","emergency_request_digest":"private"}), "chat", false, &mut context).unwrap().unwrap();
        assert!(emergency.get("emergency_request_id").is_none());
        assert!(emergency.get("emergency_request_digest").is_none());
    }

    #[test]
    fn bounds_string_output_from_the_tail() {
        let mut context = Fixture;
        let output = format!("{}END", "x".repeat(20_000));
        let result = project(
            json!({"type":"tool_finished","output":output}),
            "chat",
            false,
            &mut context,
        )
        .unwrap()
        .unwrap();
        let text = result["output"].as_str().unwrap();
        assert!(text.starts_with("[Earlier tool output truncated by AgentsServer]\n"));
        assert!(text.ends_with("END"));
        assert_eq!(text.chars().count(), 12_000);
    }

    #[test]
    fn catchup_pages_apply_egress_before_advancing() -> Result<(), std::io::Error> {
        use crate::{catchup, sequence::Sequence};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"seq\":1,\"type\":\"turn_started\",\"exchange_id\":\"private\",\"purpose\":\"cross_chat_handoff_delivery\"}\n",
                "{\"seq\":2,\"type\":\"agent_notification\",\"session_id\":\"chat\",\"notification_request_id\":\"private\"}\n",
                "{\"seq\":3,\"type\":\"raw_event\"}\n",
            ),
        )?;
        let mut context = Fixture;
        let first = catchup::read_page::<std::io::Error, _, _>(
            &path,
            &Sequence::zero(),
            &Sequence::positive("3".into()).unwrap(),
            None,
            1,
            |row| Ok(project(row, "chat", true, &mut context).unwrap()),
        )?;
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.events[0]["seq"], 2);
        assert!(first.events[0].get("notification_request_id").is_none());
        let second = catchup::read_page::<std::io::Error, _, _>(
            &path,
            &first.continuation.scanned,
            &Sequence::positive("3".into()).unwrap(),
            Some(&first.continuation),
            1,
            |row| Ok(project(row, "chat", true, &mut context).unwrap()),
        )?;
        assert!(second.events.is_empty());
        assert_eq!(second.continuation.scanned.as_str(), "3");
        assert!(second.exhausted);
        Ok(())
    }
}
