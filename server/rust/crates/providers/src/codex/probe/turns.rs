use super::{
    context::Context,
    instructions::{INSTRUCTIONS, PROMPT, SUMMARY_PROMPT, TOOL},
    policy::{trim, truth},
    *,
};
use serde_json::{Value, json};
impl Context {
    pub(super) async fn check_turns(
        &mut self,
        config: Value,
        summary: Duration,
    ) -> Result<Status, Error> {
        let runtime = self.runtime.as_ref().expect("probe runtime").clone();
        let model = self
            .selected
            .model()
            .expect("validated probe model")
            .to_owned();
        let thread=runtime.start_thread(json!({"ephemeral":true,"cwd":self.spec.workspace,"model":model,"modelProvider":"agentsdock_custom",
            "approvalPolicy":"never","sandbox":"read-only","baseInstructions":INSTRUCTIONS,"developerInstructions":INSTRUCTIONS,
            "config":config,"dynamicTools":[{"name":TOOL,"description":"Harmless in-memory compatibility check. Returns a random token; performs no external action.",
                "inputSchema":{"type":"object","properties":{},"required":[],"additionalProperties":false}}],"environments":[]})).await?;
        self.tools.lock().expect("probe tool state").thread = Some(thread.clone());
        let metadata = runtime.read_thread(&thread, false).await?;
        if metadata["ephemeral"] != true || !metadata["path"].is_null() {
            return Ok(Status::Failed);
        }
        for (index,prompt) in [PROMPT,"Repeat exactly the token returned by the compatibility ping in the preceding turn. Do not call any tools."].into_iter().enumerate() {
            let mut overrides=turn_overrides(&model,"","none");overrides["environments"]=json!([]);
            let turn=runtime.begin_turn(&thread,vec![json!({"type":"text","text":prompt})],overrides,false,None)?.accept().await?;
            let mut answer=String::new();
            let status=loop {
                let packet=turn.next().await?;let data=&packet.value["params"];
                match packet.value["method"].as_str().unwrap_or("") {
                    "error"=>break Some(classify_failure(if truth(&data["error"]) {&data["error"]}else{&data["message"]})),
                    "turn/plan/updated"=>self.evidence.checks.native_tool_call=true,
                    "item/completed" if data["item"]["type"]=="agentMessage"=>answer=trim(data["item"]["text"].as_str().unwrap_or("")).into(),
                    "turn/completed"=>{
                        let completed=&data["turn"];
                        if completed["status"]!="completed" || truth(&completed["error"]) {break Some(classify_failure(&completed["error"]))}
                        let tools=self.tools.lock().expect("probe tool state");
                        if tools.unexpected || tools.count!=1 || answer!=tools.token || !self.evidence.checks.native_tool_call {break Some(Status::Inconclusive)}
                        if index==0 {self.evidence.checks.tool_roundtrip=true}else{self.evidence.checks.continuation=true}
                        break None;
                    }
                    _=>(),
                }
            };
            turn.close();
            if let Some(status)=status {return Ok(status)}
        }
        self.evidence.basic_ready = true;
        self.evidence.summary_check = "inconclusive";
        let result = tokio::time::timeout(summary, self.summary_turn(&thread, &model)).await;
        if let Ok(Err(error)) = result {
            self.observe_summary_failure(error.upstream.as_ref().unwrap_or(&json!(error.message)));
        }
        Ok(Status::Ready)
    }
    fn observe_summary_failure(&mut self, error: &Value) {
        let text = error
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string())
            .to_lowercase();
        if classify_failure(error) == Status::UnsupportedParameter
            && [
                "reasoning.summary",
                "reasoning_summary",
                "reasoning summary",
            ]
            .into_iter()
            .any(|key| text.contains(key))
        {
            self.evidence.summary_supported = Some(false);
            self.evidence.summary_check = "unsupported";
        }
    }
    async fn summary_turn(&mut self, thread: &str, model: &str) -> Result<(), Error> {
        let runtime = self.runtime.as_ref().expect("probe runtime").clone();
        let mut overrides = turn_overrides(model, "", "auto");
        overrides["environments"] = json!([]);
        let turn = runtime
            .begin_turn(
                thread,
                vec![json!({"type":"text","text":SUMMARY_PROMPT})],
                overrides,
                false,
                None,
            )?
            .accept()
            .await?;
        let mut observed = false;
        loop {
            let packet = turn.next().await?;
            let data = &packet.value["params"];
            let method = packet.value["method"].as_str().unwrap_or("");
            if method == "item/reasoning/summaryTextDelta"
                && data["delta"]
                    .as_str()
                    .is_some_and(|value| !trim(value).is_empty())
            {
                observed = true
            }
            if method == "item/completed"
                && data["item"]["type"] == "reasoning"
                && data["item"]["summary"].as_array().is_some_and(|values| {
                    values
                        .iter()
                        .any(|value| value.as_str().is_some_and(|value| !trim(value).is_empty()))
                })
            {
                observed = true
            }
            let error = if method == "error" {
                if truth(&data["error"]) {
                    data["error"].clone()
                } else {
                    data["message"].clone()
                }
            } else if method == "turn/completed" {
                data["turn"]["error"].clone()
            } else {
                Value::Null
            };
            if method == "turn/completed"
                && data["turn"]["status"] == "completed"
                && !truth(&error)
                && observed
                && !self.tools.lock().expect("probe tool state").unexpected
            {
                self.evidence.summary_supported = Some(true);
                self.evidence.summary_check = "supported";
            }
            if truth(&error) {
                self.observe_summary_failure(&error);
            }
            if truth(&error) || method == "turn/completed" {
                break;
            }
        }
        turn.close();
        Ok(())
    }
}
