use super::*;
use crate::{native_turn_events, turn_admission, turn_queue};
use std::time::Duration;

fn due(job: &Value, now: f64) -> bool {
    job["_native_interval"] == 1
        && (job["manual_run_pending"] == true
            || job["enabled"] == true && job["next_run_at"].as_f64().is_some_and(|t| t <= now))
}
pub fn start(state: &Arc<ServiceState>) {
    if !state.native_desktop_preview || state.turn_receipts.is_none() {
        return;
    }
    let weak = Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(s) = weak.upgrade() else { break };
            if s.events.closed() {
                break;
            }
            let now = interval::now();
            let Ok(due) = with_jobs(&s, false, |m| {
                Ok(m.iter()
                    .filter(|(_, j)| due(j, now))
                    .map(|(k, _)| k.clone())
                    .collect::<Vec<_>>())
            }) else {
                continue;
            };
            for key in due {
                if s.events.closed() {
                    break;
                }
                let Ok(_gate) = s.control.barrier.try_read() else {
                    break;
                };
                if s.control.restarting() {
                    break;
                }
                let _ = attempt(s.clone(), key, false).await;
            }
        }
    });
}
pub(super) async fn attempt(s: Arc<ServiceState>, jid: String, manual: bool) -> Result<Value> {
    let sid = identity(&s, &jid, None)?;
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| unavailable(()))?
        .lifecycle(&sid)
        .await?;
    let snap = native_turn_events::snapshot_under_gate(&s, &sid, 0)
        .await
        .ok_or_else(|| error(409, "Job chat unavailable"))?;
    if snap.row["archived"] == true {
        return Err(error(409, "Unarchive this chat before running a job"));
    }
    let job = with_jobs(&s, manual, |m| {
        let job = m
            .get_mut(&jid)
            .filter(|j| j["_native_interval"] == 1 && j["session_id"] == sid)
            .ok_or_else(missing)?;
        if job["context_mode"] != "chat"
            || !matches!(
                job["schedule_kind"].as_str(),
                Some("interval" | "cron" | "rrule")
            )
            || ["chat_references", "team_references"]
                .iter()
                .any(|k| !job[*k].as_array().is_some_and(Vec::is_empty))
        {
            return Err(error(409, "Unsupported job configuration"));
        }
        if manual && job["manual_run_pending"] != true {
            job["manual_run_pending"] = json!(true);
            job["manual_run_requested_at"] = json!(timestamp()?);
            revise(job)?;
        }
        Ok(job.clone())
    })?;
    let now = interval::now();
    if !due(&job, now) {
        return Err(error(409, "Job schedule changed"));
    }
    let manual = job["manual_run_pending"] == true;
    let scheduled = if manual {
        now
    } else {
        job["scheduled_run_at"].as_f64().unwrap_or(now)
    };
    let revision = job["_revision"].as_str().ok_or_else(|| unavailable(()))?;
    let request_id = format!("job_run_{revision}");
    // turn_started is durable before provider dispatch. If the process died
    // before jobs.json advanced, count this admission without sending it again.
    let previous = snap.events.iter().find(|e| {
        e["type"] == "turn_started" && e["client_request_id"] == request_id && e["job_id"] == jid
    });
    let run = if let Some(event) = previous {
        event["run_id"].clone()
    } else {
        let q = turn_queue::fold(&snap.events)?;
        if q.busy || !q.pending.is_empty() || s.turn_control.is_active(&sid) {
            return Ok(
                json!({"ok":true,"job":public(&job)?,"job_id":jid,"manual_run_pending":manual,"queued":false,"deferred":true,"message":"Waiting for the chat to become idle"}),
            );
        }
        let request = json!({"prompt":job["prompt"],"client_request_id":request_id,"file_ids":[],"purpose":"scheduled_job",
            "job_id":jid,"job_title":job["title"],"job_scheduled_run_at":scheduled});
        let (_, result) =
            turn_admission::launch(s.clone(), &sid, &snap.row, &request, None).await?;
        result["run_id"].clone()
    };
    with_jobs(&s, true, |m| {
        let job = m
            .get_mut(&jid)
            .filter(|v| v["_revision"] == revision)
            .ok_or_else(|| error(409, "Job schedule changed"))?;
        interval::advance(job, manual, scheduled, interval::now())?;
        revise(job)?;
        Ok(
            json!({"ok":true,"job_id":jid,"run_id":run,"job":public(job)?,"queued":false,"deferred":false,"manual_run_pending":false}),
        )
    })
}
