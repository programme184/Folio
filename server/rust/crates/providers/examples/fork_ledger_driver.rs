//! Test-only process boundary for durable metadata, not a public server API.
#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use agentsdock_lifecycle::ProcessOwnership;
    use agentsdock_providers::codex::persistence::{Binding, ForkLedger};
    use serde_json::{Value, json};
    use std::{
        io::{self, BufRead, Write},
        path::Path,
        sync::Arc,
    };
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let input: Value = serde_json::from_str(&line)?;
    let owner = Arc::new(ProcessOwnership::acquire(Path::new(
        input["state"].as_str().ok_or("state")?,
    ))?);
    let ledger = ForkLedger::open(owner)?;
    if let Some(stage) = input["pause"].as_str() {
        let stage = stage.to_owned();
        ledger.fixture_hook(Some(Arc::new(move |checkpoint| {
            if format!("{checkpoint:?}") == stage {
                println!("{}", json!({"stage":stage}));
                io::stdout().flush().expect("checkpoint receipt");
                let mut line = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .expect("checkpoint release");
            }
        })));
    }
    let binding = input
        .get("binding")
        .map(Binding::parse)
        .transpose()?
        .unwrap_or_else(Binding::normal);
    let thread = input["thread"].as_str().unwrap_or("");
    let result = match input["op"].as_str().unwrap_or("status") {
        "create" => ledger.record_created(thread, &binding).map(|()| json!(true))
            .map_err(|error| json!({"message":error.error.to_string(),"allow_retire":error.allow_retire})),
        "resolve" => ledger.resolve(thread, &binding).map(|v| json!(v)).map_err(|e| json!({"message":e.to_string()})),
        "preserve" => ledger.preserve_owned(thread).map(|v| json!(v)).map_err(|e| json!({"message":e.to_string()})),
        "validate" => ledger.validate_source(thread, &binding).map(|()| json!(true)).map_err(|e| json!({"message":e.to_string()})),
        "status" => Ok(json!(true)),
        _ => return Err("unknown fixture operation".into()),
    };
    let (value, error) = match result {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(e)),
    };
    println!(
        "{}",
        json!({"result":value,"error":error,"pending":*ledger.pending(),"quarantined":ledger.is_quarantined()})
    );
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    panic!("Unix process ownership required");
}
