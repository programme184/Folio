//! Explicit isolated manager/SDK integration fixture. Never discovers an app.
use agentsdock_execution::codex::{
    Forks, Settings,
    idle::{BorrowKind, RolloutRoots},
    manager::{Lease, Manager, Options, OwnedWork, Pending, PendingUpdate},
    runs,
};
use agentsdock_execution::receipts::{Receipts, Request};
use agentsdock_providers::codex::{
    Config, Subscription,
    credentials::Store,
    persistence::{Binding, ForkLedger},
};
use agentsdock_sessions::registry::{Command, Config as RegistryConfig, Registry};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, BufReader};
fn receipt(result: agentsdock_sessions::registry::Result<Value>) -> Value {
    match result {
        Ok(value) => json!({"result":value}),
        Err(failure) => json!({"error":{"status":failure.status,"message":failure.message}}),
    }
}
fn update(value: PendingUpdate) -> Value {
    match value {
        PendingUpdate::Queued => json!({"state":"queued"}),
        PendingUpdate::Closed => json!({"state":"closed"}),
        PendingUpdate::Deferred(value) => json!({"state":"deferred","value":value}),
        PendingUpdate::Applied(value) => json!({"state":"applied","value":value}),
        PendingUpdate::Unchanged(value) => json!({"state":"unchanged","value":value}),
        PendingUpdate::Failed(failure) => {
            json!({"state":"failed","status":failure.status,"message":failure.message})
        }
    }
}
fn kind(value: &Value) -> BorrowKind {
    match value.as_str().unwrap_or("request") {
        "turn" => BorrowKind::Turn,
        "callback" => BorrowKind::Callback,
        "approval" => BorrowKind::Approval,
        "side_chat" => BorrowKind::SideChat,
        "maintenance" => BorrowKind::Maintenance,
        _ => BorrowKind::Request,
    }
}
async fn seed(registry: &Registry, row: Value) -> Result<(), Box<dyn std::error::Error>> {
    let id = row["id"].as_str().ok_or("row id")?.to_owned();
    let command = if registry.snapshot().await?.records.contains_key(&id) {
        Command::Patch {
            id,
            mutation: agentsdock_sessions::Mutation {
                set: row.as_object().ok_or("row")?.clone(),
                remove: vec![],
            },
        }
    } else {
        Command::InsertPrepared(row)
    };
    registry.transact(command, None).await?;
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let setup = agentsdock_contracts::json::parse(&input.next_line().await?.ok_or("setup")?)?;
    let state = PathBuf::from(setup["state"].as_str().ok_or("state")?);
    if !state.join(".native-manager-fixture").is_file() {
        return Err("unmarked native manager state refused".into());
    }
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&state)?);
    let ledger = ForkLedger::open(owner.clone())?;
    let store = Store::new(ledger.clone());
    let registry = Registry::open(owner.clone(), RegistryConfig::default()).await?;
    registry.drain_cleanup().await?;
    let environment = setup["environment"]
        .as_object()
        .ok_or("explicit environment")?
        .iter()
        .map(|(key, value)| {
            Ok((
                key.into(),
                value.as_str().ok_or("environment value")?.into(),
            ))
        })
        .collect::<Result<_, Box<dyn std::error::Error>>>()?;
    let mut config = Config::new(
        PathBuf::from(setup["executable"].as_str().ok_or("executable")?),
        PathBuf::from(setup["cwd"].as_str().ok_or("cwd")?),
        environment,
    );
    config.request_timeout = Duration::from_millis(setup["timeout_ms"].as_u64().unwrap_or(3000));
    if let Some(initialize) = setup.get("initialize") {
        config.initialize = initialize.clone();
    }
    let manager = Manager::new(
        registry.clone(),
        store.clone(),
        Options {
            config,
            default_backend: "codex".into(),
            roots: RolloutRoots {
                sessions: PathBuf::from(setup["rollout_root"].as_str().ok_or("sessions root")?),
                archived: PathBuf::from(
                    setup["archived_rollout_root"]
                        .as_str()
                        .ok_or("archive root")?,
                ),
            },
            generation_limit: setup["generation_limit"].as_u64().unwrap_or(8) as usize,
            operation_limit: setup["operation_limit"].as_u64().unwrap_or(32) as usize,
            session_limit: setup["session_limit"].as_u64().unwrap_or(64) as usize,
        },
    )?;
    let mut leases: BTreeMap<String, Lease> = BTreeMap::new();
    let mut events: BTreeMap<u64, Subscription> = BTreeMap::new();
    let mut opening = BTreeMap::new();
    let mut shutdown = None;
    let mut retirement = None;
    let mut owned: BTreeMap<String, OwnedWork<Value>> = BTreeMap::new();
    let mut run_stops = BTreeMap::new();
    let mut send_receipts: Option<Receipts> = None;
    let mut send_requests: BTreeMap<String, Request> = BTreeMap::new();
    let mut admission_gates = BTreeMap::new();
    let admitted_runs = Arc::new(Mutex::new(BTreeMap::new()));
    let mut owned_gates = BTreeMap::new();
    let mut pending: BTreeMap<String, Pending> = BTreeMap::new();
    println!("{}", json!({"initialized":{"native_manager":true}}));
    io::stdout().flush()?;
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let name = op["name"].as_str().unwrap_or("caller").to_owned();
        let id = op["id"].as_str().unwrap_or("chat").to_owned();
        let result = match op["op"].as_str().unwrap_or("raw") {
            "close" => break,
            "seed" => {
                seed(&registry, op["row"].clone()).await?;
                json!({"result":{}})
            }
            "sessions" => json!({"result":registry.snapshot().await?.records}),
            "inspect_run_recovery" | "reconcile_completed_run" => {
                match if op["op"] == "reconcile_completed_run" {
                    runs::reconcile_completed(&manager, owner.clone(), &id).await
                } else {
                    runs::inspect_recovery(&manager, owner.clone(), &id).await
                } {
                    Ok(runs::RecoveryStatus::Idle) => json!({"result":{"state":"idle"}}),
                    Ok(runs::RecoveryStatus::Unproven) => json!({"result":{"state":"unproven"}}),
                    Ok(runs::RecoveryStatus::Found {
                        run,
                        thread,
                        turn,
                        status,
                    }) => {
                        json!({"result":{"run":run,"thread":thread,"turn":turn,"status":format!("{status:?}")}})
                    }
                    Ok(runs::RecoveryStatus::Recovered { turn }) => {
                        json!({"result":{"state":"recovered","turn":turn}})
                    }
                    Err(failure) => receipt(Err(failure)),
                }
            }
            "begin_admitted_turn" => {
                if send_receipts.is_none() {
                    send_receipts = Some(Receipts::new(owner.clone(), registry.clone(), 32).await?);
                }
                let request = op["request_id"]
                    .as_str()
                    .unwrap_or("request_1234")
                    .to_owned();
                let fingerprint = op["fingerprint"]
                    .as_str()
                    .unwrap_or("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
                let admission = runs::Admission::new(
                    request.clone(),
                    op.get("display")
                        .cloned()
                        .unwrap_or(json!({"prompt":"synthetic prompt","file_ids":[]})),
                    op.get("metadata").cloned().unwrap_or(json!({})),
                )?;
                let prepared = runs::Prepared {
                    run: op["run"].as_str().unwrap_or("fixture-run").to_owned(),
                    thread: op.get("params").cloned().unwrap_or(json!({})),
                    input: op["input"]
                        .as_array()
                        .cloned()
                        .unwrap_or(vec![json!({"type":"text","text":"synthetic prompt"})]),
                    overrides: op.get("overrides").cloned().unwrap_or(json!({})),
                };
                let manager = manager.clone();
                let ownership = owner.clone();
                let session = id.clone();
                let runs = admitted_runs.clone();
                let run_name = name.clone();
                let (release, wait) = tokio::sync::oneshot::channel::<()>();
                let pause = op["pause_acceptance"] == true;
                let stop_before_launch = op["stop_before_launch"] == true;
                let result = send_receipts.as_ref().expect("receipt service").submit(
                    &id,
                    &request,
                    fingerprint,
                    move || async move {
                        let launch = runs::start_observed(
                            &manager,
                            ownership,
                            &session,
                            prepared,
                            admission,
                            move |_, stop| {
                                if stop_before_launch {
                                    stop.request();
                                }
                            },
                        )
                        .await?;
                        runs.lock()
                            .expect("admitted runs")
                            .insert(run_name, (launch.stop, launch.work));
                        let acceptance = launch.accepted.wait().await?;
                        if pause {
                            let _ = wait.await;
                        }
                        Ok(acceptance)
                    },
                );
                match result {
                    Ok(request) => {
                        if pause {
                            admission_gates.insert(name.clone(), release);
                        }
                        send_requests.insert(name, request);
                        json!({"result":{}})
                    }
                    Err(failure) => receipt(Err(failure)),
                }
            }
            "wait_admitted" => receipt(
                send_requests
                    .remove(&name)
                    .ok_or("no send request")?
                    .wait()
                    .await,
            ),
            "release_admitted" => {
                let _ = admission_gates
                    .remove(&name)
                    .ok_or("no admission gate")?
                    .send(());
                json!({"result":{}})
            }
            "drop_admitted" => {
                send_requests.remove(&name);
                json!({"result":{}})
            }
            "stop_admitted" => {
                admitted_runs
                    .lock()
                    .expect("admitted runs")
                    .get(&name)
                    .ok_or("admitted run absent")?
                    .0
                    .request();
                json!({"result":{}})
            }
            "finish_admitted" => {
                let (_, work) = admitted_runs
                    .lock()
                    .expect("admitted runs")
                    .remove(&name)
                    .ok_or("admitted run absent")?;
                receipt(work.wait().await)
            }
            "begin_projected_turn" => {
                let task = runs::start(
                    &manager,
                    owner.clone(),
                    &id,
                    runs::Prepared {
                        run: op["run"].as_str().unwrap_or("fixture-run").to_owned(),
                        thread: op.get("params").cloned().unwrap_or(json!({})),
                        input: op["input"].as_array().ok_or("native input")?.clone(),
                        overrides: op.get("overrides").cloned().unwrap_or(json!({})),
                    },
                )
                .await;
                match task {
                    Ok((stop, task)) => {
                        run_stops.insert(name.clone(), stop);
                        owned.insert(name, task);
                        json!({"result":{}})
                    }
                    Err(e) => receipt(Err(e)),
                }
            }
            "stop_projected_turn" => {
                run_stops.get(&name).ok_or("run control absent")?.request();
                json!({"result":{}})
            }
            "begin_thread_work" => {
                let ledger = ledger.clone();
                let marker = op["marker"].as_str().map(PathBuf::from);
                if marker
                    .as_ref()
                    .is_some_and(|path| !path.starts_with(&state))
                {
                    return Err("thread marker outside fixture state".into());
                }
                let (send, receive) = tokio::sync::oneshot::channel();
                if op["gated"] == true {
                    owned_gates.insert(name.clone(), send);
                } else {
                    let _ = send.send(());
                }
                let params = op.get("params").cloned().unwrap_or(json!({}));
                match manager.start_with_thread(&id, params, move |lease, thread| async move {
                    let result = json!({"thread":thread,"generation":lease.generation(),
                        "pending":ledger.is_pending(&thread),"binding":ledger.binding(&thread).map_err(|_| agentsdock_sessions::registry::Error {
                            status:503,message:"fixture binding read failed".into()
                        })?});
                    if let Some(marker) = marker {
                        let bytes = serde_json::to_vec(&result).expect("fixture result");
                        tokio::task::spawn_blocking(move || std::fs::write(marker, bytes)).await.map_err(|_| agentsdock_sessions::registry::Error {
                            status:503,message:"fixture marker worker stopped".into()
                        })?.map_err(|_| agentsdock_sessions::registry::Error {
                            status:503,message:"fixture marker write failed".into()
                        })?;
                    }
                    let _ = receive.await;
                    Ok(result)
                }).await {
                    Ok(task) => { owned.insert(name, task); json!({"result":{}}) },
                    Err(failure) => receipt(Err(failure)),
                }
            }
            "begin_owned" => {
                let marker = PathBuf::from(op["marker"].as_str().ok_or("marker")?);
                if !marker.starts_with(&state) {
                    return Err("owned marker outside fixture state".into());
                }
                let (send, receive) = tokio::sync::oneshot::channel();
                owned_gates.insert(name.clone(), send);
                owned.insert(
                    name,
                    manager
                        .start_owned(&id, BorrowKind::Turn, move |lease| async move {
                            let _ = receive.await;
                            let generation = lease.generation();
                            lease
                                .runtime()?
                                .client()
                                .request("echo", json!({"owned":true}))
                                .await
                                .map_err(|error| agentsdock_sessions::registry::Error {
                                    status: 503,
                                    message: error.to_string(),
                                })?;
                            std::fs::write(marker, generation.to_string()).map_err(|error| {
                                agentsdock_sessions::registry::Error {
                                    status: 500,
                                    message: error.to_string(),
                                }
                            })?;
                            Ok(json!({"generation":generation}))
                        })
                        .await?,
                );
                json!({"result":{}})
            }
            "release_owned" => {
                owned_gates
                    .remove(&name)
                    .ok_or("no owned gate")?
                    .send(())
                    .map_err(|_| "owned receiver stopped")?;
                json!({"result":{}})
            }
            "drop_owned" => {
                owned.remove(&name);
                json!({"result":{}})
            }
            "finish_owned" => receipt(owned.remove(&name).ok_or("no owned work")?.wait().await),
            "acquire" => match manager.acquire(&id, kind(&op["kind"])).await {
                Ok(lease) => {
                    let generation = lease.generation();
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        events.entry(generation)
                    {
                        slot.insert(lease.runtime()?.client().subscribe(Default::default())?);
                    }
                    leases.insert(name, lease);
                    json!({"result":{"generation":generation}})
                }
                Err(failure) => receipt(Err(failure)),
            },
            "begin_acquire" => {
                let manager = manager.clone();
                let borrow = kind(&op["kind"]);
                opening.insert(
                    name,
                    tokio::spawn(async move { manager.acquire(&id, borrow).await }),
                );
                json!({"result":{}})
            }
            "finish_acquire" => match opening.remove(&name).ok_or("no opening")?.await? {
                Ok(lease) => {
                    let generation = lease.generation();
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        events.entry(generation)
                    {
                        slot.insert(lease.runtime()?.client().subscribe(Default::default())?);
                    }
                    leases.insert(name, lease);
                    json!({"result":{"generation":generation}})
                }
                Err(failure) => receipt(Err(failure)),
            },
            "abort_acquire" => {
                let job = opening.remove(&name).ok_or("no opening")?;
                job.abort();
                let _ = job.await;
                json!({"result":{}})
            }
            "unlease" => {
                leases.remove(&name);
                json!({"result":{}})
            }
            "generation" => json!({"result":leases.get(&name).ok_or("no lease")?.generation()}),
            "start_thread" => {
                let lease = leases.get(&name).ok_or("no lease")?;
                match lease
                    .runtime()?
                    .start_thread(op.get("params").cloned().unwrap_or(json!({})))
                    .await
                {
                    Ok(thread) => json!({"result":thread}),
                    Err(failure) => json!({"error":{"kind":format!("{:?}",failure.kind)}}),
                }
            }
            "resume_thread" => {
                let lease = leases.get(&name).ok_or("no lease")?;
                match lease
                    .runtime()?
                    .resume_thread(
                        op["thread"].as_str().ok_or("thread")?,
                        op.get("params").cloned().unwrap_or(json!({})),
                    )
                    .await
                {
                    Ok(thread) => json!({"result":thread}),
                    Err(failure) => json!({"error":{"kind":format!("{:?}",failure.kind)}}),
                }
            }
            "fork_thread" => {
                let lease = leases.get(&name).ok_or("no lease")?;
                match lease
                    .runtime()?
                    .fork_thread(
                        op["thread"].as_str().ok_or("thread")?,
                        op.get("params").cloned().unwrap_or(json!({})),
                        None,
                    )
                    .await
                {
                    Ok(thread) => {
                        json!({"result":{"pending":ledger.is_pending(&thread),"binding":ledger.binding(&thread)?,"thread":thread}})
                    }
                    Err(failure) => json!({"error":{"kind":format!("{:?}",failure.cause.kind)}}),
                }
            }
            "bind_created" => {
                let lease = leases.get(&name).ok_or("no lease")?;
                let thread = op["thread"].as_str().ok_or("thread")?;
                let row = registry
                    .snapshot()
                    .await?
                    .records
                    .get(&id)
                    .cloned()
                    .ok_or("row")?;
                let scope = if row["codex_provider"] == "custom" {
                    Binding::parse(
                        &json!({"binding":row["codex_provider_binding"],"credential_id":row["codex_provider_revision"]}),
                    )?
                } else {
                    Binding::normal()
                };
                let mut row = (*row).clone();
                row["session_id"] = json!(thread);
                seed(&registry, row).await?;
                ledger
                    .record_created(thread, &scope)
                    .map_err(|_| "native fixture binding creation failed")?;
                let forks = Forks::capture(registry.clone(), ledger.clone(), "codex".into())?;
                assert!(forks.adopt(&id, thread, scope).await?);
                receipt(
                    manager
                        .acknowledge_created_identity(lease)
                        .await
                        .map(|_| json!({})),
                )
            }
            "schedule" => {
                let handle = manager
                    .schedule_pending(&id, op["now"].as_str().unwrap_or("2030-01-01T00:00:00Z"))?;
                pending.insert(name, handle);
                json!({"result":{}})
            }
            "pending_state" => {
                json!({"result":update(pending.get(&name).ok_or("no pending handle")?.current())})
            }
            "pending_changed" => {
                json!({"result":update(pending.get_mut(&name).ok_or("no pending handle")?.changed().await?)})
            }
            "drop_pending" => {
                pending.remove(&name);
                json!({"result":{}})
            }
            "apply" => receipt(manager.apply_pending(&id, "2030-01-01T00:00:00Z").await),
            "retire" => receipt(manager.retire_unused().await.map(|n| json!(n))),
            "begin_retire" => {
                retirement = Some(manager.start_retire()?);
                json!({"result":{}})
            }
            "drop_retire" => {
                retirement.take();
                json!({"result":{}})
            }
            "begin_close" => {
                shutdown = Some(manager.start_close()?);
                json!({"result":{}})
            }
            "drop_close" => {
                shutdown.take();
                json!({"result":{}})
            }
            "manager_close" => receipt(manager.close().await.map(|_| json!({}))),
            "save" | "forget" => {
                let settings = Settings::new(registry.clone(), store.clone(), "codex".into())?;
                let selection = if op["op"] == "forget" {
                    None
                } else {
                    Some(
                        agentsdock_providers::codex::credentials::NewSelection::parse(
                            &op["selection"],
                        )?,
                    )
                };
                receipt(settings.change(selection, true).await)
            }
            "event" => {
                let generation = match op["generation"].as_u64() {
                    Some(generation) => generation,
                    None => leases.get(&name).ok_or("no lease")?.generation(),
                };
                let event = events
                    .get_mut(&generation)
                    .ok_or("no event stream")?
                    .next()
                    .await?;
                json!({"result":&*event.value})
            }
            _ => {
                let lease = leases.get(&name).ok_or("no lease")?;
                match lease
                    .runtime()?
                    .client()
                    .request(
                        op["method"].as_str().ok_or("method")?,
                        op.get("params").cloned().unwrap_or(json!({})),
                    )
                    .await
                {
                    Ok(reply) => json!({"result":reply.value}),
                    Err(failure) => json!({"error":{"kind":format!("{:?}",failure.kind)}}),
                }
            }
        };
        println!("{result}");
        io::stdout().flush()?;
    }
    for (_, job) in opening {
        job.abort();
        let _ = job.await;
    }
    admission_gates.clear();
    manager.close().await?;
    if let Some(receipts) = send_receipts {
        receipts.shutdown().await?;
    }
    registry.shutdown().await?;
    Ok(())
}
