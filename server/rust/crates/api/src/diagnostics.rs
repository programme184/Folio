use super::{
    ServiceState, native_turn_events,
    session_metadata::{error, response},
};
use agentsdock_sessions::registry::Result;
use axum::{
    extract::{Path, RawQuery, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) async fn trace(
    State(s): State<Arc<ServiceState>>,
    Path((id, run)): Path<(String, String)>,
    RawQuery(q): RawQuery,
) -> Response {
    response(
        async {
            if !s.sessions.snapshot().await?.records.contains_key(&id) {
                return Err(error(404, "session not found"));
            }
            let data = native_turn_events::snapshot(&s, &id, 0)
                .await
                .ok_or_else(|| error(503, "Native timeline unavailable"))?;
            page(&data.events, run.trim(), q.as_deref().unwrap_or(""))
        }
        .await,
    )
}
// Native turn IDs are unique. Only public, session-scoped events from the
// verified journal may enter a trace. The cursor includes non-trace events.
fn page(events: &[Value], run: &str, query: &str) -> Result<Value> {
    let mut anchor = None;
    let mut after = 0;
    let mut limit = 160;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let number = || {
            value
                .parse::<u64>()
                .map_err(|_| error(422, "Invalid trace cursor"))
        };
        match key.as_ref() {
            "anchor_seq" => anchor = Some(number()?),
            "after_seq" => after = number()?,
            "limit" => limit = number()?,
            _ => (),
        }
    }
    if anchor == Some(0) || !(1..=1000).contains(&limit) {
        return Err(error(422, "Invalid trace bounds"));
    }
    let mut first = None;
    let mut end = 0;
    let mut selected = vec![];
    let mut more = false;
    for event in events {
        if event["run_id"] != run {
            continue;
        }
        let seq = event["seq"]
            .as_u64()
            .ok_or_else(|| error(503, "Invalid trace sequence"))?;
        first.get_or_insert(seq);
        end = seq;
        if seq <= after
            || !matches!(
                event["type"].as_str(),
                Some(
                    "reasoning_summary"
                        | "reasoning_text"
                        | "tool_started"
                        | "tool_finished"
                        | "code_diff"
                        | "workspace_changes_observed"
                )
            )
        {
            continue;
        }
        if selected.len() == limit as usize {
            more = true
        } else {
            selected.push(event)
        }
    }
    if run.is_empty() || first.is_none_or(|start| anchor.is_some_and(|a| a < start || a > end)) {
        return Err(error(404, "run trace not found"));
    }
    let next = if more {
        selected.last().unwrap()["seq"].as_u64().unwrap()
    } else {
        end.max(after)
    };
    Ok(json!({"events":selected,"has_more":more,"next_after":next}))
}
#[test]
fn trace_pagination_is_scoped_and_advances_to_run_end() {
    let events = json!([
        {"seq":1,"run_id":"a","type":"turn_started"},
        {"seq":2,"run_id":"a","type":"reasoning_summary"},
        {"seq":3,"run_id":"b","type":"tool_finished"},
        {"seq":4,"run_id":"a","type":"tool_started"},
        {"seq":5,"run_id":"a","type":"turn_finished"}
    ]);
    let records = events.as_array().unwrap();
    let first = page(records, "a", "limit=1&anchor_seq=4").unwrap();
    assert_eq!(first["next_after"], 2);
    assert_eq!(first["has_more"], true);
    let last = page(records, "a", "after_seq=2").unwrap();
    assert_eq!(last["events"], json!([events[3]]));
    assert_eq!(last["next_after"], 5);
    assert_eq!(page(records, "a", "anchor_seq=6").unwrap_err().status, 404);
    assert_eq!(page(records, "a", "limit=0").unwrap_err().status, 422);
}
