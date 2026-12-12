//! Fixture-only real SDK/registry/fork application boundary.
#[cfg(unix)]
mod fixture {
    use agentsdock_execution::codex::{Forks, NativeRetirement, Settings};
    use agentsdock_lifecycle::ProcessOwnership;
    use agentsdock_providers::codex::{
        Client, Config,
        persistence::{Binding, ForkLedger, RuntimePersistence},
        runtime::{Options, Runtime},
    };
    use agentsdock_sessions::{
        Mutation,
        registry::{Command, Config as RegistryConfig, Error, Registry},
    };
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, error::Error as StdError, path::PathBuf, sync::Arc};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    type Result<T> = std::result::Result<T, Box<dyn StdError>>;
    fn config(setup: &Value) -> Result<Config> {
        let env = setup["environment"]
            .as_object()
            .ok_or("complete environment required")?
            .iter()
            .map(|(k, v)| Ok((k.into(), v.as_str().ok_or("environment value")?.into())))
            .collect::<Result<BTreeMap<_, _>>>()?;
        Ok(Config::new(
            PathBuf::from(setup["executable"].as_str().ok_or("executable")?),
            PathBuf::from(setup["cwd"].as_str().ok_or("cwd")?),
            env,
        ))
    }
    async fn emit(value: Value) -> Result<()> {
        let mut output = tokio::io::stdout();
        output.write_all(format!("{value}\n").as_bytes()).await?;
        output.flush().await?;
        Ok(())
    }
    fn sdk(error: agentsdock_providers::codex::Error) -> Error {
        Error {
            status: 503,
            message: format!("native {:?}", error.kind),
        }
    }
    pub async fn run() -> Result<()> {
        let mut input = BufReader::new(tokio::io::stdin()).lines();
        let setup: Value = serde_json::from_str(&input.next_line().await?.ok_or("setup")?)?;
        let owner = Arc::new(ProcessOwnership::acquire(std::path::Path::new(
            setup["state_dir"].as_str().ok_or("state_dir")?,
        ))?);
        let ledger = ForkLedger::open(owner.clone())?;
        let registry = Registry::open(owner, RegistryConfig::default()).await?;
        let forks = Forks::capture(registry.clone(), ledger.clone(), "codex".into())?;
        let scope = setup
            .get("binding")
            .map(Binding::parse)
            .transpose()?
            .unwrap_or_else(Binding::normal);
        let credentials = agentsdock_providers::codex::credentials::Store::new(ledger.clone());
        let settings = Settings::new(registry.clone(), credentials.clone(), "codex".into())?;
        settings.recover().await?;
        let client_config = if setup["credentials"] == true {
            credentials.for_binding(&scope)?.configure(config(&setup)?)
        } else {
            config(&setup)?
        };
        let client = Client::start(client_config).await?;
        let runtime = Runtime::attach(
            client,
            Options {
                protected_environment_keys: if setup["credentials"] == true {
                    agentsdock_providers::codex::credentials::PROTECTED_ENVIRONMENT_KEYS
                        .iter()
                        .map(|key| (*key).into())
                        .collect()
                } else {
                    vec![]
                },
                fork_persistence: Some(Arc::new(RuntimePersistence::new(
                    ledger.clone(),
                    scope.clone(),
                ))),
                ..Options::default()
            },
        )?;
        emit(json!({"initialized":runtime.client().initialize_result()})).await?;
        let mut live_turns = BTreeMap::new();
        while let Some(line) = input.next_line().await? {
            let op: Value = serde_json::from_str(&line)?;
            let thread = op["thread"].as_str().unwrap_or("");
            if op["op"] == "close" {
                break;
            }
            let result: std::result::Result<Value, Error> = async {
                Ok(match op["op"].as_str().unwrap_or("") {
                    "settings_change" => {
                        let input = if op["selection"].is_null() {
                            None
                        } else {
                            Some(
                                agentsdock_providers::codex::credentials::NewSelection::parse(
                                    &op["selection"],
                                )
                                .map_err(|failure| Error {
                                    status: failure.status,
                                    message: failure.message.into(),
                                })?,
                            )
                        };
                        settings.change(input, false).await?
                    }
                    "sessions" => json!(registry.snapshot().await?.records),
                    "turn_start" => {
                        if live_turns.contains_key(thread) {
                            return Err(Error {
                                status: 409,
                                message: "fixture turn already owned".into(),
                            });
                        }
                        let turn = runtime
                            .begin_turn(
                                thread,
                                op["input"].as_array().cloned().unwrap_or_default(),
                                json!({}),
                                false,
                                None,
                            )
                            .map_err(sdk)?
                            .accept()
                            .await
                            .map_err(sdk)?;
                        let id = turn.snapshot().map_err(sdk)?.initial_turn_id;
                        live_turns.insert(thread.to_owned(), turn);
                        json!({"turn":id})
                    }
                    "turn_finish" => {
                        let turn = live_turns.remove(thread).ok_or_else(|| Error {
                            status: 404,
                            message: "fixture turn not owned".into(),
                        })?;
                        let mut events = vec![];
                        loop {
                            let event = turn.next().await.map_err(sdk)?;
                            let done = event.value["method"] == "turn/completed";
                            events.push((*event.value).clone());
                            if done {
                                break;
                            }
                        }
                        let id = turn.snapshot().map_err(sdk)?.initial_turn_id;
                        turn.close();
                        json!({"turn":id,"events":events})
                    }
                    "start" => {
                        let id = runtime
                            .start_thread(op["params"].clone())
                            .await
                            .map_err(sdk)?;
                        if setup["credentials"] == true {
                            ledger.record_created(&id, &scope).map_err(|_| Error {
                                status: 503,
                                message: "fixture source binding".into(),
                            })?;
                            ledger.resolve(&id, &scope).map_err(|_| Error {
                                status: 503,
                                message: "fixture source binding acknowledgement".into(),
                            })?;
                        }
                        json!(id)
                    }
                    "turn" => {
                        let turn = runtime
                            .begin_turn(
                                thread,
                                op["input"].as_array().cloned().unwrap_or_default(),
                                json!({}),
                                false,
                                None,
                            )
                            .map_err(sdk)?
                            .accept()
                            .await
                            .map_err(sdk)?;
                        let mut events = vec![];
                        loop {
                            let event = turn.next().await.map_err(sdk)?;
                            let done = event.value["method"] == "turn/completed";
                            events.push((*event.value).clone());
                            if done {
                                break;
                            }
                        }
                        let snapshot = turn.snapshot().map_err(sdk)?;
                        turn.close();
                        json!({"turn":snapshot.initial_turn_id,"events":events})
                    }
                    "fork" => json!(
                        runtime
                            .fork_thread(thread, op["params"].clone(), op["turn"].as_str())
                            .await
                            .map_err(|error| sdk(error.cause))?
                    ),
                    "read" => runtime.read_thread(thread, true).await.map_err(sdk)?,
                    "resume" => json!(
                        runtime
                            .resume_thread(thread, op["params"].clone())
                            .await
                            .map_err(sdk)?
                    ),
                    // Fault fixture: remote effect without its local ack.
                    "delete_before_ack" => {
                        runtime
                            .client()
                            .request("thread/delete", json!({"threadId":thread}))
                            .await
                            .map_err(sdk)?
                            .value
                    }
                    "ledger" => {
                        json!({"pending":*ledger.pending(),"startup":*forks.startup_pending()})
                    }
                    "save" => {
                        registry
                            .transact(Command::InsertPrepared(op["row"].clone()), None)
                            .await?;
                        json!(true)
                    }
                    "finish" => {
                        let mut mutation = Mutation::default();
                        mutation.remove.push("_fork_initializing");
                        registry
                            .transact(
                                Command::Patch {
                                    id: op["session"].as_str().unwrap_or("").into(),
                                    mutation,
                                },
                                None,
                            )
                            .await?;
                        json!(true)
                    }
                    "adopt" => json!(
                        forks
                            .adopt(op["session"].as_str().unwrap_or(""), thread, scope.clone())
                            .await?
                    ),
                    "preserve" => json!(forks.preserve_owned(thread).await?),
                    "recover_from_store" => json!(format!(
                        "{:?}",
                        forks
                            .recover_from_store(
                                thread,
                                credentials.clone(),
                                config(&setup).map_err(|_| Error {
                                    status: 500,
                                    message: "fixture config".into()
                                })?
                            )
                            .await?
                    )),
                    "recover" => {
                        let binding = op
                            .get("binding")
                            .map(Binding::parse)
                            .transpose()
                            .map_err(|_| Error {
                                status: 400,
                                message: "binding".into(),
                            })?
                            .unwrap_or_else(|| scope.clone());
                        let recovery = Arc::new(
                            NativeRetirement::start(
                                config(&setup).map_err(|_| Error {
                                    status: 500,
                                    message: "config".into(),
                                })?,
                                binding,
                            )
                            .await?,
                        );
                        let outcome = forks.recover(thread, recovery.clone()).await;
                        recovery.close().await;
                        json!(format!("{:?}", outcome?))
                    }
                    _ => {
                        return Err(Error {
                            status: 400,
                            message: "unknown fixture operation".into(),
                        });
                    }
                })
            }
            .await;
            emit(match result {
                Ok(result) => json!({"result":result}),
                Err(error) => json!({"status":error.status,"error":error.message}),
            })
            .await?;
        }
        runtime.close().await;
        registry.shutdown().await?;
        Ok(())
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    fixture::run().await?;
    #[cfg(not(unix))]
    return Err("Unix process fences required".into());
    Ok(())
}
