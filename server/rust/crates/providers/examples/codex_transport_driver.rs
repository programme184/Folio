//! Feature-gated transport contract harness. No credential discovery, HTTP
//! entry point or installed diagnostic command is provided by this example.
use agentsdock_providers::codex::{Client, Config, Scope};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    error::Error,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
async fn emit(value: Value) -> Result<(), Box<dyn Error>> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    let mut out = tokio::io::stdout();
    out.write_all(&bytes).await?;
    out.flush().await?;
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let line = input.next_line().await?.ok_or("missing configuration")?;
    let setup = agentsdock_contracts::json::parse(&line)?;
    let environment = setup["environment"]
        .as_object()
        .ok_or("missing complete environment")?
        .iter()
        .map(|(key, value)| {
            Ok((
                key.into(),
                value.as_str().ok_or("nonstring environment value")?.into(),
            ))
        })
        .collect::<Result<BTreeMap<_, _>, Box<dyn Error>>>()?;
    let mut config = Config::new(
        PathBuf::from(setup["executable"].as_str().ok_or("missing executable")?),
        PathBuf::from(setup["cwd"].as_str().ok_or("missing cwd")?),
        environment,
    );
    if let Some(timeout) = setup["timeout_ms"].as_u64() {
        config.request_timeout = Duration::from_millis(timeout);
    }
    if let Some(args) = setup["args"].as_array() {
        config.app_server_args = args
            .iter()
            .map(|arg| arg.as_str().ok_or("invalid argument").map(Into::into))
            .collect::<Result<_, _>>()?;
    }
    let started = Instant::now();
    let client = Client::start(config).await?;
    emit(json!({"initialized":client.initialize_result(),"duration_ns":started.elapsed().as_nanos()})).await?;
    let mut subscriptions = BTreeMap::new();
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let result = match op["op"].as_str().unwrap_or("request") {
            "subscribe" => {
                let name = op["name"]
                    .as_str()
                    .ok_or("missing subscription name")?
                    .to_owned();
                let scope = Scope {
                    thread: op["thread"].as_str().map(str::to_owned),
                    turn: op["turn"].as_str().map(str::to_owned),
                };
                subscriptions.insert(name, client.subscribe(scope)?);
                json!({"ok":true})
            }
            "next" => {
                let sub = subscriptions
                    .get_mut(op["name"].as_str().ok_or("missing subscription name")?)
                    .ok_or("unknown subscription")?;
                let event = tokio::time::timeout(Duration::from_secs(5), sub.next()).await??;
                json!({"sequence":event.sequence,"notification":&*event.value})
            }
            "batch" => {
                let count = op["count"]
                    .as_u64()
                    .filter(|count| *count <= 100000)
                    .ok_or("invalid batch count")?;
                let method = op["method"].as_str().ok_or("missing method")?;
                let params = op.get("params").cloned().unwrap_or_else(|| json!({}));
                let expected = op.get("expected").ok_or("missing expected batch receipt")?;
                let started = Instant::now();
                for _ in 0..count {
                    if client.request(method, params.clone()).await?.value != *expected {
                        return Err("batch receipt differed".into());
                    }
                }
                json!({"equal":true,"count":count,"duration_ns":started.elapsed().as_nanos()})
            }
            "close" => break,
            _ => {
                let boundary = op["boundary"]
                    .as_str()
                    .and_then(|name| subscriptions.get(name));
                let started = Instant::now();
                match client
                    .begin_request(
                        op["method"].as_str().ok_or("missing method")?,
                        op.get("params").cloned().unwrap_or_else(|| json!({})),
                        op["timeout_ms"].as_u64().map(Duration::from_millis),
                        boundary,
                        None,
                    )?
                    .wait()
                    .await
                {
                    Ok(reply) => {
                        json!({"result":reply.value,"watermark":reply.notification_watermark,"duration_ns":started.elapsed().as_nanos()})
                    }
                    Err(error) => {
                        json!({"error":error.message,"kind":format!("{:?}",error.kind),"request_sent":error.request_sent(),"safe_to_retry":error.safe_to_retry()})
                    }
                }
            }
        };
        emit(result).await?;
    }
    client.close().await;
    emit(json!({"closed":true})).await?;
    Ok(())
}
