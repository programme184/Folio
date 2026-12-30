//! REST paging for proven application journals. Provider events require their
//! own source facts and semantic grouping before they can use this endpoint.
use super::session_facts;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct Page {
    after: i128,
    before: Option<i128>,
    limit: usize,
    tail: bool,
    visible_delta: bool,
    compact: bool,
    semantic: bool,
}

impl Page {
    pub fn parse(query: &str) -> Result<Self, (StatusCode, Value)> {
        let fields: HashMap<_, _> = form_urlencoded::parse(query.as_bytes()).collect();
        let field = |name: &str| fields.get(name).map(|value| value.as_ref());
        let invalid = |name: &str, kind: &str, msg: &str| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"detail":[{"type":kind,"loc":["query",name],"msg":msg,"input":field(name)}]}),
            )
        };
        let number = |name| {
            field(name)
                .map(|value| {
                    value.trim().parse::<i128>().map_err(|_| {
                        invalid(
                            name,
                            "int_parsing",
                            "Input should be a valid integer, unable to parse string as an integer",
                        )
                    })
                })
                .transpose()
        };
        let flag = |name, default| match field(name).map(str::to_ascii_lowercase).as_deref() {
            None => Ok(default),
            Some("true" | "1" | "t" | "yes" | "y" | "on") => Ok(true),
            Some("false" | "0" | "f" | "no" | "n" | "off") => Ok(false),
            _ => Err(invalid(
                name,
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
            )),
        };
        let after = number("after")?.unwrap_or(0);
        let before = number("before")?;
        let semantic_before = number("semantic_before")?;
        let limit = match number("limit")?.unwrap_or(100) {
            0 => 500,
            value => value.clamp(1, 1000) as usize,
        };
        let tail = flag("tail", true)? && after <= 0;
        let visible = flag("visible", false)?;
        let compact = flag("compact", false)?;
        let semantic = match field("page_mode")
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "" => false,
            "semantic" => true,
            _ => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    json!({"detail":"page_mode must be semantic"}),
                ));
            }
        };
        Ok(Self {
            after,
            before: if semantic {
                semantic_before.or(before)
            } else {
                before
            },
            limit,
            tail,
            visible_delta: !semantic && (visible || compact) && after > 0 && before.is_none(),
            compact: !semantic && compact,
            semantic,
        })
    }

    pub fn project(&self, session: Value, journal: &[Value]) -> Option<Value> {
        if journal.iter().any(|v| v["type"] == "history_imported") {
            let projected = journal
                .iter()
                .map(session_facts::public_event)
                .collect::<Option<Vec<_>>>()?;
            return self.project_native(session, &projected);
        }
        // Store::read has already verified that these are contiguous creation
        // and backend-change events. Each is a separate semantic landmark;
        // both are omitted from the compact timeline.
        let latest = journal
            .last()
            .and_then(|event| event["seq"].as_u64())
            .unwrap_or(0);
        let eligible: Vec<_> = journal
            .iter()
            .filter(|event| {
                let seq = i128::from(event["seq"].as_u64().unwrap_or(0));
                !self.compact && seq > self.after && self.before.is_none_or(|before| seq < before)
            })
            .collect();
        let omitted = eligible.len().saturating_sub(self.limit);
        let start = if self.tail || self.visible_delta {
            omitted
        } else {
            0
        };
        let events = eligible
            .iter()
            .skip(start)
            .take(self.limit)
            .map(|event| session_facts::public_event(event))
            .collect::<Option<Vec<_>>>()?;
        let omitted_before = if self.tail { omitted } else { 0 };
        let omitted_after = if self.tail { 0 } else { omitted };
        let count = if self.semantic {
            journal.len()
        } else {
            eligible.len()
        };
        let mut body = json!({"session":session,"events":events,"queued_turns":[],
            "events_omitted_before":omitted_before,"events_omitted_after":omitted_after,
            "latest_seq":latest,"event_count":count});
        if self.semantic {
            body["semantic_item_count"] = json!(events.len());
            body["semantic_total"] = json!(count);
            body["semantic_omitted_before"] = json!(omitted_before);
            body["semantic_omitted_after"] = json!(omitted_after);
            body["next_semantic_before"] = if omitted_before > 0 {
                events[0]["seq"].clone()
            } else {
                Value::Null
            };
        }
        Some(body)
    }

    /// Native turns are a single timeline item anchored at turn_started.
    /// Keep a turn together when paging away from it.
    pub fn project_native(&self, session: Value, journal: &[Value]) -> Option<Value> {
        let latest = journal.last()?.get("seq")?.as_u64()?;
        let journal: Vec<_> = journal
            .iter()
            .filter(|event| {
                event["type"] != "_event_sequence_checkpoint"
                    && (!self.semantic || !super::turn_queue::event_type(event))
            })
            .collect();
        let mut spans: Vec<&[&Value]> = Vec::new();
        let mut at = 0;
        while at < journal.len() {
            let start = at;
            let event = &journal[at];
            at += 1;
            if self.semantic && event["type"] == "turn_started" {
                while at < journal.len()
                    && journal[at]["type"] != "turn_started"
                    && journal[at]["run_id"] == event["run_id"]
                {
                    at += 1;
                }
            }
            if !self.compact
                || !matches!(
                    event["type"].as_str(),
                    Some(
                        "session_created"
                            | "backend_changed"
                            | "reasoning_summary"
                            | "reasoning_text"
                            | "tool_started"
                            | "tool_finished"
                    )
                )
            {
                spans.push(&journal[start..at]);
            }
        }
        let eligible: Vec<_> = spans
            .iter()
            .filter(|span| {
                let anchor = i128::from(span[0]["seq"].as_u64().unwrap_or(0));
                anchor > self.after && self.before.is_none_or(|before| anchor < before)
            })
            .collect();
        let omitted = eligible.len().saturating_sub(self.limit);
        let start = if self.tail || self.visible_delta {
            omitted
        } else {
            0
        };
        let selected = &eligible[start..(start + self.limit).min(eligible.len())];
        // A semantic page is counted by turns but still has an event cap.
        // Do not return a silently truncated turn.
        if selected.iter().map(|span| span.len()).sum::<usize>() > 1000 {
            return None;
        }
        let events: Vec<_> = selected
            .iter()
            .flat_map(|span| span.iter().copied())
            .collect();
        let before = if self.tail { omitted } else { 0 };
        let after = if self.tail { 0 } else { omitted };
        let count = if self.semantic {
            spans.len()
        } else {
            eligible.len()
        };
        let mut body = json!({"session":session,"events":events,"queued_turns":[],
            "events_omitted_before":before,"events_omitted_after":after,"latest_seq":latest,"event_count":count});
        if self.semantic {
            body["semantic_item_count"] = json!(selected.len());
            body["semantic_total"] = json!(count);
            body["semantic_omitted_before"] = json!(before);
            body["semantic_omitted_after"] = json!(after);
            body["next_semantic_before"] = if before > 0 {
                selected[0][0]["seq"].clone()
            } else {
                Value::Null
            };
        }
        Some(body)
    }
}
