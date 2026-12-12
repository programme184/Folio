//! Test-only typed ownership harness. No installed application control API.
use agentsdock_providers::codex::{
    Client, Config, Error, Scope,
    runtime::{GoalPatch, Options, Runtime, TurnSnapshot},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap, error::Error as StdError, path::PathBuf, sync::Arc, time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
fn snapshot(value: TurnSnapshot) -> Value {
    json!({"thread_id":value.thread_id,"turn_id":value.turn_id,"initial_turn_id":value.initial_turn_id,"completed":value.completed,"closed":value.closed,"retained":value.retained,"delivery":format!("{:?}",value.delivery)})
}
async fn emit(value: Value) -> Result<(), Box<dyn StdError>> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    let mut output = tokio::io::stdout();
    output.write_all(&bytes).await?;
    output.flush().await?;
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn StdError>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let setup = agentsdock_contracts::json::parse(
        &input.next_line().await?.ok_or("missing configuration")?,
    )?;
    let environment = setup["environment"]
        .as_object()
        .ok_or("missing complete environment")?
        .iter()
        .map(|(key, value)| {
            Ok((
                key.into(),
                value.as_str().ok_or("invalid environment")?.into(),
            ))
        })
        .collect::<Result<_, Box<dyn StdError>>>()?;
    let mut config = Config::new(
        PathBuf::from(setup["executable"].as_str().ok_or("missing executable")?),
        PathBuf::from(setup["cwd"].as_str().ok_or("missing cwd")?),
        environment,
    );
    if let Some(ms) = setup["timeout_ms"].as_u64() {
        config.request_timeout = Duration::from_millis(ms);
    }
    if let Some(args) = setup["args"].as_array() {
        config.app_server_args = args
            .iter()
            .map(|arg| {
                arg.as_str()
                    .ok_or("invalid provider argument")
                    .map(Into::into)
            })
            .collect::<Result<_, _>>()?;
    }
    let mut options = Options::default();
    if let Some(ms) = setup["lifecycle_timeout_ms"].as_u64() {
        options.lifecycle_timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = setup["fork_cleanup_grace_ms"].as_u64() {
        options.fork_cleanup_grace = Duration::from_millis(ms);
    }
    if let Some(keys) = setup["protected_environment_keys"].as_array() {
        options.protected_environment_keys = keys
            .iter()
            .map(|v| v.as_str().ok_or("invalid protected key").map(str::to_owned))
            .collect::<Result<_, _>>()?;
    }
    #[cfg(unix)]
    let provider_store = if let Some(state) = setup["provider_state_dir"].as_str() {
        use agentsdock_providers::codex::{
            credentials::{PROTECTED_ENVIRONMENT_KEYS, Store},
            persistence::ForkLedger,
        };
        let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(
            std::path::Path::new(state),
        )?);
        let store = Store::new(ForkLedger::open(owner)?);
        let selected = store.for_thread(
            setup["provider_thread_id"]
                .as_str()
                .ok_or("explicit provider thread")?,
            true,
        )?;
        if let Some(selection) = selected.selection() {
            config = selection.configure(config);
        }
        options.protected_environment_keys.extend(
            PROTECTED_ENVIRONMENT_KEYS
                .iter()
                .map(|key| (*key).to_owned()),
        );
        Some(store)
    } else {
        None
    };
    #[cfg(unix)]
    let fork_ledger = if let Some(state) = setup["fork_state_dir"].as_str() {
        use agentsdock_providers::codex::persistence::{Binding, ForkLedger, RuntimePersistence};
        let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(
            std::path::Path::new(state),
        )?);
        let ledger = ForkLedger::open(owner)?;
        let binding = setup
            .get("fork_binding")
            .map(Binding::parse)
            .transpose()?
            .unwrap_or_else(Binding::normal);
        options.fork_persistence = Some(Arc::new(RuntimePersistence::new(ledger.clone(), binding)));
        Some(ledger)
    } else {
        None
    };
    let client = Client::start(config).await?;
    let runtime = Runtime::attach(client, options)?;
    emit(json!({"initialized":runtime.client().initialize_result()})).await?;
    let mut turns = BTreeMap::new();
    let mut forks = BTreeMap::new();
    let mut subscriptions = BTreeMap::new();
    let mut archives = BTreeMap::new();
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let params = op.get("params").cloned().unwrap_or_else(|| json!({}));
        let thread = op["thread"].as_str().unwrap_or("");
        let name = op["name"].as_str().unwrap_or("turn");
        if op["op"] == "close" {
            break;
        }
        let result: Result<Value, Error> = async {
            Ok(match op["op"].as_str().unwrap_or("raw") {
                "subscribe"=>{subscriptions.insert(name.to_owned(),runtime.client().subscribe(Scope::default())?);json!({})},
                "next_notification"=>{let event=subscriptions.get_mut(name).expect("named subscription").next().await?;json!({"sequence":event.sequence,"notification":&*event.value})},
                "thread_fork"=>match runtime.fork_thread(thread,params,op["last_turn_id"].as_str()).await {Ok(id)=>json!(id),Err(error)=>return Ok(json!({"fork_failure":{"kind":format!("{:?}",error.cause.kind),"request_sent":error.cause.request_sent(),"safe_to_retry":error.cause.safe_to_retry(),"unretired":error.unretired_thread_ids}}))},
                "fork_begin"=>{forks.insert(name.to_owned(),runtime.begin_fork(thread,params,op["last_turn_id"].as_str())?);json!({})},
                "fork_cancel"=>{if let Some(fork)=forks.remove(name){match fork.cancel_and_wait().await{Ok(id)=>json!(id),Err(error)=>json!({"fork_failure":{"kind":format!("{:?}",error.cause.kind),"request_sent":error.cause.request_sent(),"unretired":error.unretired_thread_ids}})}}else{json!(null)}},
                "fork_drain"=>{runtime.drain_forks().await;json!({})},
                #[cfg(unix)]
                "fork_ledger"=>json!({"pending":fork_ledger.as_ref().map(|s|s.pending().iter().cloned().collect::<Vec<_>>()),"quarantined":fork_ledger.as_ref().map(|s|s.is_quarantined())}),
                "fork_pending"=>json!(runtime.pending_fork_cleanup().into_iter().map(|r|json!({"threadId":r.thread_id,"sourceThreadId":r.source_thread_id})).collect::<Vec<_>>()),
                "fork_retry"=>json!(runtime.retry_fork_cleanup(thread).await?),
                "thread_start" => json!(runtime.start_thread(params).await?),
                "thread_resume" => json!(runtime.resume_thread(thread, params).await?),
                "thread_read" => {
                    runtime
                        .read_thread(thread, op["include_turns"] == true)
                        .await?
                }
                "thread_unsubscribe" => json!(runtime.unsubscribe_thread(thread).await?),
                "loaded_list"=>json!(runtime.list_loaded_threads().await?),
                "descendants"=>json!(runtime.list_descendant_threads(thread,op["page_size"].as_u64().unwrap_or(100)).await?),
                "turns_list"=>json!(runtime.list_turns(thread,op["limit"].as_u64().unwrap_or(4),op["items_view"].as_str().unwrap_or("full"),op["sort_direction"].as_str().unwrap_or("desc")).await?),
                "permission_profiles"=>json!(runtime.list_permission_profiles(op["cwd"].as_str(),op["page_size"].as_u64()).await?),
                "background_terminals"=>json!(runtime.list_background_terminals(thread,op["page_size"].as_u64()).await?),
                "terminal_terminate"=>json!(runtime.terminate_background_terminal(thread,op["process_id"].as_str().unwrap_or("")).await?),
                "terminal_clean"=>{runtime.clean_background_terminals(thread).await?;json!(null)},
                "thread_archive"=>{runtime.archive_thread(thread).await?;json!(null)},
                "archive_begin"=>{let runtime=runtime.clone();let thread=thread.to_owned();archives.insert(name.to_owned(),tokio::spawn(async move {runtime.archive_thread(&thread).await}));json!(null)},
                "archive_finish"=>{archives.remove(name).expect("named archive").await.expect("archive task")?;json!(null)},
                "thread_unarchive"=>{runtime.unarchive_thread(thread).await?;json!(null)},
                "thread_delete" => {
                    runtime.delete_thread(thread).await?;
                    json!({})
                }
                "thread_compact" => {
                    runtime.compact_thread(thread).await?;
                    json!({})
                }
                "thread_rollback" => {
                    runtime
                        .rollback_thread(thread, op["num_turns"].as_u64().unwrap_or(0))
                        .await?
                }
                "goal_set" => {
                    runtime
                        .set_goal(
                            thread,
                            GoalPatch {
                                objective: params.get("objective").cloned(),
                                status: params.get("status").cloned(),
                                token_budget: params.get("tokenBudget").cloned(),
                            },
                        )
                        .await?
                }
                "goal_get" => runtime.get_goal(thread).await?.unwrap_or(Value::Null),
                "goal_clear" => json!(runtime.clear_goal(thread).await?),
                "begin_turn" => {
                    let admission = runtime.begin_turn(
                        thread,
                        op["input"].as_array().cloned().unwrap_or_default(),
                        op.get("overrides").cloned().unwrap_or_else(|| json!({})),
                        op["retained"] == true,
                        op["timeout_ms"].as_u64().map(Duration::from_millis),
                    )?;
                    let state = snapshot(admission.turn().snapshot()?);
                    turns.insert(name.to_owned(), admission);
                    state
                }
                "accept_turn" => snapshot(
                    turns
                        .get_mut(name)
                        .expect("named turn")
                        .accept()
                        .await?
                        .snapshot()?,
                ),
                "turn_snapshot" => {
                    snapshot(turns.get(name).expect("named turn").turn().snapshot()?)
                }
                "turn_next" => {
                    let event = turns.get(name).expect("named turn").turn().next().await?;
                    json!({"sequence":event.sequence,"notification":&*event.value})
                }
                "turn_steer" => {
                    let (id, watermark) = turns
                        .get(name)
                        .expect("named turn")
                        .turn()
                        .steer(
                            op["input"].as_array().cloned().unwrap_or_default(),
                            op["message_id"].as_str(),
                            None,
                        )
                        .await?;
                    json!({"turn_id":id,"watermark":watermark})
                }
                "turn_interrupt" => {
                    turns
                        .get(name)
                        .expect("named turn")
                        .turn()
                        .interrupt()
                        .await?;
                    json!({})
                }
                "turn_continue" => json!(
                    turns
                        .get(name)
                        .expect("named turn")
                        .turn()
                        .continue_after_subagents(
                            op["message_id"].as_str(),
                            op.get("metadata").cloned(),
                            Arc::new(|| true)
                        )
                        .await?
                ),
                "turn_close" => {
                    if let Some(turn) = turns.remove(name) {
                        turn.turn().close();
                    }
                    json!({})
                }
                "cached_name" => json!(runtime.cached_thread_name(thread)),
                "loaded" => json!(runtime.is_thread_loaded(thread)),
                _ => {
                    runtime
                        .client()
                        .request(op["method"].as_str().unwrap_or(""), params)
                        .await?
                        .value
                }
            })
        }
        .await;
        let response = match result {
            Ok(value) => json!({"result":value}),
            Err(error) => {
                json!({"error":error.message,"kind":format!("{:?}",error.kind),"request_sent":error.request_sent(),"safe_to_retry":error.safe_to_retry(),"upstream":error.upstream})
            }
        };
        emit(response).await?;
    }
    for (_, turn) in turns {
        turn.turn().close();
    }
    drop(forks);
    runtime.close().await;
    #[cfg(unix)]
    drop(provider_store);
    for (_, archive) in archives {
        let _ = archive.await;
    }
    emit(json!({"closed":true})).await?;
    Ok(())
}
