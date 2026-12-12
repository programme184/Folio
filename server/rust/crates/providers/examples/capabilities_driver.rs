//! Fixture-only private capability metadata and exact legacy projection.
use agentsdock_providers::codex::credentials::{
    self, NewSelection, Store,
    capabilities::{self, Subject},
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead},
    path::Path,
    sync::Arc,
};
fn subject(store: &Store, op: &Value) -> credentials::Result<Option<Subject>> {
    let subject = if op["unsaved"].is_object() {
        Some(Subject::unsaved(&NewSelection::parse(&op["unsaved"])?))
    } else {
        store
            .selection(op["revision"].as_str())?
            .as_ref()
            .map(Subject::saved)
    };
    subject
        .map(|subject| {
            if op.get("model").is_some() {
                subject.with_model(op["model"].as_str())
            } else {
                Ok(subject)
            }
        })
        .transpose()
}
fn bad() -> credentials::Error {
    credentials::Error {
        status: 400,
        message: "invalid fixture operation",
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let input = agentsdock_contracts::json::parse(&line)?;
    if input["op"] == "policy" {
        println!("{}", capabilities::model_capability(&input["value"]));
        return Ok(());
    }
    let root = Path::new(input["state"].as_str().ok_or("state")?);
    if !root.join(".native-capabilities-fixture").is_file() {
        return Err("refusing unmarked state".into());
    }
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(root)?);
    let ledger = agentsdock_providers::codex::persistence::ForkLedger::open(owner)?;
    let mut store = Store::new(ledger.clone());
    let mut result = Vec::new();
    for op in input["operations"].as_array().ok_or("operations")? {
        let value: credentials::Result<Value> = async {
            match op["op"].as_str().unwrap_or("") {
                "restart" => {
                    store = Store::new(ledger.clone());
                    Ok(Value::Null)
                }
                "save" => Ok(json!(store.save(
                    NewSelection::parse(&op["selection"])?,
                    op["verified"] == true
                )?)),
                "reset" => {
                    store.reset()?;
                    Ok(Value::Null)
                }
                "cached" | "options" => {
                    let subject = subject(&store, op)?;
                    let catalog = store
                        .cached_catalog(subject.as_ref(), op["now"].as_f64().unwrap_or(1000.0))?;
                    if op["op"] == "options" {
                        Ok(capabilities::runtime_options(
                            subject
                                .as_ref()
                                .and_then(|_| op["requested_model"].as_str()),
                            &catalog,
                            &op["effort"],
                        ))
                    } else {
                        Ok(catalog)
                    }
                }
                "catalog" => {
                    store.record_catalog(
                        &subject(&store, op)?.ok_or_else(bad)?,
                        &op["catalog"],
                        op["now"].as_f64().unwrap_or(1000.0),
                    )?;
                    Ok(Value::Null)
                }
                "discover" => {
                    use agentsdock_providers::endpoint::{
                        Authentication, Protocol, Service, Target,
                    };
                    let target = Target::new(
                        NewSelection::parse(&op["selection"])?,
                        Protocol::Responses,
                        Authentication::Bearer,
                    )
                    .map_err(|_| bad())?;
                    let subject = subject(&store, op)?.ok_or_else(bad)?;
                    let service = Service::new(1).map_err(|_| bad())?;
                    let catalog = service
                        .discover(target)
                        .map_err(|_| bad())?
                        .wait()
                        .await
                        .map_err(|_| bad())?;
                    service.shutdown().await.map_err(|_| bad())?;
                    store.record_catalog(
                        &subject,
                        &catalog,
                        op["now"].as_f64().unwrap_or(1000.0),
                    )?;
                    Ok(catalog)
                }
                "observe" => {
                    store.fixture_observation(
                        &subject(&store, op)?.ok_or_else(bad)?,
                        &op["capability"],
                    )?;
                    Ok(Value::Null)
                }
                "probe" => {
                    let selected = NewSelection::parse(&op["selection"])?;
                    let subject = subject(&store, op)?.ok_or_else(bad)?;
                    let service =
                        agentsdock_providers::codex::probe::Service::new(1).map_err(|_| bad())?;
                    let env = op["environment"]
                        .as_object()
                        .ok_or_else(bad)?
                        .iter()
                        .map(|(key, value)| {
                            Ok((key.into(), value.as_str().ok_or_else(bad)?.into()))
                        })
                        .collect::<credentials::Result<std::collections::BTreeMap<_, _>>>()?;
                    let probe = service
                        .start(
                            agentsdock_providers::codex::probe::Spec {
                                executable: op["executable"].as_str().ok_or_else(bad)?.into(),
                                workspace: op["workspace"].as_str().ok_or_else(bad)?.into(),
                                environment: env,
                            },
                            selected,
                        )
                        .map_err(|_| bad())?;
                    let report = probe.wait().await.map_err(|_| bad())?;
                    service.shutdown().await.map_err(|_| bad())?;
                    let owned = store.clone();
                    tokio::task::spawn_blocking(move || {
                        owned.record_probe(&subject, &report)?;
                        Ok::<_, credentials::Error>(report.public().clone())
                    })
                    .await
                    .map_err(|_| bad())?
                }
                _ => Err(bad()),
            }
        }
        .await;
        result.push(match value {
            Ok(value) => json!({"result":value}),
            Err(error) => json!({"error":error.message,"status":error.status}),
        });
    }
    println!("{}", json!(result));
    Ok(())
}
