//! Marked, isolated admission fixture. No provider or public server route.
use agentsdock_chat::delivery::Journal;
use agentsdock_execution::receipts::{Acceptance, Receipts, Request, Shutdown};
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_sessions::registry::{Command, Config, Error, Registry};
use agentsdock_storage::private_directory::{Append, Directory};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
};
use tokio::io::{AsyncBufReadExt, BufReader};
fn response(value: Result<Value, Error>) -> Value {
    match value {
        Ok(v) => json!({"result":v}),
        Err(e) => json!({"error":{"status":e.status,"detail":e.message}}),
    }
}
fn failed() -> Error {
    Error {
        status: 503,
        message: "fixture admission failed".into(),
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let setup = agentsdock_contracts::json::parse(&input.next_line().await?.ok_or("setup")?)?;
    let state = PathBuf::from(setup["state"].as_str().ok_or("state")?);
    if !state.is_absolute() || !state.join(".native-receipt-fixture").is_file() {
        return Err("unmarked receipt state refused".into());
    }
    let owner = Arc::new(ProcessOwnership::acquire(&state)?);
    let registry = Registry::open(owner.clone(), Config::default()).await?;
    if !registry.snapshot().await?.records.contains_key("chat") {
        registry
            .transact(
                Command::InsertPrepared(json!({"id":"chat","backend":"codex"})),
                None,
            )
            .await?;
    }
    let service = Receipts::new(owner.clone(), registry.clone(), 8).await?;
    let mut requests: BTreeMap<String, Request> = BTreeMap::new();
    let mut gates = BTreeMap::new();
    let mut closing: Option<Shutdown> = None;
    println!("{}", json!({"initialized":true}));
    io::stdout().flush()?;
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let name = op["name"].as_str().unwrap_or("caller").to_owned();
        let value = match op["op"].as_str().unwrap_or("") {
            "begin" => {
                let id = op["request_id"]
                    .as_str()
                    .unwrap_or("request_1234")
                    .to_owned();
                let fingerprint = op["fingerprint"]
                    .as_str()
                    .unwrap_or("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
                let owned = owner.clone();
                let root = state.clone();
                let queued = op["queued"] == true;
                let (release, wait) = tokio::sync::oneshot::channel();
                if op["pause"] == true {
                    gates.insert(name.clone(), release);
                } else {
                    let _ = release.send(());
                }
                let session = op["session"].as_str().unwrap_or("chat").to_owned();
                let event_session = session.clone();
                let result=service.submit(&session,&id.clone(),fingerprint,move ||async move {
                    let journal=Journal::open(owned,event_session).await.map_err(|_|failed())?;
                    let run=format!("run-{id}");let queued_id=format!("queue-{id}");
                    let result=if queued{json!({"queued":true,"queued_id":queued_id,"position":2})}else{json!({"queued":false,"run_id":run})};
                    let event=json!({"id":format!("event-{id}"),"ts":"2030-01-01T00:00:00Z","type":if queued{"turn_queued"}else{"turn_started"},
                        "client_request_id":id,"run_id":run,"queued_id":queued_id,"position":2});
                    let proof=journal.append_wait(vec![event]).await.map_err(|_|failed())?.wait().await.map_err(|_|failed())?;
                    tokio::task::spawn_blocking(move || {
                        let directory=Directory::open(&root,true)?;
                        let mut counter=Append::open(Directory::open(&root,true)?,"actions.log")?;
                        counter.append(format!("{id}\n").as_bytes())?;
                        directory.write(&format!("admitted-{id}"),b"admitted",None,1024)
                    }).await.map_err(|_|failed())?.map_err(|_|failed())?;
                    let _=wait.await;
                    journal.close().await.map_err(|_|failed())?;
                    Ok(Acceptance::new(result,proof))
                });
                match result {
                    Ok(request) => {
                        requests.insert(name, request);
                        json!({"result":{}})
                    }
                    Err(e) => response(Err(e)),
                }
            }
            "wait" => response(
                requests
                    .remove(&name)
                    .ok_or("no receipt waiter")?
                    .wait()
                    .await,
            ),
            "drop" => {
                requests.remove(&name);
                json!({"result":{}})
            }
            "release" => {
                let _ = gates.remove(&name).ok_or("no admission gate")?.send(());
                json!({"result":{}})
            }
            "begin_shutdown" => {
                closing = Some(service.start_shutdown()?);
                json!({"result":{}})
            }
            "drop_shutdown" => {
                closing.take();
                json!({"result":{}})
            }
            "shutdown" => response(service.shutdown().await.map(|_| json!({}))),
            "close" => {
                println!("{}", json!({"result":{}}));
                io::stdout().flush()?;
                break;
            }
            _ => return Err("unknown receipt fixture operation".into()),
        };
        println!("{value}");
        io::stdout().flush()?;
    }
    gates.clear();
    service.shutdown().await?;
    registry.shutdown().await?;
    Ok(())
}
