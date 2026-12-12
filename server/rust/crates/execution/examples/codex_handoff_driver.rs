//! Explicitly marked isolated state only. No SDK discovery or live app access.
use agentsdock_execution::codex::{Handoff, HandoffStage};
use agentsdock_providers::codex::{credentials::Store, persistence::ForkLedger};
use agentsdock_sessions::{
    provider_settings::Activity,
    registry::{Config, Registry},
};
use serde_json::json;
use std::{
    io::{self, BufRead, Write},
    path::Path,
    sync::{Arc, Condvar, Mutex},
};
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let input = agentsdock_contracts::json::parse(&line)?;
    let root = Path::new(input["state"].as_str().ok_or("state")?);
    if !root.join(".native-handoff-fixture").is_file() {
        return Err("unmarked state refused".into());
    }
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(root)?);
    let ledger = ForkLedger::open(owner.clone())?;
    let store = Store::new(ledger);
    let registry = Registry::open(owner, Config::default()).await?;
    registry.drain_cleanup().await?;
    let mut handoff = Handoff::new(registry.clone(), store.clone(), "codex".into())?;
    if let Some(pause) = input["pause"].as_str() {
        let pause = pause.to_owned();
        handoff = handoff.with_fixture_hook(Arc::new(move |stage| {
            if format!("{stage:?}") == pause {
                println!("{}", json!({"stage":pause}));
                io::stdout().flush().expect("checkpoint receipt");
                let mut line = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .expect("checkpoint release");
            }
        }));
    }
    let id = input["id"].as_str().unwrap_or("chat").to_owned();
    let now = input["now"]
        .as_str()
        .unwrap_or("2030-01-01T00:00:00Z")
        .to_owned();
    let result = if input["op"] == "recover" {
        handoff.recover().await
    } else if input["op"] == "cancel" {
        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let notify = entered.clone();
        let wait = gate.clone();
        handoff = handoff.with_fixture_hook(Arc::new(move |stage| {
            if matches!(stage, HandoffStage::Decision) {
                notify.notify_one();
                let (lock, condition) = &*wait;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = condition.wait(released).unwrap();
                }
            }
        }));
        let task = tokio::spawn(async move {
            handoff
                .commit_released(&id, &now, Activity::default())
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified()).await?;
        task.abort();
        let _ = task.await;
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        registry.flush(true).await?;
        Ok(json!({"caller_cancelled":true}))
    } else {
        let activity = serde_json::from_value(input.get("activity").cloned().unwrap_or(json!({})))?;
        handoff.commit_released(&id, &now, activity).await
    };
    let output = match result {
        Ok(result) => {
            json!({"result":result,"sessions":registry.snapshot().await?.records,"pending":store.pending_handoff()?.is_some()})
        }
        Err(error) => json!({"error":{"status":error.status,"message":error.message}}),
    };
    registry.shutdown().await?;
    println!("{output}");
    Ok(())
}
