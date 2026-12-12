//! Owned private application fixture. No SDK discovery or installed app access.
use agentsdock_execution::codex::Settings;
use agentsdock_providers::codex::{
    credentials::{NewSelection, Store},
    persistence::ForkLedger,
};
use agentsdock_sessions::registry::{Config, Registry};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::Path,
    sync::Arc,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let input: Value = serde_json::from_str(&line)?;
    let root = Path::new(input["state"].as_str().ok_or("explicit state required")?);
    if !root.join(".native-settings-fixture").is_file() {
        return Err("refusing unmarked state".into());
    }
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(root)?);
    let ledger = ForkLedger::open(owner.clone())?;
    if let Some(pause) = input["pause"]
        .as_str()
        .and_then(|value| value.strip_prefix("core-"))
    {
        let pause = pause.to_owned();
        ledger.fixture_settings_hook(Some(Arc::new(move |stage| {
            if format!("{stage:?}") == pause {
                println!("{}", json!({"stage":format!("core-{pause}")}));
                io::stdout().flush().expect("core checkpoint receipt");
                let mut release = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut release)
                    .expect("core checkpoint release");
            }
        })));
    }
    let store = Store::new(ledger);
    let registry = Registry::open(owner, Config::default()).await?;
    registry.drain_cleanup().await?;
    let mut settings = Settings::new(registry.clone(), store.clone(), "codex".into())?;
    if let Some(pause) = input["pause"].as_str() {
        let pause = pause.to_owned();
        settings = settings.with_fixture_hook(Arc::new(move |stage| {
            if format!("{stage:?}") == pause {
                println!("{}", json!({"stage":pause}));
                io::stdout().flush().expect("checkpoint receipt");
                let mut release = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut release)
                    .expect("checkpoint release");
            }
        }));
    }
    let result = if input["op"] == "change" {
        settings.recover().await?;
        let selected = if input["selection"].is_null() {
            None
        } else {
            Some(NewSelection::parse(&input["selection"])?)
        };
        settings.change(selected, input["verified"] == true).await
    } else if input["op"] == "credential_change" {
        use agentsdock_providers::endpoint::{Authentication, Protocol, Service, Target};
        settings.recover().await?;
        let service = Service::new(1)?;
        let report = service
            .check_credentials(Target::new(
                NewSelection::parse(&input["selection"])?,
                Protocol::Responses,
                Authentication::Bearer,
            )?)?
            .wait()
            .await?;
        service.shutdown().await?;
        settings
            .credential_checked_change(
                NewSelection::parse(
                    input
                        .get("persist_selection")
                        .unwrap_or(&input["selection"]),
                )?,
                &report,
            )
            .await
    } else if input["op"] == "probe_change" {
        settings.recover().await?;
        let service = agentsdock_providers::codex::probe::Service::new(1)?;
        let environment = input["environment"]
            .as_object()
            .ok_or("environment")?
            .iter()
            .map(|(key, value)| {
                Ok((
                    key.into(),
                    value.as_str().ok_or("environment value")?.into(),
                ))
            })
            .collect::<Result<std::collections::BTreeMap<_, _>, Box<dyn std::error::Error>>>()?;
        let report = service
            .start(
                agentsdock_providers::codex::probe::Spec {
                    executable: input["executable"].as_str().ok_or("executable")?.into(),
                    workspace: input["workspace"].as_str().ok_or("workspace")?.into(),
                    environment,
                },
                NewSelection::parse(&input["selection"])?,
            )?
            .wait()
            .await?;
        service.shutdown().await?;
        settings
            .verified_change(
                NewSelection::parse(
                    input
                        .get("persist_selection")
                        .unwrap_or(&input["selection"]),
                )?,
                &report,
            )
            .await
    } else {
        settings.recover().await
    };
    let output = match result {
        Ok(result) => json!({"result":result,"sessions":registry.snapshot().await?.records,
            "selection":store.selection(None)?.map(|selected|selected.public()),"pending":store.pending_change()?.is_some()}),
        Err(error) => json!({"error":{"status":error.status,"message":error.message}}),
    };
    registry.shutdown().await?;
    println!("{output}");
    Ok(())
}
