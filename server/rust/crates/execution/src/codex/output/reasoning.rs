use super::*;
#[derive(Default)]
pub(super) struct Thoughts {
    items: BTreeMap<(String, String), Stream>,
    next: u64,
    pub bytes: usize,
}
pub(super) struct Stream {
    pub after: Value,
    parts: BTreeMap<u64, String>,
    order: u64,
    bytes: usize,
    characters: usize,
    visible: bool,
    timestamp: String,
}
impl Stream {
    pub fn text(&self) -> String {
        self.parts
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }
}
impl Thoughts {
    pub fn update(
        &mut self,
        id: &str,
        phase: &str,
        params: &Value,
        after: Value,
        timestamp: &str,
    ) -> Result<bool> {
        let key = if phase == "reasoning" {
            "contentIndex"
        } else {
            "summaryIndex"
        };
        let index = if params.get(key).is_none() {
            0
        } else if let Some(n) = params[key].as_u64().filter(|n| *n < 1024) {
            n
        } else {
            return Ok(false);
        };
        let delta = if params.get("delta").is_none() {
            ""
        } else if let Some(s) = params["delta"].as_str() {
            s
        } else {
            return Ok(false);
        };
        if !self.items.contains_key(&(id.into(), phase.into())) {
            if self.items.len() >= 4096 {
                return Err(error(503, "native reasoning owner capacity exceeded"));
            }
            self.next += 1;
            self.items.insert(
                (id.into(), phase.into()),
                Stream {
                    after,
                    parts: BTreeMap::new(),
                    order: self.next,
                    bytes: 0,
                    characters: 0,
                    visible: false,
                    timestamp: timestamp.into(),
                },
            );
        }
        let stream = self
            .items
            .get_mut(&(id.into(), phase.into()))
            .expect("inserted stream");
        if stream.bytes.saturating_add(delta.len()) > 8 * 1024 * 1024
            || self.bytes.saturating_add(delta.len()) > 64 * 1024 * 1024
        {
            return Err(error(503, "native reasoning capacity exceeded"));
        }
        stream.parts.entry(index).or_default().push_str(delta);
        stream.bytes += delta.len();
        self.bytes += delta.len();
        stream.characters += delta.chars().count();
        stream.visible |= delta
            .chars()
            .any(|c| !agentsdock_sessions::scalar::whitespace(c));
        Ok(true)
    }
    pub fn remove(&mut self, id: &str, phase: &str) -> Option<Stream> {
        let stream = self.items.remove(&(id.into(), phase.into()))?;
        self.bytes -= stream.bytes;
        Some(stream)
    }
    pub fn drain(&mut self) -> Vec<(String, String, Stream)> {
        self.bytes = 0;
        let mut streams = std::mem::take(&mut self.items)
            .into_iter()
            .map(|((id, phase), s)| (id, phase, s))
            .collect::<Vec<_>>();
        streams.sort_by_key(|(_, _, s)| s.order);
        streams
    }
    pub fn snapshot(&self, owner: &Projector) -> Vec<Value> {
        let mut streams = self.items.iter().collect::<Vec<_>>();
        streams.sort_by_key(|((_, phase), s)| (phase == "reasoning", s.order));
        let mut remaining = 1_000_000;
        let mut items = vec![];
        for ((id, phase), stream) in streams {
            if !stream.visible {
                continue;
            }
            let count = stream.characters + stream.parts.len().saturating_sub(1);
            let mut visible = String::new();
            let mut budget = remaining;
            for (index, part) in stream.parts.values().enumerate() {
                if index > 0 && budget > 0 {
                    visible.push('\n');
                    budget -= 1;
                }
                let text: String = part.chars().take(budget).collect();
                budget -= text.chars().count();
                visible.push_str(&text);
                if budget == 0 {
                    break;
                }
            }
            remaining -= count.min(remaining);
            let mut item = owner.event(
                "reasoning_summary_stream",
                json!({"text":visible,"item_id":id,"phase":phase,"after_seq":stream.after,"ts":stream.timestamp}),
            );
            item.as_object_mut().expect("stream item").remove("type");
            if count > visible.chars().count() {
                item["text_truncated"] = json!(true);
            }
            items.push(item);
            if remaining == 0 || items.len() == 256 {
                break;
            }
        }
        items
    }
}
