use super::*;
pub(super) struct Client {
    pub child: Child,
    #[cfg(windows)]
    _job: Option<std::os::windows::io::OwnedHandle>,
    pub thread: String,
    pub claude: bool,
    pub cwd: Value,
    pub model: Value,
    out: BufReader<ChildStdout>,
    generation: String,
    bound: bool,
}
impl Client {
    pub async fn start(row: &Value, bound: Option<&str>) -> Result<Self> {
        let claude = row["backend"] == "claude";
        let mut cmd = program::command(claude).ok_or_else(|| unavailable(()))?;
        let cwd = row["cwd"]
            .as_str()
            .filter(|s| std::path::Path::new(s).is_absolute())
            .ok_or_else(invalid)?;
        cmd.current_dir(cwd)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        for name in [
            "AGENTSDOCK_AGENT_TOKEN",
            "ZENITHDOCK_AGENT_TOKEN",
            "AGENTSDOCK_PROVIDER_CAPABILITY",
            "AGENTSDOCK_TOKEN",
        ] {
            cmd.env_remove(name);
        }
        if claude {
            cmd.args([
                "--print",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-prompt-tool",
                "stdio",
                "--permission-mode",
                "default",
            ]);
            if let Some(t) = bound {
                uuid::Uuid::parse_str(t).map_err(unavailable)?;
                cmd.args(["--resume", t]);
            }
        } else {
            cmd.arg("--acp");
        }
        if let Some(model) = row["model"]
            .as_str()
            .filter(|m| !m.is_empty() && *m != "auto" && *m != "default")
        {
            if model.starts_with('-') || model.chars().any(char::is_control) {
                return Err(invalid());
            }
            cmd.args(["--model", model]);
        }
        #[cfg(windows)]
        let (mut child, _job) = agentsdock_providers::spawn_owned(&mut cmd).map_err(unavailable)?;
        #[cfg(not(windows))]
        let mut child = cmd.spawn().map_err(unavailable)?;
        let out = BufReader::new(child.stdout.take().ok_or_else(|| unavailable(()))?);
        let mut client = Self {
            child,
            #[cfg(windows)]
            _job,
            out,
            thread: bound.unwrap_or("").into(),
            generation: key(),
            claude,
            cwd: row["cwd"].clone(),
            model: row["model"].clone(),
            bound: bound.is_some(),
        };
        if claude {
            client
                .control(json!({"subtype":"initialize","hooks":{}}))
                .await?;
        } else {
            client.write(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}})).await?;
            client.rpc(1).await?;
            let mut params = json!({"cwd":cwd,"mcpServers":[]});
            if let Some(t) = bound {
                params["sessionId"] = json!(t)
            }
            client.write(json!({"jsonrpc":"2.0","id":2,"method":if bound.is_some(){"session/load"}else{"session/new"},"params":params})).await?;
            let v = client.rpc(2).await?;
            if bound.is_none() {
                client.thread = v["sessionId"]
                    .as_str()
                    .ok_or_else(|| unavailable(()))?
                    .into();
            }
            uuid::Uuid::parse_str(&client.thread).map_err(unavailable)?;
        }
        Ok(client)
    }
    async fn write(&mut self, v: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&v).map_err(unavailable)?;
        bytes.push(b'\n');
        self.child
            .stdin
            .as_mut()
            .ok_or_else(|| unavailable(()))?
            .write_all(&bytes)
            .await
            .map_err(unavailable)
    }
    async fn read(&mut self) -> Result<Value> {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        (&mut self.out)
            .take(4 * 1024 * 1024)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(unavailable)?;
        if bytes.last() != Some(&b'\n') {
            return Err(unavailable(()));
        }
        serde_json::from_slice(&bytes).map_err(unavailable)
    }
    async fn rpc(&mut self, id: i64) -> Result<Value> {
        loop {
            let v = self.read().await?;
            if v["method"].is_string() {
                self.reject(&v).await?;
                continue;
            }
            if v["id"] == id && v["result"].is_object() {
                return Ok(v["result"].clone());
            }
            return Err(unavailable(()));
        }
    }
    async fn reject(&mut self, v: &Value) -> Result<()> {
        if self.claude && v["type"] == "control_request" {
            self.write(json!({"type":"control_response","response":{"subtype":"error","request_id":v["request_id"],"error":"No active approval"}})).await?
        } else if !self.claude && v["method"].is_string() && !v["id"].is_null() {
            self.write(json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32601,"message":"Unsupported request"}})).await?
        }
        Ok(())
    }
    async fn control(&mut self, request: Value) -> Result<Value> {
        let id = key();
        self.write(json!({"type":"control_request","request_id":id,"request":request}))
            .await?;
        loop {
            let v = self.read().await?;
            if v["type"] == "control_response" && v["response"]["request_id"] == id {
                if v["response"]["subtype"] != "success" {
                    return Err(error(502, "Claude rejected the control request"));
                }
                return Ok(v["response"]["response"].clone());
            }
            self.reject(&v).await?;
        }
    }
    async fn servers(&mut self) -> Result<Vec<Value>> {
        let v = self.control(json!({"subtype":"mcp_status"})).await?;
        Ok(v["mcpServers"]
            .as_array()
            .ok_or_else(|| unavailable(()))?
            .iter()
            .filter(|x| x["name"].is_string())
            .take(256)
            .map(|x| json!({"name":x["name"],"status":x["status"]}))
            .collect())
    }
    pub async fn manage(&mut self, action: &str, v: &Value, change: bool) -> Result<Value> {
        if action == "context-usage" {
            let raw = self.control(json!({"subtype":"get_context_usage"})).await?;
            let used = raw["totalTokens"].as_u64().ok_or_else(|| unavailable(()))?;
            let limit = raw["maxTokens"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| unavailable(()))?;
            return Ok(
                json!({"available":true,"context_usage_refreshed":true,"context_usage":{"used_tokens":used,"context_window":limit,"percent":used as f64*100./limit as f64}}),
            );
        }
        let mut servers = self.servers().await?;
        if change {
            if v["version"] != 1 || v["expected_generation"] != self.generation {
                return Err(error(409, "Reload MCP server status"));
            }
            let all = v["action"] == "reconnect_all";
            if all && !v["server_name"].is_null()
                || !all && !servers.iter().any(|x| x["name"] == v["server_name"])
            {
                return Err(invalid());
            }
            for server in &servers {
                if !all && server["name"] != v["server_name"] {
                    continue;
                }
                let req = match v["action"].as_str() {
                    Some("reconnect" | "reconnect_all") => {
                        json!({"subtype":"mcp_reconnect","serverName":server["name"]})
                    }
                    Some("enable" | "disable") => {
                        json!({"subtype":"mcp_toggle","serverName":server["name"],"enabled":v["action"]=="enable"})
                    }
                    _ => return Err(invalid()),
                };
                self.control(req).await?;
            }
            servers = self.servers().await?;
        }
        Ok(
            json!({"available":true,"version":1,"transport":"agent-sdk","generation":self.generation,"servers":servers,"truncated":servers.len()==256,"session_loaded":true,"action":if change{json!({"type":v["action"],"server_name":v["server_name"]})}else{Value::Null}}),
        )
    }
    async fn permission(
        &mut self,
        s: &ServiceState,
        slot: &Slot,
        id: &str,
        run: &str,
        backend: &str,
        v: &Value,
    ) -> Result<()> {
        let p = if self.claude {
            &v["request"]
        } else {
            &v["params"]
        };
        let tool = if self.claude {
            &p["tool_name"]
        } else {
            &p["toolCall"]["title"]
        };
        let input = if self.claude {
            &p["input"]
        } else {
            &p["toolCall"]["content"]
        };
        if input.to_string().len() > 32000 {
            return self.reject(v).await;
        }
        let question = self.claude && tool == "AskUserQuestion";
        let mut options = HashMap::new();
        for (name, kind) in [("accept", "allow_once"), ("decline", "reject_once")] {
            if self.claude {
                options.insert(name, Value::Null);
            } else if let Some(o) = p["options"].as_array().and_then(|a| {
                a.iter()
                    .find(|o| o["kind"] == kind && o["optionId"].is_string())
            }) {
                options.insert(name, o["optionId"].clone());
            }
        }
        let q = json!({"id":format!("{backend}req_{}",key()),"session_id":id,"turn_id":run,"thread_id":self.thread,"created_at":timestamp()?,"method":if question{"item/tool/requestUserInput"}else{"item/tool/requestApproval"},"params":{"toolName":tool,"toolInput":input,"questions":input["questions"],"availableDecisions":if question{vec![]}else{options.keys().copied().collect::<Vec<_>>()}}});
        let (tx, rx) = oneshot::channel();
        *slot.pending.lock().await = Some((q.clone(), tx));
        emit(
            s,
            id,
            backend,
            run,
            json!({"type":format!("{backend}_interaction_requested"),"interaction":q}),
        )
        .await?;
        let reply = timeout(Duration::from_secs(1800), rx)
            .await
            .ok()
            .and_then(|x| x.ok())
            .unwrap_or_default();
        slot.pending.lock().await.take();
        if s.turn_control.current_run(id).as_deref() != Some(run) {
            return Err(unavailable(()));
        }
        let decision = reply["decision"].as_str().unwrap_or("cancel");
        let msg = if self.claude {
            let mut updated = input.clone();
            if question && reply["answers"].is_object() {
                updated["answers"] = reply["answers"].clone();
            }
            let result = if decision == "accept" || question && reply["answers"].is_object() {
                json!({"behavior":"allow","updatedInput":updated})
            } else {
                json!({"behavior":"deny","message":"Request declined"})
            };
            json!({"type":"control_response","response":{"subtype":"success","request_id":v["request_id"],"response":result}})
        } else {
            let outcome = match options.get(decision) {
                Some(option) => json!({"outcome":"selected","optionId":option}),
                None => json!({"outcome":"cancelled"}),
            };
            json!({"jsonrpc":"2.0","id":v["id"],"result":{"outcome":outcome}})
        };
        self.write(msg).await?;
        emit(s,id,backend,run,json!({"type":format!("{backend}_interaction_resolved"),"interaction_id":q["id"],"interaction":q})).await
    }
    pub async fn prompt(
        &mut self,
        s: &ServiceState,
        slot: &Slot,
        id: &str,
        run: &str,
        backend: &str,
        prompt: &str,
    ) -> Result<()> {
        self.write(if self.claude{json!({"type":"user","message":{"role":"user","content":prompt},"parent_tool_use_id":null,"session_id":self.thread})}else{json!({"jsonrpc":"2.0","method":"session/prompt","id":3,"params":{"sessionId":self.thread,"prompt":[{"type":"text","text":prompt}]}})}).await?;
        let mut partial = false;
        let mut index = 0;
        let mut prior = String::new();
        loop {
            let v = self.read().await?;
            if self.claude {
                if let Some(t) = v["session_id"].as_str().filter(|t| !t.is_empty()) {
                    uuid::Uuid::parse_str(t).map_err(unavailable)?;
                    if !self.thread.is_empty() && t != self.thread {
                        return Err(unavailable(()));
                    }
                    self.thread = t.into();
                }
            } else if v["method"].is_string() && v["params"]["sessionId"] != self.thread {
                return Err(unavailable(()));
            }
            if !self.bound && !self.thread.is_empty() {
                emit(
                    s,
                    id,
                    backend,
                    run,
                    json!({"type":"provider_bound","provider_session_id":self.thread}),
                )
                .await?;
                self.bound = true;
            }
            if (self.claude
                && v["type"] == "control_request"
                && v["request"]["subtype"] == "can_use_tool")
                || (!self.claude && v["method"] == "session/request_permission")
            {
                if !self.bound {
                    return Err(unavailable(()));
                }
                self.permission(s, slot, id, run, backend, &v).await?;
                continue;
            }
            let mut chunks = Vec::new();
            if self.claude {
                match v["type"].as_str() {
                    Some("result") => {
                        if v["is_error"] == true || !self.bound {
                            return Err(unavailable(()));
                        }
                        if let Some(cond) = prompt.strip_prefix("/goal ") {
                            let goal = if cond == "clear" {
                                Value::Null
                            } else {
                                json!({"condition":cond,"set_at":timestamp()?})
                            };
                            emit(
                                s,
                                id,
                                backend,
                                run,
                                json!({"type":"claude_goal_updated","goal":goal}),
                            )
                            .await?;
                        }
                        return Ok(());
                    }
                    Some("stream_event") => {
                        let e = &v["event"];
                        if e["type"] == "message_start" {
                            partial = false
                        }
                        if e["type"] == "content_block_delta" {
                            let d = &e["delta"];
                            let thinking = d["type"] == "thinking_delta";
                            if let Some(t) = d[if thinking { "thinking" } else { "text" }].as_str()
                            {
                                partial = true;
                                chunks.push((thinking, t, format!("{}-{}", index, e["index"])))
                            }
                        }
                    }
                    Some("assistant") => {
                        for (i, b) in v["message"]["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .enumerate()
                        {
                            if b["type"] == "tool_use" {
                                emit(s,id,backend,run,json!({"type":"tool_started","tool":{"id":b["id"],"name":b["name"]}})).await?;
                            }
                            if !partial && matches!(b["type"].as_str(), Some("thinking" | "text")) {
                                let thinking = b["type"] == "thinking";
                                if let Some(t) =
                                    b[if thinking { "thinking" } else { "text" }].as_str()
                                {
                                    chunks.push((thinking, t, format!("{index}-{i}")))
                                }
                            }
                        }
                        index += 1;
                        partial = false;
                    }
                    Some("user") => {
                        for b in v["message"]["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|b| b["type"] == "tool_result")
                        {
                            emit(s,id,backend,run,json!({"type":"tool_finished","tool_id":b["tool_use_id"],"is_error":b["is_error"]==true})).await?;
                        }
                    }
                    _ => self.reject(&v).await?,
                }
            } else if v["method"] == "session/update" {
                let u = &v["params"]["update"];
                let kind = u["sessionUpdate"].as_str().unwrap_or("");
                if kind != prior {
                    index += 1;
                    prior = kind.into()
                }
                if matches!(kind, "agent_message_chunk" | "agent_thought_chunk")
                    && let Some(t) = u["content"]["text"].as_str()
                {
                    chunks.push((kind == "agent_thought_chunk", t, index.to_string()))
                }
                if kind == "tool_call" {
                    emit(s,id,backend,run,json!({"type":"tool_started","tool":{"id":u["toolCallId"],"name":u["title"]}})).await?;
                }
                if kind == "tool_call_update"
                    && matches!(u["status"].as_str(), Some("completed" | "failed"))
                {
                    emit(s,id,backend,run,json!({"type":"tool_finished","tool_id":u["toolCallId"],"is_error":u["status"]=="failed"})).await?;
                }
            } else if v["id"] == 3 && v["method"].is_null() {
                return if v["result"]["stopReason"].is_string() {
                    Ok(())
                } else {
                    Err(unavailable(()))
                };
            } else {
                self.reject(&v).await?
            }
            for (thinking, text, item) in chunks {
                emit(s,id,backend,run,json!({"type":if thinking{"reasoning_text"}else{"assistant_text"},"text":text,"item_id":format!("{run}-{item}")})).await?;
            }
        }
    }
}
