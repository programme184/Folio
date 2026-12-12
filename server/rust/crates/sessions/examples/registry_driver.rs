//! Test-only interpreter-free registry driver. It requires an explicit marker
//! in disposable state and is not a public API or installed command.
use agentsdock_sessions::registry::{Command, Config, Error, Registry, SaveMode};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    sync::Arc,
};
fn invalid() -> Error {
    Error {
        status: 400,
        message: "invalid fixture operation".into(),
    }
}
fn text(value: &Value, key: &str) -> Result<String, Error> {
    value[key].as_str().map(str::to_owned).ok_or_else(invalid)
}
fn optional(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}
async fn execute(registry: &Registry, value: Value) -> Result<Value, Error> {
    let operation = value["op"].as_str().ok_or_else(invalid)?;
    match operation {
        "codex_pending_reason" => {
            let activity =
                serde_json::from_value(value["activity"].clone()).map_err(|_| invalid())?;
            return Ok(json!(
                agentsdock_sessions::provider_settings::pending_reason(
                    &value["session"],
                    &activity
                )
            ));
        }
        "snapshot" => {
            let snapshot = registry.snapshot().await?;
            return Ok(
                json!({"sessions":snapshot.records,"revision":snapshot.revision,"persisted_revision":snapshot.persisted_revision,"durable_revision":snapshot.durable_revision,"writes":snapshot.writes,"last_write_failed":snapshot.last_write_failed,"recovery_required":snapshot.recovery_required,"pending_cleanup":snapshot.pending_cleanup}),
            );
        }
        "drain_cleanup" => return Ok(registry.drain_cleanup().await?.value),
        "recover" => {
            registry.recover().await?;
            return Ok(Value::Null);
        }
        "flush" => {
            registry.flush(value["durable"] == true).await?;
            return Ok(Value::Null);
        }
        "shutdown" => {
            registry.shutdown().await?;
            return Ok(Value::Null);
        }
        _ => (),
    }
    let command = match operation {
        "pin_codex_provider" => Command::PinCodexProvider {
            previous: serde_json::from_value(value["previous"].clone()).map_err(|_| invalid())?,
            default_backend: value["default_backend"].as_str().unwrap_or("codex").into(),
        },
        "stage_codex_provider" => Command::StageCodexProvider {
            previous: serde_json::from_value(value["previous"].clone()).map_err(|_| invalid())?,
            current: serde_json::from_value(value["current"].clone()).map_err(|_| invalid())?,
        },
        "delete_session" => {
            let audits = value["audits"]
                .as_object()
                .ok_or_else(invalid)?
                .iter()
                .map(|(id, observation)| {
                    let normalized = observation["normalized"]
                        .as_array()
                        .ok_or_else(invalid)?
                        .clone();
                    Ok((
                        id.clone(),
                        agentsdock_sessions::deletion::pairs::AuditObservation {
                            stored: observation["stored"].clone(),
                            normalized,
                        },
                    ))
                })
                .collect::<Result<_, Error>>()?;
            Command::Delete {
                id: text(&value, "id")?,
                input: Box::new(agentsdock_sessions::deletion::pairs::Request {
                    audits,
                    audit_ids: value["audit_ids"].as_array().ok_or_else(invalid)?.clone(),
                    now: text(&value, "now")?,
                    audit_limit: 64,
                }),
            }
        }
        "restart_projection" => Command::RestartProjection {
            id: text(&value, "id")?,
            input: Box::new(agentsdock_sessions::recovery::normalize::Request {
                observation: serde_json::from_value(value["observation"].clone())
                    .map_err(|_| invalid())?,
                defaults: value["defaults"].clone(),
                effort_aliases: value["effort_aliases"].clone(),
                efforts: value["efforts"].clone(),
                now: text(&value, "now")?,
            }),
        },
        "grant_fixture" => {
            let mut mutation = agentsdock_sessions::Mutation::default();
            mutation
                .set
                .insert("provider_jobs_access".into(), value["access"].clone());
            Command::Patch {
                id: text(&value, "id")?,
                mutation,
            }
        }
        "insert_prepared" => Command::InsertPrepared(value["session"].clone()),
        "remove_record" => Command::RemoveRecord(text(&value, "id")?),
        "mark_read" => Command::MarkRead {
            id: text(&value, "id")?,
            requested: value.get("requested").cloned(),
            now: text(&value, "now")?,
        },
        "mark_unread" => Command::MarkUnread {
            id: text(&value, "id")?,
            now: text(&value, "now")?,
        },
        "backend_started" => Command::BackendStarted {
            id: text(&value, "id")?,
            backend: text(&value, "backend")?,
            default_backend: "codex".into(),
            now: text(&value, "now")?,
        },
        "repair_order" => Command::RepairOrder,
        "reorder" => Command::Reorder {
            id: text(&value, "id")?,
            direction: optional(&value, "direction"),
            target: optional(&value, "target_id"),
            placement: optional(&value, "placement"),
            folder: optional(&value, "target_folder"),
            now: text(&value, "now")?,
        },
        "adopt_title" => Command::AdoptTitle {
            id: text(&value, "id")?,
            request: value["request"].clone(),
            default_backend: "codex".into(),
            auto_titles_enabled: true,
            shutting_down: false,
            deleting: false,
            now: text(&value, "now")?,
        },
        _ => return Err(invalid()),
    };
    let mode = match value["save"].as_str().unwrap_or("flush") {
        "deferred" => SaveMode::Deferred,
        "flush" => SaveMode::Flush,
        "durable" => SaveMode::Durable,
        _ => return Err(invalid()),
    };
    let receipt = if value["transaction"] == true {
        registry
            .transact(command, value["expected_revision"].as_u64())
            .await?
    } else {
        registry
            .apply(command, value["expected_revision"].as_u64(), mode)
            .await?
    };
    Ok(json!({"revision":receipt.revision,"result":receipt.value}))
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let state = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("explicit fixture state required")?,
    );
    if !state.join(".native-registry-fixture").is_file() {
        return Err("refusing unmarked state".into());
    }
    let ownership = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&state)?);
    let registry = Registry::open(ownership, Config::default()).await?;
    let (send, mut receive) = tokio::sync::mpsc::channel(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if send.blocking_send(line).is_err() {
                break;
            }
        }
    });
    while let Some(line) = receive.recv().await {
        let input = agentsdock_contracts::json::parse(&line?);
        let stop = input.as_ref().is_ok_and(|v| v["op"] == "shutdown");
        let output = match input {
            Ok(value) => execute(&registry, value).await,
            Err(error) => Err(Error {
                status: 400,
                message: error.to_string(),
            }),
        };
        println!(
            "{}",
            match output {
                Ok(value) => json!({"ok":value}),
                Err(error) => json!({"error":{"status":error.status,"message":error.message}}),
            }
        );
        std::io::stdout().flush()?;
        if stop {
            return Ok(());
        }
    }
    registry.shutdown().await?;
    Ok(())
}
