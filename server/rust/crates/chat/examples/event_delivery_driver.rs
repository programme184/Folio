//! Marked isolated fixture, never a server command or installed-state tool.
use agentsdock_chat::delivery::{Journal, Receipt};
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
};
use tokio::io::{AsyncBufReadExt, BufReader};
fn emit(value: Value) {
    println!("{value}");
    io::stdout().flush().expect("fixture stdout");
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let setup = agentsdock_contracts::json::parse(&input.next_line().await?.ok_or("setup")?)?;
    let state = PathBuf::from(setup["state"].as_str().ok_or("state")?);
    if !state.is_absolute() || !state.join(".native-event-fixture").is_file() {
        return Err("unmarked event state refused".into());
    }
    let ownership = Arc::new(ProcessOwnership::acquire(&state)?);
    let journal = Journal::open(ownership, "chat".into()).await?;
    let mut receipts: BTreeMap<String, Receipt> = BTreeMap::new();
    emit(json!({"initialized":true,"tip":journal.tip().as_str()}));
    while let Some(line) = input.next_line().await? {
        let op = agentsdock_contracts::json::parse(&line)?;
        let name = op["name"].as_str().unwrap_or("caller").to_owned();
        let response = match op["op"].as_str().unwrap_or("") {
            "append" | "begin" => {
                let events = op["events"].as_array().ok_or("events")?.clone();
                match journal.append(events) {
                    Ok(receipt) if op["op"] == "begin" => {
                        receipts.insert(name, receipt);
                        json!({"result":{"accepted":true}})
                    }
                    Ok(receipt) => match receipt.wait().await {
                        Ok(events) => json!({"result":&*events}),
                        Err(e) => json!({"error":e.to_string()}),
                    },
                    Err(e) => json!({"error":e.to_string()}),
                }
            }
            "drop" => {
                receipts.remove(&name);
                json!({"result":{}})
            }
            "limit" => {
                let size = op["bytes"]
                    .as_u64()
                    .filter(|n| (1..=8 * 1024 * 1024).contains(n))
                    .ok_or("bounded file limit")?;
                // This fixture process alone receives SIGXFSZ suppression and
                // a soft size limit. Never fills a real disk or alters a host.
                let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
                unsafe {
                    if libc::getrlimit(libc::RLIMIT_FSIZE, limit.as_mut_ptr()) != 0 {
                        return Err(io::Error::last_os_error().into());
                    }
                    let mut limit = limit.assume_init();
                    limit.rlim_cur = size as libc::rlim_t;
                    libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                    if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                        return Err(io::Error::last_os_error().into());
                    }
                }
                json!({"result":{}})
            }
            "close" => {
                let response = match journal.close().await {
                    Ok(()) => json!({"result":{"tip":journal.tip().as_str()}}),
                    Err(e) => json!({"error":e.to_string()}),
                };
                emit(response);
                return Ok(());
            }
            _ => return Err("unknown fixture operation".into()),
        };
        emit(response);
    }
    let _ = journal.close().await;
    Ok(())
}
