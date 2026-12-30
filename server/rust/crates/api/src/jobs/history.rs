use super::*;
use std::collections::{HashMap, HashSet};

// Job groups are anchored at the first turn of each contiguous segment.
pub(crate) fn groups(events: &[Value]) -> HashMap<String, String> {
    let mut seen = HashSet::new();
    let mut active = None;
    let mut by_run = HashMap::new();
    let mut group = String::new();
    for e in events {
        if e["type"] != "turn_started" {
            continue;
        }
        let Some(job) = e["job_id"].as_str() else {
            active = None;
            continue;
        };
        if active != Some(job) {
            group = if seen.insert(job) {
                format!("job:{job}")
            } else {
                format!("job:{job}:segment:{}", e["seq"])
            };
            active = Some(job);
        }
        if let Some(run) = e["run_id"].as_str() {
            by_run.insert(run.to_owned(), group.clone());
        }
    }
    by_run
}
pub(super) async fn runs(
    State(s): State<Arc<ServiceState>>,
    Path((id, jid)): Path<(String, String)>,
    RawQuery(q): RawQuery,
) -> Response {
    response(
        async {
            if !s.sessions.snapshot().await?.records.contains_key(&id) {
                return Err(error(404, "session not found"));
            }
            let snap = crate::native_turn_events::snapshot(&s, &id, 0)
                .await
                .ok_or_else(|| error(503, "Job history unavailable"))?;
            page(&snap.events, &id, &jid, q.as_deref().unwrap_or(""))
        }
        .await,
    )
}
pub(super) fn page(events: &[Value], id: &str, jid: &str, q: &str) -> Result<Value> {
    let mut group = None;
    let mut limit = 20usize;
    let mut before = u64::MAX;
    for (key, v) in form_urlencoded::parse(q.as_bytes()) {
        let bad = || error(422, "Invalid job history cursor");
        match key.as_ref() {
            "timeline_group_id" if (1..=320).contains(&v.len()) => group = Some(v.into_owned()),
            "timeline_group_id" => return Err(bad()),
            "limit" => limit = v.parse().map_err(|_| bad())?,
            "before_seq" => before = v.parse().map_err(|_| bad())?,
            _ => (),
        }
    }
    if !(1..=100).contains(&limit) || before == 0 {
        return Err(error(422, "Invalid job history bounds"));
    }
    let groups = groups(events);
    let mut records = HashMap::<&str, Value>::new();
    for event in events {
        let Some(run) = event["run_id"].as_str() else {
            continue;
        };
        let Some(segment) = groups.get(run) else {
            continue;
        };
        if group.as_ref().is_some_and(|key| key != segment) {
            continue;
        }
        if event["type"] == "turn_started" && event["job_id"] == jid {
            records.insert(run,json!({"id":format!("job_run:run:{run}"),"session_id":id,"purpose":"scheduled_job",
                "run_id":run,"job_status_run_id":run,"job_id":jid,"job_title":event["job_title"],"job_scheduled_run_at":event["job_scheduled_run_at"]}));
        }
        let Some(row) = records.get_mut(run) else {
            continue;
        };
        row["seq"] = event["seq"].clone();
        if let Some(g) = &group {
            row["job_timeline_group_id"] = json!(g)
        }
        if event["type"] == "assistant_text" {
            row["text"] = event["text"].clone()
        }
        let status = match event["type"].as_str() {
            Some("turn_started") => "running",
            Some("error") => "failed",
            Some("turn_finished") if event["stopped"] == true => "stopped",
            Some("turn_finished")
                if event["exit_code"].as_i64().unwrap_or(0) != 0
                    || row["job_status"] == "failed" =>
            {
                "failed"
            }
            Some("turn_finished") => "completed",
            _ => continue,
        };
        for k in [
            "ts",
            "type",
            "result_text",
            "message",
            "exit_code",
            "stopped",
        ] {
            if let Some(v) = event.get(k) {
                row[k] = v.clone()
            }
        }
        for prefix in ["job_status", "job_run_status"] {
            row[prefix] = json!(status);
            row[format!("{prefix}_seq")] = event["seq"].clone();
            row[format!("{prefix}_type")] = event["type"].clone();
        }
        if status == "failed" {
            row["is_error"] = json!(true)
        }
    }
    if records.is_empty() {
        return Err(missing());
    }
    let total = records.len();
    let mut runs = records
        .into_values()
        .filter(|r| r["seq"].as_u64().is_some_and(|n| n < before))
        .collect::<Vec<_>>();
    runs.sort_by_key(|v| std::cmp::Reverse(v["seq"].as_u64()));
    let more = runs.len() > limit;
    runs.truncate(limit);
    let next = if more {
        runs.last().unwrap()["seq"].clone()
    } else {
        Value::Null
    };
    Ok(
        json!({"session_id":id,"job_id":jid,"timeline_group_id":group,"runs":runs,"total":total,"has_more":more,"next_before":next}),
    )
}
#[test]
fn separates_repeated_jobs_and_pages_on_final_sequence() {
    let events = json!([
        {"seq":1,"type":"turn_started","job_id":"a","run_id":"1"},
        {"seq":2,"type":"turn_finished","run_id":"1","result_text":"one"},
        {"seq":3,"type":"turn_started","run_id":"2"},
        {"seq":4,"type":"turn_started","job_id":"a","run_id":"3"},
        {"seq":5,"type":"turn_finished","run_id":"3","stopped":true}
    ]);
    let first = page(events.as_array().unwrap(), "chat", "a", "limit=1").unwrap();
    assert_eq!(first["runs"][0]["job_status"], "stopped");
    assert_eq!(first["next_before"], 5);
    let second = page(events.as_array().unwrap(), "chat", "a", "before_seq=5").unwrap();
    assert_eq!(second["runs"][0]["result_text"], "one");
    assert_eq!(
        page(
            events.as_array().unwrap(),
            "chat",
            "a",
            "timeline_group_id=job:a:segment:4"
        )
        .unwrap()["total"],
        1
    );
}
