use super::*;
impl Projector {
    /// Native receive sequence, bound thread/turn and a committed journal
    /// anchor are supplied by the retained runtime/driver, never HTTP JSON.
    pub fn push(
        &mut self,
        sequence: u64,
        notice: &Value,
        stopped: bool,
        after: Value,
        timestamp: &str,
    ) -> Result<Effects> {
        if timestamp.is_empty()
            || timestamp.len() > 256
            || timestamp.chars().any(char::is_control)
            || after.as_number().is_none_or(|number| {
                let value = number.to_string();
                value != "0" && agentsdock_chat::sequence::Sequence::positive(value).is_none()
            })
        {
            return Err(error(503, "invalid native output journal anchor"));
        }
        if self.failed {
            return Err(error(503, "native output owner requires recovery"));
        }
        let result = self.push_inner(sequence, notice, stopped, after, timestamp);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn push_inner(
        &mut self,
        sequence: u64,
        notice: &Value,
        stopped: bool,
        after: Value,
        timestamp: &str,
    ) -> Result<Effects> {
        if sequence <= self.sequence {
            return Err(error(409, "native notification order changed"));
        }
        self.sequence = sequence;
        let mut effects = Effects::default();
        let params = &notice["params"];
        if params
            .get("threadId")
            .is_some_and(|id| id.as_str() != Some(self.thread.as_str()))
        {
            return Err(error(409, "foreign native output thread"));
        }
        let method = notice["method"].as_str().unwrap_or("");
        let turn = params["turnId"]
            .as_str()
            .or_else(|| params["turn"]["id"].as_str())
            .unwrap_or("");
        if turn.len() > 512 {
            return Err(error(503, "invalid native output turn identity"));
        }
        if self.completed.contains(turn) {
            return Ok(effects);
        }
        if method == "turn/started" && !turn.is_empty() {
            if !self.current.is_empty()
                && self.current != turn
                && !self.completed.contains(&self.current)
            {
                return Err(error(409, "native output turn changed before completion"));
            }
            if self.current != turn {
                self.current = turn.into();
                if self.initial.is_empty() {
                    self.initial = turn.into();
                }
                self.assistant.clear();
                self.plans.clear();
                self.tool_output.clear();
                self.tool_truncated.clear();
                self.pending = None;
                self.final_ids.clear();
                self.final_text.clear();
                self.reasoning_ids.clear();
                self.started.clear();
                self.finished.clear();
                self.answer.clear();
                self.terminal_error = None;
                self.bytes = 0;
            }
            return Ok(effects);
        }
        if self.current.is_empty()
            || (!turn.is_empty() && turn != self.current)
            || (turn.is_empty() && (method != "error" || self.completed.contains(&self.current)))
        {
            return Ok(effects);
        }
        if stopped && let Some((_, value)) = self.pending.take() {
            self.bytes -= value.len();
        }
        let item = &params["item"];
        let id = or_string(
            if truth(&params["itemId"]) {
                &params["itemId"]
            } else {
                &item["id"]
            },
            "",
        );
        if id.len() > 512 {
            return Err(error(503, "invalid native output item identity"));
        }
        if matches!(method, "item/started" | "item/completed")
            && (params
                .get("itemId")
                .is_some_and(|id| item.get("id").is_some_and(|actual| id != actual))
                || tools::is_tool(item) && item["id"].as_str().is_none_or(str::is_empty))
        {
            return Err(error(
                503,
                "native output item identity differs from its receipt",
            ));
        }
        match method {
            "item/agentMessage/delta" if !id.is_empty() => append(
                &mut self.assistant,
                &mut self.bytes,
                &id,
                params["delta"].as_str().unwrap_or(""),
            )?,
            "item/plan/delta" if !id.is_empty() => append(
                &mut self.plans,
                &mut self.bytes,
                &id,
                params["delta"].as_str().unwrap_or(""),
            )?,
            "item/reasoning/summaryTextDelta"
            | "item/reasoning/summaryPartAdded"
            | "item/reasoning/textDelta"
                if !id.is_empty() =>
            {
                let phase = if method == "item/reasoning/textDelta" {
                    "reasoning"
                } else {
                    "summary"
                };
                if !self.reasoning_ids.contains(&(id.clone(), phase.into())) {
                    effects.live_changed =
                        self.thoughts.update(&id, phase, params, after, timestamp)?;
                }
            }
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta"
                if !id.is_empty() =>
            {
                self.tool_delta(&id, params["delta"].as_str().unwrap_or(""))?
            }
            "item/started" => {
                if let Some(tool) = tools::describe(item) {
                    self.start_tool(tool, &mut effects);
                }
            }
            "item/completed" => match item["type"].as_str().unwrap_or("") {
                "agentMessage" => {
                    let buffered = take(&mut self.assistant, &mut self.bytes, &id);
                    let value = text::clean(
                        item["text"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&buffered),
                    );
                    match item["phase"].as_str().unwrap_or("") {
                        "commentary" => {
                            self.flush(false, &mut effects);
                            self.reasoning(id, "commentary", value, None, false, &mut effects);
                        }
                        "final_answer" if !stopped => {
                            self.flush(false, &mut effects);
                            self.final_text(id, value, &mut effects);
                        }
                        "final_answer" => {}
                        _ if !value.is_empty() && !stopped => {
                            self.flush(false, &mut effects);
                            self.bytes = self.bytes.saturating_add(value.len());
                            self.pending = Some((id, value));
                        }
                        _ => {}
                    }
                }
                "reasoning" => {
                    self.flush(false, &mut effects);
                    for (phase, value) in [
                        ("summary", text::summary(item)),
                        ("reasoning", text::plaintext(item)),
                    ] {
                        let stream = self.thoughts.remove(&id, phase);
                        effects.live_changed |= stream.is_some();
                        let value = if value.is_empty() {
                            stream.as_ref().map(|s| s.text()).unwrap_or_default()
                        } else {
                            value
                        };
                        self.reasoning(
                            id.clone(),
                            phase,
                            value,
                            stream.map(|s| s.after),
                            false,
                            &mut effects,
                        );
                        self.reasoning_ids.insert((id.clone(), phase.into()));
                    }
                }
                "plan" => {
                    self.flush(false, &mut effects);
                    let value = text::plan(item);
                    let buffered = take(&mut self.plans, &mut self.bytes, &id);
                    self.reasoning(
                        id,
                        "plan",
                        if value.is_empty() { buffered } else { value },
                        None,
                        false,
                        &mut effects,
                    );
                }
                _ => {
                    if let Some(tool) = tools::describe(item)
                        && !self.finished.contains(&id)
                    {
                        self.start_tool(tool, &mut effects);
                        self.finished.insert(id.clone());
                        let mut output = take(&mut self.tool_output, &mut self.bytes, &id);
                        if self.tool_truncated.remove(&id) {
                            output = format!(
                                "[Earlier tool output truncated by AgentsServer]\n{output}"
                            );
                        }
                        let mut result = tools::result(item, &output);
                        result["tool_id"] = json!(id);
                        result["tool"] = self.started[&id].clone();
                        effects.durable.push(self.event("tool_finished", result));
                    }
                }
            },
            "error" => {
                let value = [&params["error"], &params["message"], params]
                    .into_iter()
                    .find(|v| truth(v))
                    .unwrap_or(params);
                let message = text::error(value);
                if !text::retry(params, &message) {
                    self.terminal_error = Some(message);
                }
            }
            "turn/completed" => {
                let status = params["turn"]["status"].as_str().unwrap_or("failed");
                let stopped = stopped || ["interrupted", "cancelled", "canceled"].contains(&status);
                if stopped && let Some((_, value)) = self.pending.take() {
                    self.bytes -= value.len();
                }
                self.flush(!stopped && status == "completed", &mut effects);
                for (id, phase, stream) in self.thoughts.drain() {
                    effects.live_changed = true;
                    self.reasoning(
                        id,
                        &phase,
                        stream.text(),
                        Some(stream.after),
                        true,
                        &mut effects,
                    );
                }
                if truth(&params["turn"]["error"]) {
                    self.terminal_error = Some(text::error(&params["turn"]["error"]));
                } else if status == "completed" {
                    self.terminal_error = None;
                }
                self.completed.insert(self.current.clone());
                effects.terminal = Some(
                    json!({"status":status,"stopped":stopped,"error":self.terminal_error,
                    "result_text":text::clean(&self.answer.join("\n\n")),"provider_turn_id":self.current}),
                );
            }
            _ => {}
        }
        if self.assistant.len()
            + self.plans.len()
            + self.tool_output.len()
            + self.started.len()
            + self.completed.len()
            + self.final_ids.len()
            + self.reasoning_ids.len()
            > 4096
            || self.bytes.saturating_add(self.thoughts.bytes) > 64 * 1024 * 1024
        {
            return Err(error(503, "native output owner capacity exceeded"));
        }
        Ok(effects)
    }
}
