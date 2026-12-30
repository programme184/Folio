use serde_json::Value;
use std::collections::HashSet;
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}
fn compact(s: &str, n: usize) -> String {
    let mut breaks = 0;
    let mut chars = s.trim().chars().filter(|c| {
        if *c == '\n' {
            breaks += 1
        } else {
            breaks = 0
        }
        breaks <= 2
    });
    let out: String = chars.by_ref().take(n).collect();
    if chars.next().is_some() {
        format!("{}\n[trimmed]", out.trim_end())
    } else {
        out
    }
}
pub(super) fn internal(e: &Value) -> bool {
    matches!(
        text(&e["purpose"]),
        "chat_mailbox_wake"
            | "server_update_continuation"
            | "handoff_digest"
            | "handoff_digest_delivery"
            | "cross_chat_handoff_delivery"
            | "secure_peer_handoff_delivery"
    )
}
fn steer(e: &Value) -> bool {
    e["type"] == "turn_steered"
        && e["native_steer"] == true
        && e["provider_user_authored"] == true
        && e["native_goal_steer"] == true
        && e["backend"] == "codex"
        && e["purpose"] == "codex_goal_resume"
}
pub(super) fn build(row: &Value, thread: &str, reason: &str, events: &[Value]) -> String {
    let mut out = format!(
        "[AgentsDock memory fork]\nThis is a fresh provider thread seeded from a compact memory dump because the original provider-level fork was unavailable.\nUse this memory as background context. Do not treat it as a new user request.\n\nParent AgentsDock session: {}\nParent title: {}\nBackend: codex\nWorking directory: {}\nOriginal provider session/thread: {thread}\nFork fallback reason: {}\n\nRecent rough conversation:",
        text(&row["id"]),
        row["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .unwrap_or("Untitled"),
        text(&row["cwd"]),
        compact(reason, 800)
    );
    let hidden: HashSet<_> = events
        .iter()
        .filter(|e| internal(e))
        .filter_map(|e| e["run_id"].as_str())
        .filter(|r| !r.is_empty())
        .collect();
    let recent: Vec<_> = events
        .iter()
        .rev()
        .filter(|e| {
            !internal(e)
                && !hidden.contains(text(&e["run_id"]))
                && (matches!(
                    text(&e["type"]),
                    "turn_started" | "assistant_text" | "turn_finished" | "artifact_created"
                ) || steer(e)
                    || e["type"] == "reasoning_summary" && e["phase"] == "commentary")
        })
        .take(160)
        .collect();
    let answers: HashSet<_> = recent
        .iter()
        .filter(|e| e["type"] == "assistant_text" && !text(&e["text"]).is_empty())
        .map(|e| text(&e["run_id"]))
        .collect();
    for e in recent.into_iter().rev() {
        let (role, body, limit) = match text(&e["type"]) {
            "turn_started" | "turn_steered" => ("User", text(&e["prompt"]), 1800),
            "assistant_text" => ("Assistant", text(&e["text"]), 1800),
            "turn_finished" if !answers.contains(text(&e["run_id"])) => {
                ("Assistant", text(&e["result_text"]), 1800)
            }
            "reasoning_summary" => ("Assistant commentary", text(&e["text"]), 900),
            "artifact_created" => {
                let a = &e["artifact"];
                let title = ["title", "filename", "id"]
                    .iter()
                    .map(|k| text(&a[*k]))
                    .find(|s| !s.is_empty())
                    .unwrap_or("artifact");
                out.push_str(&format!("\n\nArtifact: {title}"));
                if let Some(kind) = a["content_type"].as_str() {
                    out.push_str(&format!(" ({kind})"))
                }
                if !text(&a["text"]).is_empty() {
                    out.push('\n');
                    out.push_str(&compact(text(&a["text"]), 600))
                }
                continue;
            }
            _ => continue,
        };
        if !body.is_empty() {
            out.push_str(&format!("\n\n{role}:\n{}", compact(body, limit)))
        }
    }
    const TRIM: &str = "[AgentsDock memory fork]\n[Older memory trimmed]\n";
    let count = out.chars().count();
    if count > 24000 {
        return format!(
            "{TRIM}{}",
            out.chars()
                .skip(count + TRIM.len() - 24000)
                .collect::<String>()
                .trim_start()
        );
    }
    out
}
#[test]
fn excludes_private_and_internal_content_and_deduplicates_answers() {
    use serde_json::json;
    let mut events = vec![
        json!({"type":"turn_started","prompt":"hello"}),
        json!({"type":"assistant_text","run_id":"a","text":"answer"}),
        json!({"type":"turn_finished","run_id":"a","result_text":"answer"}),
        json!({"type":"reasoning_text","text":"hidden"}),
        json!({"type":"turn_started","purpose":"handoff_digest","run_id":"b","prompt":"hidden"}),
        json!({"type":"assistant_text","run_id":"b","text":"hidden"}),
    ];
    events.extend((0..200).map(|_| json!({"type":"tool_finished","output":"hidden"})));
    let result = build(&json!({}), "native", "test", &events);
    assert!(result.contains("hello") && !result.contains("hidden"));
    assert_eq!(result.matches("answer").count(), 1);
    let events = vec![json!({"type":"turn_started","prompt":"界".repeat(2000)}); 180];
    let result = build(&json!({}), "native", "test", &events);
    assert!(result.contains("[Older memory trimmed]") && result.chars().count() <= 24000);
}
