//! Explicit desktop user-shell commands. No shell is started by the HTTP layer:
//! native Codex owns execution, interruption, and command output.
use crate::{
    ServiceState, compaction,
    session_creation::timestamp,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_execution::codex::{manager::Lease, output::tools};
use agentsdock_sessions::registry::Result;
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::{oneshot, watch},
    time::{Duration, Instant},
};

fn validate(input: &Value) -> Result<String> {
    let cmd = input["command"]
        .as_str()
        .filter(|c| !c.trim().is_empty() && !c.contains('\0') && c.chars().count() <= 32000)
        .ok_or_else(|| error(422, "Expected a nonempty command up to 32000 characters"))?;
    if input["confirmed"] != true {
        return Err(error(
            400,
            "thread/shellCommand is unsandboxed and requires explicit confirmed=true",
        ));
    }
    Ok(cmd.to_owned())
}
pub(super) async fn post(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(input): Json<Value>,
) -> Response {
    response(match validate(&input) {
        Ok(cmd) if s.turn_control.is_active(&id) => submit_active(&s, &id, cmd).await,
        Ok(cmd) => compaction::start(s, &id, compaction::Operation::Shell(cmd)).await,
        Err(e) => Err(e),
    })
}
fn lost() -> agentsdock_sessions::registry::Error {
    error(
        503,
        "Codex shell result unavailable. Check the command before retrying.",
    )
}

async fn submit_active(s: &ServiceState, id: &str, command: String) -> Result<Value> {
    let stale = || error(409, "The active Codex turn cannot accept a command now");
    let (run, channel) = s.turn_control.shell(id).ok_or_else(stale)?;
    let operation = format!("codexop_{}", uuid::Uuid::new_v4().simple());
    let mut intent = Command::new(&operation, command.clone());
    let (reply, receipt) = oneshot::channel();
    let observe = Box::new(
        move |thread: &str, notice: &Value, events: &mut Vec<Value>| {
            let batch = intent.consume(&run, thread, notice);
            for event in batch {
                if event["type"] == "codex_shell_started" {
                    events.insert(0, event);
                } else if !events.iter().any(|e| {
                    e["type"] == event["type"]
                        && (e["tool"]["id"] == intent.item || e["tool_id"] == intent.item)
                }) {
                    events.push(event);
                }
            }
            if intent.done && intent.status.is_some() {
                events.push(intent.terminal(&run, thread));
                true
            } else {
                false
            }
        },
    );
    channel
        .try_send(agentsdock_execution::codex::runs::ShellRequest {
            command,
            reply,
            observe,
        })
        .map_err(|_| stale())?;
    receipt.await.map_err(|_| stale())??;
    Ok(json!({"accepted":true,"operation_id":operation}))
}
struct Command {
    operation: String,
    text: String,
    turn: String,
    item: String,
    tool: Value,
    output: String,
    code: Value,
    done: bool,
    status: Option<String>,
}
impl Command {
    fn new(operation: &str, text: String) -> Self {
        Self {
            operation: operation.into(),
            text,
            turn: String::new(),
            item: String::new(),
            tool: Value::Null,
            output: String::new(),
            code: Value::Null,
            done: false,
            status: None,
        }
    }
    fn event(&self, kind: &str, run: &str, thread: &str, mut fields: Value) -> Value {
        fields["type"] = json!(kind);
        fields["backend"] = json!("codex");
        fields["purpose"] = json!("codex_shell");
        fields["run_id"] = json!(run);
        fields["operation_id"] = json!(self.operation);
        fields["provider_thread_id"] = json!(thread);
        fields["provider_turn_id"] = json!(self.turn);
        fields["item_id"] = json!(self.item);
        fields
    }
    fn consume(&mut self, run: &str, thread: &str, v: &Value) -> Vec<Value> {
        let p = &v["params"];
        let item = &p["item"];
        let mut events = vec![];
        let turn = p["turnId"]
            .as_str()
            .or_else(|| p["turn"]["id"].as_str())
            .unwrap_or_default();
        if p["threadId"] != thread
            || turn.is_empty()
            || turn.len() > 512
            || (!self.turn.is_empty() && self.turn != turn)
        {
            return events;
        }
        let shell = item["type"] == "commandExecution" && item["source"] == "userShell";
        match v["method"].as_str() {
            Some("item/started") if shell && self.item.is_empty() => {
                let Some(id) = item["id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 512)
                else {
                    return events;
                };
                let Some(tool) = tools::describe(item) else {
                    return events;
                };
                self.tool = tool;
                self.item = id.into();
                self.turn = turn.into();
                events.push(self.event("codex_shell_started",run,thread,json!({"command":self.text,"unsandboxed":true,"message":"Codex started the confirmed unsandboxed shell command."})));
                events.push(self.event("tool_started", run, thread, json!({"tool":self.tool})));
            }
            Some("item/commandExecution/outputDelta")
                if !self.done && !self.item.is_empty() && p["itemId"] == self.item =>
            {
                if let Some(delta) = p["delta"].as_str() {
                    self.output.push_str(delta);
                    if self.output.len() > 65536 {
                        let mut cut = self.output.len() - 65536;
                        while !self.output.is_char_boundary(cut) {
                            cut += 1
                        }
                        self.output.drain(..cut);
                    }
                }
            }
            Some("item/completed")
                if shell && !self.item.is_empty() && item["id"] == self.item && !self.done =>
            {
                self.done = true;
                let mut result = tools::result(item, &self.output);
                result["tool"] = self.tool.clone();
                result["tool_id"] = json!(self.item);
                self.code = result["exit_code"].clone();
                events.push(self.event("tool_finished", run, thread, result));
            }
            Some("turn/completed") if !self.item.is_empty() => {
                self.status = Some(p["turn"]["status"].as_str().unwrap_or("failed").into());
            }
            _ => {}
        }
        events
    }
    fn terminal(&self, run: &str, thread: &str) -> Value {
        let status = self.status.as_deref().unwrap_or("failed");
        self.event("codex_shell_finished",run,thread,json!({"turn_id":self.turn,"status":status,"exit_code":self.code,"message":format!("Shell command {status}.")}))
    }
}

async fn publish(s: &ServiceState, id: &str, mut event: Value) -> Result<()> {
    event["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
    event["ts"] = json!(timestamp()?);
    turn_queue::publish(s, id, event).await?;
    Ok(())
}

pub(super) async fn execute(
    s: &ServiceState,
    lease: &Lease,
    thread: &str,
    run: &str,
    command: String,
    gate: impl Send,
    send: oneshot::Sender<Value>,
    stop: watch::Receiver<bool>,
    shutdown: watch::Receiver<bool>,
) -> Result<bool> {
    let id = lease.session();
    let turn = lease
        .runtime()?
        .confirmed_shell(thread, &command)
        .await
        .map_err(|e| {
            if e.upstream.as_ref().is_some_and(|v| v["code"] == -32601) {
                error(501, "Codex CLI does not support shell commands")
            } else {
                lost()
            }
        })?;
    let mut command = Command::new(run, command);
    drop(gate);
    let _ = send.send(json!({"accepted":true,"operation_id":run}));
    let mut clock = tokio::time::interval(Duration::from_millis(200));
    let start = Instant::now();
    let mut stopping = None;
    let result:Result<()>=async{
        loop{
            tokio::select!{
                _=clock.tick()=>{
                    if command.item.is_empty()&&start.elapsed()>Duration::from_secs(30){return Err(lost())}
                    if (*stop.borrow()||*shutdown.borrow())&&stopping.is_none()&&!command.turn.is_empty(){
                        stopping=Some(Instant::now());
                        if turn.snapshot().is_ok_and(|v|v.turn_id==command.turn){let _=turn.interrupt().await;}
                    }
                    if stopping.is_some_and(|t|t.elapsed()>Duration::from_secs(20)){return Err(lost())}
                }
                notice=turn.next()=>{
                    let notice=notice.map_err(|_|lost())?;
                    for event in command.consume(run,thread,&notice.value){publish(s,id,event).await?}
                    if command.done&&command.status.is_some(){return Ok(())}
                }
            }
        }
    }.await;
    turn.close();
    if !command.item.is_empty() {
        if result.is_err() {
            command.status = Some("failed".into())
        }
        publish(s, id, command.terminal(run, thread)).await?;
    }
    result.map(|_| command.status.as_deref() == Some("interrupted"))
}

#[test]
fn explicit_confirmation_and_native_item_identity() {
    for value in [json!(false), json!("true"), json!(1), Value::Null] {
        assert!(validate(&json!({"command":"echo test","confirmed":value})).is_err())
    }
    let mut command = Command::new("run", "echo test".into());
    let mut v = json!({"method":"item/started","params":{"threadId":"t","turnId":"a","item":{"source":"agent","type":"commandExecution","id":"item"}}});
    assert!(command.consume("run", "t", &v).is_empty());
    v["params"]["item"]["source"] = json!("userShell");
    assert!(command.consume("run", "other", &v).is_empty());
    assert_eq!(command.consume("run", "t", &v).len(), 2);
    assert!(command.consume("run", "t", &v).is_empty());
    v["method"] = json!("item/completed");
    v["params"]["turnId"] = json!("b");
    assert!(command.consume("run", "t", &v).is_empty());
    v["params"]["turnId"] = json!("a");
    assert_eq!(command.consume("run", "t", &v).len(), 1);
    assert!(command.consume("run", "t", &v).is_empty());
}
