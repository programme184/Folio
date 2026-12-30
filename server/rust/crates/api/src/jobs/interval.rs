use super::*;
use chrono::{DateTime, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;

pub(super) fn now() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.
}
pub(super) fn iso(value: f64) -> Result<String> {
    DateTime::from_timestamp(value.floor() as i64, 0)
        .map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true))
        .ok_or_else(|| error(400, "Invalid job time"))
}
fn timestamp(value: &str, tz: Tz) -> Result<f64> {
    let s = value.trim();
    let stamp = DateTime::parse_from_rfc3339(s)
        .map(|v| v.timestamp_millis())
        .ok()
        .or_else(|| {
            let local = s.replace(' ', "T").parse::<NaiveDateTime>().ok()?;
            tz.from_local_datetime(&local)
                .single()
                .map(|t| t.timestamp_millis())
        })
        .ok_or_else(|| error(400, "Expected an unambiguous ISO job time"))?;
    Ok(stamp as f64 / 1000.)
}
pub(super) fn edit(job: &mut Value, body: &Value, create: bool) -> Result<()> {
    let fields = body
        .as_object()
        .ok_or_else(|| error(422, "Expected a job"))?;
    for key in ["chat_references", "team_references"] {
        if let Some(v) = fields.get(key)
            && !v.as_array().is_some_and(Vec::is_empty)
        {
            return Err(error(409, "Job references require a connected route"));
        }
    }
    let changed = calendar::update(job, body)?;
    let calendar = matches!(job["schedule_kind"].as_str(), Some("cron" | "rrule"));
    if (!body["context_mode"].is_null() && body["context_mode"] != "chat")
        || (!body["backend"].is_null() && body["backend"] != "codex")
    {
        return Err(error(409, "This job requires the parent Codex chat"));
    }
    for key in [
        "title",
        "prompt",
        "interval_seconds",
        "timezone",
        "loop",
        "max_runs",
        "enabled",
        "backend",
    ] {
        if let Some(value) = fields.get(key) {
            job[key] = value.clone()
        }
    }
    for (key, max) in [("title", 200), ("prompt", 24000)] {
        if !job[key]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= max)
        {
            return Err(error(422, "Invalid job title or prompt"));
        }
    }
    if !job["enabled"].is_boolean() || !job["loop"].is_boolean() {
        return Err(error(422, "Invalid job flag"));
    }
    if job["timezone"].is_null() {
        job["timezone"] = json!("UTC")
    }
    let tz = job["timezone"]
        .as_str()
        .and_then(|v| v.parse::<Tz>().ok())
        .ok_or_else(|| error(400, "Invalid job timezone"))?;
    let interval = job["interval_seconds"].as_u64();
    if !job["interval_seconds"].is_null() && !interval.is_some_and(|i| (1..=316224000).contains(&i))
    {
        return Err(error(400, "Invalid job interval"));
    }
    if !job["max_runs"].is_null() && !job["max_runs"].is_i64() {
        return Err(error(422, "Invalid job run count"));
    }
    job["max_runs"] = if calendar {
        job["loop"] = json!(true);
        json!(job["max_runs"].as_i64().map(|n| n.max(1)))
    } else if job["loop"] == true {
        Value::Null
    } else {
        json!(job["max_runs"].as_i64().unwrap_or(1).max(1))
    };
    let key = if create {
        "first_run_at"
    } else {
        "next_run_at"
    };
    let exact = if body[key].is_null() {
        None
    } else {
        Some(timestamp(
            body[key]
                .as_str()
                .ok_or_else(|| error(422, "Invalid timestamp"))?,
            tz,
        )?)
    };
    let now = now();
    if create
        || changed
        || fields.contains_key("timezone")
        || fields.contains_key(key)
        || fields.contains_key("interval_seconds")
        || fields.contains_key("enabled")
    {
        let mut next = exact.or_else(|| interval.map(|i| now + i as f64));
        if create || exact.is_some() || changed {
            job["schedule_start_at"] = json!(next.unwrap_or(if job["schedule_kind"] == "rrule" {
                now.ceil()
            } else {
                now
            }))
        }
        if calendar {
            let computed = calendar::next(job, now)?;
            next = exact.or(computed);
            if next.is_none() {
                job["enabled"] = json!(false)
            }
        }
        job["next_run_at"] = if job["enabled"] == true {
            json!(next)
        } else {
            Value::Null
        };
        job["scheduled_run_at"] = job["next_run_at"].clone();
    }
    Ok(())
}
pub(super) fn advance(job: &mut Value, manual: bool, at: f64, now: f64) -> Result<()> {
    let count = job["run_count"].as_u64().unwrap_or(0).saturating_add(1);
    job["run_count"] = json!(count);
    job["last_run_at"] = json!(iso(now)?);
    if manual {
        job["last_manual_run_at"] = job["last_run_at"].clone();
        job["manual_run_pending"] = json!(false);
        job.as_object_mut()
            .unwrap()
            .remove("manual_run_requested_at");
    } else {
        job["last_scheduled_run_at"] = json!(at)
    }
    let interval = job["interval_seconds"].as_u64().filter(|v| *v > 0);
    if job["enabled"] != true
        || job["max_runs"].as_u64().is_some_and(|m| count >= m)
        || (interval.is_none() && job["schedule_kind"] == "interval")
    {
        job["enabled"] = json!(false);
        job["next_run_at"] = Value::Null;
    } else if !manual || !job["next_run_at"].as_f64().is_some_and(|v| v > now) {
        if matches!(job["schedule_kind"].as_str(), Some("cron" | "rrule")) {
            let next = calendar::next(job, now.max(at))?;
            job["enabled"] = json!(next.is_some());
            job["next_run_at"] = json!(next);
            job["scheduled_run_at"] = json!(next);
            return Ok(());
        }
        let step = interval.ok_or_else(|| error(400, "Missing job interval"))? as f64;
        let start = job["schedule_start_at"].as_f64().unwrap_or(at);
        let steps = ((now.max(at) - start) / step).floor() + 1.;
        job["next_run_at"] = json!(start + steps.max(0.) * step);
    }
    job["scheduled_run_at"] = job["next_run_at"].clone();
    Ok(())
}

#[test]
fn additive_manual_and_skipped_intervals() {
    let mut job =
        json!({"enabled":true,"loop":true,"title":"job","prompt":"run","interval_seconds":60});
    edit(
        &mut job,
        &json!({"timezone":"Asia/Shanghai","first_run_at":"1970-01-01T08:01:00"}),
        true,
    )
    .unwrap();
    assert_eq!(job["next_run_at"], 60.);
    advance(&mut job, true, 10., 11.).unwrap();
    assert_eq!(job["scheduled_run_at"], 60.);
    advance(&mut job, false, 60., 181.).unwrap();
    assert_eq!(job["next_run_at"], 240.);
    assert_eq!(job["run_count"], 2);
}
