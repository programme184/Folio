//! Maintain the app-server tool names and structured output values. This is
//! presentation only; collaboration records do not grant subagent authority.
use agentsdock_sessions::scalar::{or_string, trim, truth};
use serde_json::{Value, json};
fn selected<'a>(values: &'a [&'a Value]) -> Value {
    values
        .iter()
        .find(|v| truth(v))
        .or_else(|| values.last())
        .map(|v| (*v).clone())
        .unwrap_or(Value::Null)
}
pub fn receivers(item: &Value) -> Vec<String> {
    let mut values = item["receiverThreadIds"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    values.extend(
        ["receiverThreadId", "newThreadId"]
            .into_iter()
            .filter(|key| truth(&item[*key]))
            .map(|key| item[key].clone()),
    );
    let mut ids = Vec::new();
    for value in values {
        let id = or_string(&value, "");
        let id = trim(&id);
        if !id.is_empty() && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}
pub fn describe(item: &Value) -> Option<Value> {
    let id = item["id"].as_str().filter(|id| !id.is_empty())?;
    let (name, input) = match item["type"].as_str()? {
        "commandExecution" => {
            let mut input = json!({"command":or_string(&item["command"], "")});
            if truth(&item["cwd"]) {
                input["workdir"] = item["cwd"].clone();
            }
            ("Bash".into(), input)
        }
        "fileChange" => (
            "apply_patch".into(),
            json!({"changes":selected(&[&item["changes"],&json!([])])}),
        ),
        "mcpToolCall" => (
            format!(
                "{}/{}",
                or_string(&item["server"], "mcp"),
                or_string(&item["tool"], "tool")
            ),
            selected(&[&item["arguments"], &json!({})]),
        ),
        "dynamicToolCall" => (
            format!(
                "{}/{}",
                or_string(&item["namespace"], "dynamic"),
                or_string(&item["tool"], "tool")
            ),
            selected(&[&item["arguments"], &json!({})]),
        ),
        "collabAgentToolCall" | "collabToolCall" => {
            let operation = or_string(&item["tool"], "collaboration");
            let normalized: String = operation
                .to_lowercase()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect();
            let ids = receivers(item);
            if normalized == "spawnagent" {
                (
                    "spawn_agent".into(),
                    json!({"task_name":ids.first().map(String::as_str).unwrap_or("Codex subagent"),
                "message":or_string(&item["prompt"],""),"model":item["model"],"reasoning_effort":item["reasoningEffort"]}),
                )
            } else {
                (
                    format!("Collaboration/{operation}"),
                    json!({"operation":operation,"receiver_thread_ids":ids}),
                )
            }
        }
        "webSearch" => (
            "WebSearch".into(),
            json!({"query":selected(&[&item["query"],&json!("")])}),
        ),
        "imageView" => (
            "ViewImage".into(),
            json!({"path":selected(&[&item["path"],&json!("")])}),
        ),
        "imageGeneration" => ("ImageGeneration".into(), json!({})),
        _ => return None,
    };
    Some(json!({"id":id,"name":name,"input":input}))
}
pub(super) fn is_tool(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some(
            "commandExecution"
                | "fileChange"
                | "mcpToolCall"
                | "dynamicToolCall"
                | "collabAgentToolCall"
                | "collabToolCall"
                | "webSearch"
                | "imageView"
                | "imageGeneration"
        )
    )
}
pub fn result(item: &Value, delta: &str) -> Value {
    let status = or_string(&item["status"], "").to_lowercase();
    let mut is_error =
        ["failed", "declined", "cancelled", "canceled", "errored"].contains(&status.as_str());
    let delta = json!(delta);
    let output = match item["type"].as_str().unwrap_or("") {
        "commandExecution" => selected(&[&item["aggregatedOutput"], &delta]),
        "fileChange" => selected(&[&item["changes"], &delta]),
        "mcpToolCall" | "dynamicToolCall" => {
            is_error |= truth(&item["error"]) || item["success"] == false;
            selected(&[
                &item["result"],
                &item["contentItems"],
                &item["error"],
                &delta,
            ])
        }
        "collabAgentToolCall" | "collabToolCall" => selected(&[
            &item["agentsStates"],
            &item["agentStatus"],
            &json!(status),
            &delta,
        ]),
        "webSearch" => selected(&[&item["action"], &item["query"], &delta]),
        "imageView" => selected(&[&item["path"], &delta]),
        "imageGeneration" => selected(&[&item["result"], &item["savedPath"], &delta]),
        _ => delta,
    };
    let code = if item["type"] == "commandExecution" {
        match &item["exitCode"] {
            Value::Bool(value) => json!(i32::from(*value)),
            Value::Number(n) if n.is_i64() || n.is_u64() => item["exitCode"].clone(),
            _ => Value::Null,
        }
    } else {
        Value::Null
    };
    json!({"output":output,"exit_code":code,"is_error":is_error})
}
