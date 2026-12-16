//! Full-scan event page counts for session-detail REST responses.
//! The caller supplies the same egress projection used by WebSocket replay.
use crate::{
    egress::{self, Context, TimelineMode},
    sequence::Sequence,
};
use serde_json::Value;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

pub struct Options<'a> {
    pub after: &'a Sequence,
    pub before: Option<&'a Sequence>,
    pub limit: usize,
    pub tail: bool,
}

pub struct Page<T = Value> {
    pub events: Vec<T>,
    pub latest_seq: Sequence,
    pub event_count: usize,
    pub omitted_before: usize,
    pub omitted_after: usize,
}

impl<T> Page<T> {
    fn empty() -> Self {
        Self {
            events: Vec::new(),
            latest_seq: Sequence::zero(),
            event_count: 0,
            omitted_before: 0,
            omitted_after: 0,
        }
    }
}

/// Count every eligible client event even after filling the head page. This
/// preserves the legacy `event_count` and omitted counts. The projection must
/// fail rather than return `None` when a row cannot be safely rendered.
pub fn read_projected_page<E, F, T>(
    path: &Path,
    options: Options<'_>,
    mut project: F,
) -> Result<Page<T>, E>
where
    E: From<io::Error>,
    F: FnMut(Value) -> Result<Option<T>, E>,
{
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Page::empty()),
        Err(error) => return Err(error.into()),
    };
    let limit = options.limit.max(1);
    let mut page = Page::empty();
    let mut tail = VecDeque::with_capacity(if options.tail { limit.min(1024) } else { 0 });
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).map_err(E::from)? == 0 {
            break;
        }
        let Ok(event) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(seq) = event
            .get("seq")
            .and_then(Value::as_number)
            .and_then(|number| Sequence::positive(number.to_string()))
        else {
            continue;
        };
        page.latest_seq = seq.clone();
        if &seq <= options.after || options.before.is_some_and(|before| &seq >= before) {
            continue;
        }
        let Some(event) = project(event)? else {
            continue;
        };
        page.event_count += 1;
        if options.tail {
            if tail.len() == limit {
                tail.pop_front();
            }
            tail.push_back(event);
        } else if page.events.len() < limit {
            page.events.push(event);
        }
    }
    if options.tail {
        page.events = tail.into();
    }
    if options.tail {
        page.omitted_before = page.event_count.saturating_sub(page.events.len());
    } else {
        page.omitted_after = page.event_count.saturating_sub(page.events.len());
    }
    Ok(page)
}

/// Public REST page entry point. Routing code cannot accidentally omit file
/// ownership checks or the shared client-safe projection.
pub fn read_client_page<C: Context>(
    path: &Path,
    options: Options<'_>,
    session_id: &str,
    mode: TimelineMode,
    context: &mut C,
) -> Result<Page, C::Error>
where
    C::Error: From<io::Error>,
{
    read_projected_page(path, options, |event| {
        egress::project_mode(event, session_id, mode, context)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    struct Fixture;
    impl Context for Fixture {
        type Error = io::Error;
        fn provider_history(&mut self, event: Value, _: &str) -> Result<Value, Self::Error> {
            Ok(event)
        }
        fn output_text(&mut self, _: &Value) -> Result<String, Self::Error> {
            Ok(String::new())
        }
        fn fork_internal_run(&mut self, _: &str) -> Result<bool, Self::Error> {
            Ok(false)
        }
        fn output_limit(&self) -> usize {
            12_000
        }
    }

    fn seq(value: &str) -> Sequence {
        if value == "0" {
            Sequence::zero()
        } else {
            Sequence::positive(value.into()).unwrap()
        }
    }
    fn read(path: &Path, after: &str, before: Option<&str>, limit: usize, tail: bool) -> Page {
        read_projected_page::<io::Error, _, _>(
            path,
            Options {
                after: &seq(after),
                before: before.map(seq).as_ref(),
                limit,
                tail,
            },
            |event| Ok((event["type"] != "internal").then_some(event)),
        )
        .unwrap()
    }

    #[test]
    fn head_tail_bounds_and_counts_match_rest_contract() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"seq\":1,\"type\":\"public\"}\n",
                "{\"seq\":2,\"type\":\"internal\"}\n",
                "{\"seq\":3,\"type\":\"public\"}\n",
                "{\"seq\":4,\"type\":\"public\"}\n",
                "{\"seq\":5,\"type\":\"public\"}\n",
            ),
        )?;
        let head = read(&path, "0", None, 2, false);
        assert_eq!(
            head.events
                .iter()
                .map(|e| e["seq"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(
            (
                head.latest_seq.as_str(),
                head.event_count,
                head.omitted_before,
                head.omitted_after
            ),
            ("5", 4, 0, 2)
        );
        let tail = read(&path, "0", None, 2, true);
        assert_eq!(
            tail.events
                .iter()
                .map(|e| e["seq"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [4, 5]
        );
        assert_eq!(
            (tail.event_count, tail.omitted_before, tail.omitted_after),
            (4, 2, 0)
        );
        let middle = read(&path, "1", Some("5"), 10, false);
        assert_eq!(
            middle
                .events
                .iter()
                .map(|e| e["seq"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [3, 4]
        );
        assert_eq!(middle.latest_seq.as_str(), "5");
        Ok(())
    }

    #[test]
    fn missing_or_malformed_records_do_not_invent_counts() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        assert_eq!(read(&path, "0", None, 1, false).event_count, 0);
        std::fs::write(
            &path,
            b"invalid\n{\"seq\":0}\n{\"seq\":4,\"type\":\"public\"}\n",
        )?;
        let page = read(&path, "4", None, 1, false);
        assert!(page.events.is_empty());
        assert_eq!(page.latest_seq.as_str(), "4");
        assert_eq!(page.event_count, 0);
        Ok(())
    }

    #[test]
    fn decimal_latest_seq_is_not_narrowed() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        let huge = format!("1{}", "0".repeat(100));
        std::fs::write(&path, format!("{{\"seq\":{huge},\"type\":\"public\"}}\n"))?;
        let page = read(&path, "0", None, 10, false);
        assert_eq!(page.latest_seq.as_str(), huge);
        assert_eq!(page.event_count, 1);
        Ok(())
    }

    #[test]
    fn public_page_composes_filter_and_redaction() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"seq\":1,\"type\":\"turn_started\",\"exchange_id\":\"x\",\"purpose\":\"cross_chat_handoff_delivery\"}\n",
                "{\"seq\":2,\"type\":\"agent_notification\",\"notification_request_id\":\"private\"}\n",
                "{\"seq\":3,\"type\":\"reasoning_summary\"}\n",
            ),
        )?;
        let mut context = Fixture;
        let page = read_client_page(
            &path,
            Options {
                after: &Sequence::zero(),
                before: None,
                limit: 10,
                tail: false,
            },
            "chat",
            TimelineMode::Compact,
            &mut context,
        )?;
        assert_eq!(page.latest_seq.as_str(), "3");
        assert_eq!(page.event_count, 1);
        assert_eq!(page.events[0]["seq"], 2);
        assert!(page.events[0].get("notification_request_id").is_none());
        Ok(())
    }
}
