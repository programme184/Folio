//! Project Codex's own descendant listing. Tool labels in chat text are
//! neither a source of child identities nor evidence that a child is active.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_sessions::{provider_settings::restoration_parent, registry::Result};
use axum::{
    extract::{Path, RawQuery, State},
    response::Response,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};
pub const PUBLIC: &[&str] = &[
    "subagent_id",
    "subagent_tool_id",
    "subagent_name",
    "subagent_title",
    "subagent_nickname",
    "subagent_path",
    "subagent_kind",
    "subagent_status",
    "subagent_activity",
    "subagent_summary",
    "subagent_started_at",
    "subagent_provider_ref",
    "subagent_parent_thread_id",
    "subagent_root_thread_id",
    "subagent_log",
];
fn label(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().filter(|c| !c.is_control()).take(240).collect())
}
fn active(v: &Value) -> bool {
    matches!(v["subagent_status"].as_str(), Some("starting" | "running"))
}
fn project(thread: &Value, root: &str, previous: &Value) -> Option<Value> {
    let child = thread["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256 && *id != root)?;
    let src = &thread["source"];
    let spawn = [
        &src["subAgent"]["threadSpawn"],
        &src["subagent"]["thread_spawn"],
        &src["threadSpawn"],
    ]
    .into_iter()
    .find(|v| v.is_object())
    .unwrap_or(&Value::Null);
    let field = |key: &str, alias: &str| {
        [&thread[key], &thread[alias], &spawn[key], &spawn[alias]]
            .into_iter()
            .find_map(label)
    };
    let parent = field("parentThreadId", "parent_thread_id").unwrap_or_else(|| root.into());
    let status = match thread["turns"][0]["status"].as_str() {
        Some("inProgress") => "running",
        Some("interrupted") => "stopped",
        Some("failed") => "failed",
        Some("completed") => "completed",
        _ => match thread["status"]["type"].as_str() {
            Some("active") => "running",
            Some("systemError") => "failed",
            Some("notLoaded") if !active(previous) => {
                previous["subagent_status"].as_str().unwrap_or("completed")
            }
            _ => "completed",
        },
    };
    let nickname =
        field("agentNickname", "agent_nickname").or_else(|| label(&previous["subagent_nickname"]));
    let path = field("agentPath", "agent_path").or_else(|| label(&previous["subagent_path"]));
    let title = label(&thread["name"]).or_else(|| label(&previous["subagent_title"]));
    let name = label(&thread["preview"])
        .or_else(|| label(&previous["subagent_name"]))
        .or_else(|| nickname.clone())
        .unwrap_or_else(|| "Codex subagent".into());
    Some(
        json!({"type":"subagent_state","backend":"codex","subagent_kind":"collaborator",
        "subagent_id":child,"subagent_tool_id":child,"subagent_name":name,"subagent_title":title,
        "subagent_nickname":nickname,"subagent_path":path,"subagent_provider_ref":child,
        "subagent_parent_thread_id":parent,"subagent_root_thread_id":root,
        "subagent_status":status,"subagent_activity":format!("Subagent {status}"),
        "subagent_started_at":previous["subagent_started_at"],"subagent_log":previous["subagent_log"].as_array().cloned().unwrap_or_default()}),
    )
}
fn page(id: &str, root: &str, states: BTreeMap<String, Value>, limit: usize) -> Value {
    let mut connected = HashSet::from([root]);
    loop {
        let before = connected.len();
        for (key, v) in &states {
            if connected.contains(v["subagent_parent_thread_id"].as_str().unwrap_or("")) {
                connected.insert(key.as_str());
            }
        }
        if connected.len() == before {
            break;
        }
    }
    let running =
        |e: &Value| active(e) && connected.contains(e["subagent_id"].as_str().unwrap_or(""));
    let count = states.values().filter(|v| running(v)).count();
    let mut durable = states
        .values()
        .filter(|v| v["seq"].is_u64() && v["id"].is_string() && v["session_id"] == id)
        .collect::<Vec<_>>();
    let latest = durable
        .iter()
        .filter_map(|e| e["seq"].as_u64())
        .max()
        .unwrap_or(0);
    durable.sort_by_key(|e| (!running(e), std::cmp::Reverse(e["seq"].as_u64())));
    durable.truncate(limit);
    json!({"session_id":id,"subagents":durable,"count":states.len(),"active_count":count,"latest_seq":latest})
}
async fn snapshot(s: Arc<ServiceState>, id: String, limit: usize) -> Result<Value> {
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| error(503, "Native provider unavailable"))?
        .lifecycle(&id)
        .await?;
    let row = super::codex_controls::session(&s, &id).await?;
    let snap = super::native_turn_events::snapshot_under_gate(&s, &id, 0)
        .await
        .ok_or_else(|| error(409, "Native event history unavailable"))?;
    let root = restoration_parent(&row, "codex").unwrap_or_default();
    let mut states = BTreeMap::new();
    for v in snap
        .events
        .iter()
        .rev()
        .filter(|v| v["type"] == "subagent_state")
    {
        if let Some(k) = v["subagent_id"].as_str() {
            states.entry(k.to_owned()).or_insert_with(|| v.clone());
        }
        if states.len() >= 256 {
            break;
        }
    }
    if !root.is_empty()
        && row["archived"] != true
        && let Some(manager) = &s.codex_manager
        && let Ok(lease) = manager.acquire(&id, BorrowKind::Maintenance).await
        && let Ok(runtime) = lease.runtime()
        && let Ok(mut children) = runtime.list_descendant_threads(&root, 100).await
    {
        children.sort_by_key(|v| std::cmp::Reverse(v["updatedAt"].as_i64()));
        for child in children.iter().take(200) {
            let Some(key) = child["id"].as_str() else {
                continue;
            };
            let previous = states.get(key).unwrap_or(&Value::Null);
            let Some(mut event) = project(child, &root, previous) else {
                continue;
            };
            if previous.is_null() && !active(&event) {
                states.insert(key.to_string(), event);
                continue;
            }
            if !previous.is_null() && PUBLIC.iter().all(|k| event[*k] == previous[*k]) {
                continue;
            }
            let ts = super::session_creation::timestamp()?;
            event["ts"] = json!(ts);
            if event["subagent_started_at"].is_null() {
                event["subagent_started_at"] = json!(ts)
            }
            event["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
            let receipt = super::turn_queue::publish(&s, &id, event).await?;
            if let Some(v) = receipt.first() {
                states.insert(key.into(), v.clone());
            }
        }
    }
    Ok(page(&id, &root, states, limit))
}
pub async fn get(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(q): RawQuery,
) -> Response {
    let n = form_urlencoded::parse(q.as_deref().unwrap_or("").as_bytes())
        .find(|(k, _)| k == "limit")
        .map(|(_, v)| v.parse::<usize>())
        .transpose();
    match n {
        Ok(v) if (1..=256).contains(&v.unwrap_or(64)) => {
            response(snapshot(s, id, v.unwrap_or(64)).await)
        }
        _ => response(Err(error(422, "Invalid subagent limit"))),
    }
}
#[test]
fn count_only_connected_children_and_page_only_committed_events() {
    let mut states = BTreeMap::new();
    for (child, parent, seq) in [
        ("a", "root", 2),
        ("b", "a", 4),
        ("c", "foreign", 5),
        ("d", "root", 0),
    ] {
        let mut v = project(
            &json!({"id":child,"status":{"type":"active"},"parentThreadId":parent}),
            "root",
            &Value::Null,
        )
        .unwrap();
        if seq > 0 {
            v["id"] = json!(child);
            v["session_id"] = json!("s");
            v["seq"] = json!(seq)
        }
        states.insert(child.to_string(), v);
    }
    let result = page("s", "root", states, 1);
    assert_eq!(result["active_count"], 3);
    assert_eq!(result["latest_seq"], 5);
    assert_eq!(result["subagents"][0]["subagent_id"], "b");
}
