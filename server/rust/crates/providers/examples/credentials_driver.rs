//! Test-only private-store reader. Raw secrets are never emitted.
#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use agentsdock_lifecycle::ProcessOwnership;
    use agentsdock_providers::codex::{
        Config,
        credentials::Store,
        persistence::{Binding, ForkLedger},
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        io::{self, BufRead, Write},
        path::Path,
        sync::Arc,
    };
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input)?;
    let input: Value = serde_json::from_str(&input)?;
    let owner = Arc::new(ProcessOwnership::acquire(Path::new(
        input["state"].as_str().ok_or("state")?,
    ))?);
    let ledger = ForkLedger::open(owner)?;
    if let Some(stage) = input["pause"].as_str() {
        let stage = stage.to_owned();
        let seen = std::sync::atomic::AtomicUsize::new(0);
        let ordinal = input["ordinal"].as_u64().unwrap_or(1) as usize;
        ledger.fixture_settings_hook(Some(Arc::new(move |checkpoint| {
            if format!("{checkpoint:?}") == stage
                && seen.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1 == ordinal
            {
                println!("{}", json!({"stage":stage}));
                io::stdout().flush().expect("settings checkpoint receipt");
                let mut release = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut release)
                    .expect("settings checkpoint release");
            }
        })));
    }
    let store = Store::new(ledger);
    let operations = input["operations"].as_array().ok_or("operations")?;
    let mut results = vec![];
    for op in operations {
        let result: agentsdock_providers::codex::credentials::Result<Value> = (|| {
            let now = op["now"].as_f64().unwrap_or(1000.0);
            let available = op["available"] != false;
            let summary = op["summary"] == true;
            match op["op"].as_str() {
                Some("status") => return store.status(available),
                Some("catalog") => {
                    return store.catalog(available, op.get("session"), summary, now);
                }
                Some("control") => return store.control(&op["session"], available, summary, now),
                Some("for_session") => {
                    return Ok(store
                        .for_session(&op["session"], now)?
                        .map(|selected| selected.public())
                        .unwrap_or(Value::Null));
                }
                _ => {}
            }
            if op["op"] == "save" {
                let input = agentsdock_providers::codex::credentials::NewSelection::parse(
                    &op["selection"],
                )?;
                return Ok(json!(store.save(input, op["verified"] == true)?));
            }
            if op["op"] == "reset" {
                store.reset()?;
                return Ok(json!(true));
            }
            if op["op"] == "retain" {
                return Ok(store
                    .retain_current()?
                    .map(|selected| selected.public())
                    .unwrap_or(Value::Null));
            }
            if op["op"] == "selection" {
                return Ok(store
                    .selection(op["revision"].as_str())?
                    .map(|selected| selected.public())
                    .unwrap_or(Value::Null));
            }
            let resolved = if op["op"] == "binding" {
                store.for_binding(
                    &Binding::parse(&op["binding"])
                        .map_err(agentsdock_providers::codex::credentials::Error::from)?,
                )?
            } else {
                store.for_thread(op["thread"].as_str().unwrap_or(""), op["explicit"] == true)?
            };
            let mut value = json!({"authority":resolved.authority().record(),"selection":resolved.selection().map(|selected|selected.public())});
            if let Some(selected) = resolved.selection() {
                value["native_config"] = selected.native_config();
                value["debug"] = json!(format!("{selected:?}"));
            }
            let env = op["environment"]
                .as_object()
                .map(|map| {
                    map.iter()
                        .map(|(k, v)| (k.into(), v.as_str().unwrap_or("").into()))
                        .collect()
                })
                .unwrap_or_else(BTreeMap::new);
            let config = resolved.configure(Config::new(
                "/nonexistent/codex".into(),
                "/nonexistent".into(),
                env,
            ));
            let key = "AGENTSDOCK_CODEX_PROVIDER_API_KEY";
            value["environment_keys"] = json!(
                config
                    .environment
                    .keys()
                    .map(|key| key.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            );
            value["secret_matches"] = json!(op["expected_key"].as_str().is_some_and(|key| {
                config
                    .environment
                    .get(std::ffi::OsStr::new("AGENTSDOCK_CODEX_PROVIDER_API_KEY"))
                    .is_some_and(|value| value == key)
            }));
            value["redaction_registered"] = json!(
                config
                    .environment
                    .get(std::ffi::OsStr::new(key))
                    .is_none_or(|value| config
                        .sensitive_values
                        .iter()
                        .any(|secret| value == secret.as_str()))
            );
            value["arguments"] = json!(
                config
                    .app_server_args
                    .iter()
                    .map(|value| value.to_string_lossy())
                    .collect::<Vec<_>>()
            );
            Ok(value)
        })();
        results.push(match result {
            Ok(value) => json!({"result":value}),
            Err(error) => json!({"status":error.status,"error":error.message}),
        });
    }
    println!("{}", json!(results));
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    panic!("Unix process ownership required");
}
