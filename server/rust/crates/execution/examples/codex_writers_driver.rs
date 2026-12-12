//! Marked isolated state and explicit SDK configuration; never discovers a host.
use agentsdock_execution::codex::{
    WriterContext, Writers,
    idle::{BorrowKind, Idle, IdleOperation, RolloutRoots},
};
use agentsdock_providers::codex::{
    Client, Config,
    runtime::{Options, Runtime},
};
use agentsdock_sessions::registry::{Config as RegistryConfig, Registry};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, BufReader};
fn sdk_config(setup: &Value) -> Result<Config, Box<dyn std::error::Error>> {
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
    config.forward_server_requests = setup["forward_requests"] == true;
    if let Some(limit) = setup["pending_limit"].as_u64() {
        config.pending_limit = limit as usize;
    }
    if let Some(args) = setup["args"].as_array() {
        config.app_server_args = args
            .iter()
            .map(|v| v.as_str().map(Into::into).ok_or("argument"))
            .collect::<Result<_, _>>()?;
    }
    Ok(config)
}
fn rollout_roots(setup: &Value) -> Result<RolloutRoots, Box<dyn std::error::Error>> {
    Ok(RolloutRoots {
        sessions: PathBuf::from(setup["rollout_root"].as_str().ok_or("sessions root")?),
        archived: PathBuf::from(
            setup["archived_rollout_root"]
                .as_str()
                .ok_or("archived root")?,
        ),
    })
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let setup = agentsdock_contracts::json::parse(&input.next_line().await?.ok_or("setup")?)?;
    let state = PathBuf::from(setup["state"].as_str().ok_or("state")?);
    if !state.join(".native-writers-fixture").is_file() {
        return Err("unmarked state refused".into());
    }
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&state)?);
    let ledger = agentsdock_providers::codex::persistence::ForkLedger::open(owner.clone())?;
    let store = agentsdock_providers::codex::credentials::Store::new(ledger.clone());
    let registry = Registry::open(owner, RegistryConfig::default()).await?;
    registry.drain_cleanup().await?;
    let config = sdk_config(&setup)?;
    let options = Options {
        lifecycle_timeout: config.request_timeout,
        ..Options::default()
    };
    let scope = setup
        .get("scope")
        .map(agentsdock_providers::codex::persistence::Binding::parse)
        .transpose()?
        .unwrap_or_else(agentsdock_providers::codex::persistence::Binding::normal);
    let mut idle = if setup["managed"] == true {
        Idle::start(
            registry.clone(),
            store.clone(),
            scope.clone(),
            config,
            setup["default_backend"].as_str().unwrap_or("codex").into(),
            rollout_roots(&setup)?,
            8,
        )
        .await?
    } else {
        let runtime = Runtime::attach(Client::start(config).await?, options)?;
        Idle::fixture_attach(
            registry.clone(),
            store.clone(),
            runtime,
            scope.clone(),
            setup["default_backend"].as_str().unwrap_or("codex").into(),
            rollout_roots(&setup)?,
            8,
        )?
    };
    let (candidate_ready, mut candidate_state) = tokio::sync::watch::channel(false);
    let candidate_release = Arc::new(tokio::sync::Notify::new());
    if setup["hold_candidate"] == true {
        let ready = candidate_ready.clone();
        let release = candidate_release.clone();
        idle = idle.with_fixture_candidate_hook(Arc::new(move || {
            let ready = ready.clone();
            let release = release.clone();
            Box::pin(async move {
                ready.send_replace(true);
                release.notified().await;
            })
        }));
    }
    let mut runtime = idle.fixture_runtime();
    let mut previous = None;
    let mut previous_events = None;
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
    let mut borrowers = BTreeMap::new();
    let mut handoff: Option<IdleOperation> = None;
    let mut cancelled_handoff = None;
    let mut raw_pending = BTreeMap::new();
    let mut server_requests = runtime.client().take_server_requests();
    let mut work_changes = runtime.client().activity_changes();
    let mut admission_changes = idle.admission.changes();
    let mut events = runtime.client().subscribe(Default::default())?;
    let mut pending: Option<agentsdock_execution::codex::WriterOperation> = None;
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let result: Value = match op["op"].as_str().unwrap_or("raw") {
            "close" => break,
            "forget" => {
                let settings = agentsdock_execution::codex::Settings::new(
                    registry.clone(),
                    store.clone(),
                    "codex".into(),
                )?;
                let receipt = settings.change(None, false).await?;
                json!({"result":receipt})
            }
            "save_fixture_selection" => {
                let input = agentsdock_providers::codex::credentials::NewSelection::parse(
                    &op["selection"],
                )?;
                let settings = agentsdock_execution::codex::Settings::new(
                    registry.clone(),
                    store.clone(),
                    "codex".into(),
                )?;
                json!({"result":settings.change(Some(input),true).await?})
            }
            "old_revoked" => json!({"result":store.for_binding(&scope).is_err()}),
            "bind_created" => {
                let thread = op["thread"].as_str().ok_or("thread")?.to_owned();
                let requested = op
                    .get("scope")
                    .map(agentsdock_providers::codex::persistence::Binding::parse)
                    .transpose()?
                    .unwrap_or_else(|| scope.clone());
                let scope = store.for_binding(&requested)?.authority().clone();
                ledger
                    .record_created(&thread, &scope)
                    .map_err(|_| "fixture creation binding failed")?;
                let forks = agentsdock_execution::codex::Forks::capture(
                    registry.clone(),
                    ledger.clone(),
                    "codex".into(),
                )?;
                let adopted = forks
                    .adopt(op["id"].as_str().unwrap_or("chat"), &thread, scope)
                    .await?;
                json!({"result":{"adopted":adopted}})
            }
            "replace_generation" => {
                assert!(previous.is_none());
                let scope = if let Some(record) = op.get("scope") {
                    agentsdock_providers::codex::persistence::Binding::parse(record)?
                } else {
                    store
                        .for_thread(op["thread"].as_str().ok_or("thread")?, true)?
                        .authority()
                        .clone()
                };
                let next = if let Some(target) =
                    idle.take_prepared_target(op["id"].as_str().unwrap_or("chat"))
                {
                    Idle::adopt_target(
                        registry.clone(),
                        store.clone(),
                        target,
                        setup["default_backend"].as_str().unwrap_or("codex").into(),
                        rollout_roots(&setup)?,
                        8,
                    )
                    .await?
                } else if op["preserve"] == true {
                    Idle::start_for_thread(
                        registry.clone(),
                        store.clone(),
                        op["thread"].as_str().ok_or("thread")?,
                        sdk_config(&setup)?,
                        setup["default_backend"].as_str().unwrap_or("codex").into(),
                        rollout_roots(&setup)?,
                        8,
                    )
                    .await?
                } else {
                    Idle::start(
                        registry.clone(),
                        store.clone(),
                        scope,
                        sdk_config(&setup)?,
                        setup["default_backend"].as_str().unwrap_or("codex").into(),
                        rollout_roots(&setup)?,
                        8,
                    )
                    .await?
                };
                previous = Some(std::mem::replace(&mut idle, next));
                runtime = idle.fixture_runtime();
                previous_events = Some(std::mem::replace(
                    &mut events,
                    runtime.client().subscribe(Default::default())?,
                ));
                json!({"result":{}})
            }
            "discard_prepared_target" => {
                let target = idle
                    .take_prepared_target(op["id"].as_str().unwrap_or("chat"))
                    .ok_or("no prepared target")?;
                target.close().await;
                json!({"result":{}})
            }
            "candidate_ready" => {
                candidate_state.wait_for(|ready| *ready).await?;
                json!({"result":true})
            }
            "release_candidate" => {
                candidate_release.notify_one();
                json!({"result":{}})
            }
            "preserved_provider" => json!({"result":idle.preserved_provider()}),
            "resume_preserved" => match runtime
                .resume_thread(
                    op["thread"].as_str().ok_or("thread")?,
                    op.get("params").cloned().unwrap_or(json!({})),
                )
                .await
            {
                Ok(id) => json!({"result":id}),
                Err(e) => json!({"error":{"kind":format!("{:?}",e.kind)}}),
            },
            "probe_provider_change" => {
                let saved = op["saved"].as_str().ok_or("saved provider")?;
                let target = op["params"]["modelProvider"]
                    .as_str()
                    .ok_or("target provider")?;
                let result = runtime
                    .client()
                    .request("thread/resume", op["params"].clone())
                    .await;
                let value = match result {
                    Ok(_) => json!({"refused":false}),
                    Err(e) => {
                        let expected = format!(
                            "Cannot change this thread's model provider from `{saved}` to `{target}` on resume."
                        );
                        let refused = e.kind == agentsdock_providers::codex::ErrorKind::Rejected
                            && e.upstream.as_ref().is_some_and(|v| {
                                v["message"].as_str().is_some_and(|m| m.contains(&expected))
                            });
                        json!({"refused":refused})
                    }
                };
                json!({"result":value})
            }
            "old_event" => {
                let event = previous_events
                    .as_mut()
                    .ok_or("old subscription")?
                    .next()
                    .await?;
                json!({"result":&*event.value})
            }
            "borrow" => {
                let kind = match op["kind"].as_str().unwrap_or("request") {
                    "turn" => BorrowKind::Turn,
                    "maintenance" => BorrowKind::Maintenance,
                    "approval" => BorrowKind::Approval,
                    "side_chat" => BorrowKind::SideChat,
                    "subagent" => BorrowKind::Subagent,
                    "callback" => BorrowKind::Callback,
                    "pinned" => BorrowKind::Pinned,
                    "interactive" => BorrowKind::Interactive,
                    _ => BorrowKind::Request,
                };
                match idle.admission.borrow(op["id"].as_str(), kind) {
                    Ok(guard) => {
                        borrowers.insert(op["name"].as_str().unwrap_or("caller").to_owned(), guard);
                        json!({"result":{}})
                    }
                    Err(e) => json!({"error":{"status":e.status,"message":e.message}}),
                }
            }
            "unborrow" => {
                borrowers.remove(op["name"].as_str().unwrap_or("caller"));
                json!({"result":{}})
            }
            "handoff" | "begin_handoff" | "cancel_handoff" => {
                let caller = op["caller"].as_str().and_then(|name| borrowers.get(name));
                let operation = if op["reconfigure"] == true {
                    idle.start_reconfigured_handoff(
                        op["id"].as_str().unwrap_or("chat"),
                        "2030-01-01T00:00:00Z",
                        caller,
                        sdk_config(&setup)?,
                    )
                } else {
                    idle.start_handoff(
                        op["id"].as_str().unwrap_or("chat"),
                        "2030-01-01T00:00:00Z",
                        caller,
                    )
                };
                match operation {
                    Ok(job) if op["op"] == "begin_handoff" => {
                        assert!(handoff.is_none());
                        handoff = Some(job);
                        json!({"result":{"begun":true}})
                    }
                    Ok(job) => match if op["op"] == "cancel_handoff" {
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
            "cancel_begun_handoff" => {
                let operation = handoff.take().ok_or("no handoff")?;
                assert!(cancelled_handoff.is_none());
                cancelled_handoff = Some(tokio::spawn(operation.cancel_and_wait()));
                json!({"result":{}})
            }
            "wait_handoff" => match if let Some(cancelled) = cancelled_handoff.take() {
                cancelled.await?
            } else {
                handoff.take().ok_or("no handoff")?.wait().await
            } {
                Ok(v) => json!({"result":v}),
                Err(e) => json!({"error":{"status":e.status,"message":e.message}}),
            },
            "activity_watch" => {
                work_changes.borrow_and_update();
                json!({"result":{}})
            }
            "activity_changed" => json!({"result":work_changes.has_changed()?}),
            "borrow_watch" => {
                admission_changes.borrow_and_update();
                json!({"result":{}})
            }
            "borrow_changed" => json!({"result":admission_changes.has_changed()?}),
            "server_decline" => {
                let request = server_requests
                    .as_mut()
                    .ok_or("forwarding disabled")?
                    .next()
                    .await
                    .ok_or("request stream closed")?;
                request.respond(json!({"answers":{}})).await?;
                json!({"result":{}})
            }
            "pending_delivery" => {
                json!({"result":raw_pending.get(op["name"].as_str().unwrap_or("rpc")).map(|p:&agentsdock_providers::codex::PendingRequest|format!("{:?}",p.delivery()))})
            }
            "pending_begin" => {
                let guard: Option<agentsdock_providers::codex::SendGuard> = if op["deny"] == true {
                    Some(Arc::new(|| false))
                } else {
                    None
                };
                match runtime.client().begin_request(
                    op["method"].as_str().ok_or("method")?,
                    op["params"].clone(),
                    None,
                    None,
                    guard,
                ) {
                    Ok(request) => {
                        raw_pending
                            .insert(op["name"].as_str().unwrap_or("rpc").to_owned(), request);
                        json!({"result":{}})
                    }
                    Err(e) => json!({"error":{"kind":format!("{:?}",e.kind)}}),
                }
            }
            "pending_drop" => {
                raw_pending.remove(op["name"].as_str().unwrap_or("rpc"));
                json!({"result":{}})
            }
            "pending_wait" => match raw_pending
                .remove(op["name"].as_str().unwrap_or("rpc"))
                .ok_or("pending")?
                .wait()
                .await
            {
                Ok(v) => json!({"result":v.value}),
                Err(e) => json!({"error":{"kind":format!("{:?}",e.kind)}}),
            },
            "workload" => {
                let work = runtime.client().workload();
                let local = runtime.local_activity();
                json!({"result":{"pending":work.requests.iter().map(|s|&s.thread).collect::<Vec<_>>(),"ambiguous":work.ambiguous.iter().map(|s|&s.thread).collect::<Vec<_>>(),"inbound":work.server_requests.len(),"active":local.active,"goals":local.active_goals}})
            }
            "seed" => {
                let row = op["row"].clone();
                let id = row["id"].as_str().ok_or("row id")?.to_owned();
                let command = if registry.snapshot().await?.records.contains_key(&id) {
                    agentsdock_sessions::registry::Command::Patch {
                        id,
                        mutation: agentsdock_sessions::Mutation {
                            set: row.as_object().ok_or("row")?.clone(),
                            remove: if op["remove_backend"] == true {
                                vec!["backend"]
                            } else {
                                vec![]
                            },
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
    candidate_release.notify_one();
    idle.close().await?;
    if let Some(previous) = previous {
        previous.close().await?;
    }
    writers.shutdown().await?;
    registry.shutdown().await?;
    Ok(())
}
