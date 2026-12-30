use super::*;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::parser::{CronParser, Seconds};
use rrule::RRuleSet;

pub(super) fn update(job: &mut Value, body: &Value) -> Result<bool> {
    let mut kind = body["schedule_kind"].as_str().map(str::trim);
    let mut modified = kind.is_some();
    for (name, key) in [
        ("interval", "interval_seconds"),
        ("cron", "cron_expression"),
        ("rrule", "rrule"),
    ] {
        if body[key].is_null() || body[key] == "" {
            continue;
        }
        modified = true;
        if kind.is_some_and(|v| v != name) {
            return Err(error(400, "Conflicting job schedules"));
        }
        kind = Some(name);
    }
    if let Some(kind) = kind {
        if !matches!(kind, "interval" | "cron" | "rrule") {
            return Err(error(400, "Invalid job schedule kind"));
        }
        job["schedule_kind"] = json!(kind);
        if kind != "interval" {
            job["interval_seconds"] = Value::Null
        }
        for (name, key) in [("cron", "cron_expression"), ("rrule", "rrule")] {
            if kind != name {
                job[key] = Value::Null;
                continue;
            }
            let expression = body
                .get(key)
                .unwrap_or(&job[key])
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty() && v.len() <= 1024 && !v.contains(['\r', '\n']))
                .ok_or_else(invalid)?;
            job[key] = if name == "rrule" {
                let upper = expression.to_ascii_uppercase();
                json!(upper.strip_prefix("RRULE:").unwrap_or(&upper))
            } else {
                json!(expression)
            }
        }
    }
    Ok(modified)
}
fn invalid() -> agentsdock_sessions::registry::Error {
    error(400, "Invalid calendar schedule")
}
fn date(at: f64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp(at.floor() as i64, 0).ok_or_else(invalid)
}
pub(super) fn next(job: &Value, after: f64) -> Result<Option<f64>> {
    let zone = job["timezone"]
        .as_str()
        .and_then(|v| v.parse::<Tz>().ok())
        .ok_or_else(invalid)?;
    let anchor = job["schedule_start_at"].as_f64().ok_or_else(invalid)?;
    if job["schedule_kind"] == "cron" {
        let cron = CronParser::builder()
            .seconds(Seconds::Optional)
            .build()
            .parse(job["cron_expression"].as_str().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let base = date(after.max(anchor))?.with_timezone(&zone);
        return cron
            .find_next_occurrence(&base, false)
            .map(|d| Some(d.timestamp() as f64))
            .map_err(|_| invalid());
    }
    let rule = job["rrule"].as_str().ok_or_else(invalid)?;
    let mut keys = std::collections::HashSet::new();
    for item in rule.split(';') {
        let (key, value) = item.split_once('=').ok_or_else(invalid)?;
        if !keys.insert(key)
            || value.is_empty()
            || matches!(key, "INTERVAL" | "COUNT") && value.parse::<u32>().unwrap_or(0) == 0
        {
            return Err(invalid());
        }
    }
    if !keys.contains("FREQ") || keys.contains("COUNT") && keys.contains("UNTIL") {
        return Err(invalid());
    }
    let start = date(anchor)?
        .with_timezone(&zone)
        .format("%Y%m%dT%H%M%S")
        .to_string();
    let recurrence = format!("DTSTART;TZID={zone}:{start}\nRRULE:{rule}")
        .parse::<RRuleSet>()
        .map_err(|_| invalid())?;
    let lower = date(after + 1.)?.with_timezone(&rrule::Tz::Tz(zone));
    let result = recurrence.after(lower).all(1);
    if result.limited && result.dates.is_empty() {
        return Err(error(
            400,
            "Recurrence exceeded the calendar evaluation limit",
        ));
    }
    Ok(result.dates.first().map(|d| d.timestamp() as f64))
}

#[test]
fn local_calendar_and_count() {
    let mut job = json!({"timezone":"Asia/Shanghai","schedule_start_at":1704067200.0});
    update(&mut job, &json!({"cron_expression":"0 9 * * *"})).unwrap();
    assert_eq!(next(&job, 1704067200.).unwrap(), Some(1704070800.));
    update(&mut job, &json!({"rrule":"RRULE:FREQ=DAILY;COUNT=2"})).unwrap();
    assert_eq!(next(&job, 1704067200.).unwrap(), Some(1704153600.));
    assert_eq!(next(&job, 1704153600.).unwrap(), None);
    assert!(
        update(
            &mut job,
            &json!({"rrule":"FREQ=DAILY","interval_seconds":20})
        )
        .is_err()
    );
}
