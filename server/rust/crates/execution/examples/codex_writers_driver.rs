//! Marked isolated state and explicit SDK configuration; never discovers a host.
use agentsdock_execution::codex::{WriterContext, Writers};
use agentsdock_providers::codex::{
    Client, Config,
    runtime::{Options, Runtime},
};
use agentsdock_sessions::registry::{Config as RegistryConfig, Registry};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, BufReader};
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let setup = agentsdock_contracts::json::parse(&input.next_line().await?.ok_or("setup")?)?;
    let state = PathBuf::from(setup["state"].as_str().ok_or("state")?);
    if !state.join(".native-writers-fixture").is_file() {
        return Err("unmarked state refused".into());
    }
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&state)?);
    let registry = Registry::open(owner, RegistryConfig::default()).await?;
    registry.drain_cleanup().await?;
    let environment = setup["environment"]
        .as_object()
        .ok_or("explicit environment")?
        .iter()
        .map(|(k, v)| Ok((k.into(), v.as_str().ok_or("environment string")?.into())))
        .collect::<Result<_, Box<dyn std::error::Error>>>()?;
    let mut config = Config::new(
        PathBuf::from(setup["executable"].as_str().ok_or("executable")?),
        PathBuf::from(setup["cwd"].as_str().ok_or("cwd")?),
        environment,
    );
    config.request_timeout = Duration::from_millis(setup["timeout_ms"].as_u64().unwrap_or(3000));
    if let Some(args) = setup["args"].as_array() {
        config.app_server_args = args
            .iter()
            .map(|v| v.as_str().map(Into::into).ok_or("argument"))
            .collect::<Result<_, _>>()?;
    }
    let options = Options {
        lifecycle_timeout: config.request_timeout,
        ..Options::default()
    };
    let runtime = Runtime::attach(Client::start(config).await?, options)?;
    let mut writers = Writers::new(registry.clone(), "codex".into(), 8)?;
    if let Some(pause) = setup["pause"].as_str() {
        let pause = pause.to_owned();
        writers = writers.with_fixture_hook(Arc::new(move |stage, thread| {
            if format!("{stage:?}") == pause {
                println!("{}", json!({"stage":pause,"thread":thread}));
                io::stdout().flush().unwrap();
                // Crash fixtures kill the process here; do not consume async stdin.
                loop {
                    std::thread::park();
                }
            }
        }));
    }
    println!(
        "{}",
        json!({"initialized":runtime.client().initialize_result()})
    );
    io::stdout().flush()?;
    let mut events = runtime.client().subscribe(Default::default())?;
    let mut pending: Option<agentsdock_execution::codex::WriterOperation> = None;
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let result: Value = match op["op"].as_str().unwrap_or("raw") {
            "close" => break,
            "seed" => {
                let row = op["row"].clone();
                let id = row["id"].as_str().ok_or("row id")?.to_owned();
                let command = if registry.snapshot().await?.records.contains_key(&id) {
                    agentsdock_sessions::registry::Command::Patch {
                        id,
                        mutation: agentsdock_sessions::Mutation {
                            set: row.as_object().ok_or("row")?.clone(),
                            ..Default::default()
                        },
                    }
                } else {
                    agentsdock_sessions::registry::Command::InsertPrepared(row)
                };
                registry.transact(command, None).await?;
                json!({"result":{}})
            }
            "wait" => match pending.take().ok_or("no operation")?.wait().await {
                Ok(v) => json!({"result":v}),
                Err(e) => json!({"error":{"status":e.status,"message":e.message}}),
            },
            "event" => {
                let event = events.next().await?;
                json!({"result":&*event.value})
            }
            "sessions" => json!({"result":registry.snapshot().await?.records}),
            "release" | "drop" | "cancel" | "begin" => {
                let owned = op["owned"]
                    .as_array()
                    .map(|v| {
                        v.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect::<BTreeSet<_>>()
                    })
                    .unwrap_or_default();
                let context = WriterContext {
                    runtime: runtime.clone(),
                    archived_rollout_root: PathBuf::from(
                        setup["archived_rollout_root"]
                            .as_str()
                            .ok_or("archived_rollout_root")?,
                    ),
                    rollout_root: PathBuf::from(
                        setup["rollout_root"].as_str().ok_or("rollout_root")?,
                    ),
                    owned_threads: owned,
                };
                match writers.start(op["id"].as_str().unwrap_or("chat"), context) {
                    Ok(job) if op["op"] == "begin" => {
                        assert!(pending.is_none());
                        pending = Some(job);
                        json!({"result":{"begun":true}})
                    }
                    Ok(job) if op["op"] == "drop" => {
                        drop(job);
                        writers.shutdown().await?;
                        json!({"result":{"dropped":true}})
                    }
                    Ok(job) => match if op["op"] == "cancel" {
                        job.cancel_and_wait().await
                    } else {
                        job.wait().await
                    } {
                        Ok(v) => json!({"result":v}),
                        Err(e) => json!({"error":{"status":e.status,"message":e.message}}),
                    },
                    Err(e) => json!({"error":{"status":e.status,"message":e.message}}),
                }
            }
            _ => match runtime
                .client()
                .request(
                    op["method"].as_str().ok_or("method")?,
                    op.get("params").cloned().unwrap_or(json!({})),
                )
                .await
            {
                Ok(v) => json!({"result":v.value}),
                Err(e) => json!({"error":{"kind":format!("{:?}",e.kind)}}),
            },
        };
        println!("{result}");
        io::stdout().flush()?;
    }
    runtime.close().await;
    writers.shutdown().await?;
    registry.shutdown().await?;
    Ok(())
}
