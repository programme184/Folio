//! Test-only abrupt-process fixture. Never accepts unmarked application state.
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_sessions::{
    Mutation,
    application_events::Store,
    registry::{Command, Config, Registry},
};
use serde_json::json;
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::Arc,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3
        || !["create", "switch"].contains(&args[1].as_str())
        || !["prepared", "committed"].contains(&args[2].as_str())
    {
        return Err("expected marked state, create|switch, prepared|committed".into());
    }
    let state = PathBuf::from(&args[0]);
    if !state.join(".native-registry-fixture").is_file() {
        return Err("refusing unmarked fixture".into());
    }
    let owner = Arc::new(ProcessOwnership::acquire(&state)?);
    let registry = Registry::open(owner, Config::default()).await?;
    let snapshot = registry.snapshot().await?;
    let store = Store::open(&state)?;
    let (after, event, command) = if args[1] == "create" {
        let row = json!({"id":"fixture","backend":"codex","title":"New chat","sort_order":1000,
            "latest_event_seq":1,"latest_event_type":"session_created"});
        let event = json!({"seq":1,"session_id":"fixture","type":"session_created"});
        (row.clone(), event, Command::InsertPrepared(row))
    } else {
        let mut row = snapshot
            .records
            .get("fixture")
            .ok_or("missing fixture source")?
            .as_ref()
            .clone();
        row["backend"] = json!("claude");
        row["latest_event_seq"] = json!(2);
        row["latest_event_type"] = json!("backend_changed");
        let event = json!({"seq":2,"session_id":"fixture","type":"backend_changed","old":"codex","new":"claude"});
        let mut mutation = Mutation::default();
        for key in ["backend", "latest_event_seq", "latest_event_type"] {
            mutation.set.insert(key.into(), row[key].clone());
        }
        (
            row,
            event,
            Command::Patch {
                id: "fixture".into(),
                mutation,
            },
        )
    };
    store.prepare(&snapshot, &after, &[event])?;
    if args[2] == "committed" {
        registry.transact(command, Some(snapshot.revision)).await?;
    }
    println!("{}", json!({"phase":args[2]}));
    std::io::stdout().flush()?;
    // The owning test kills this process while fences and the unresolved event
    // decision are live. EOF without a kill is a fixture misuse.
    let _ = std::io::stdin().read(&mut [0u8])?;
    Err("fixture ended without the requested process kill".into())
}
