//! Same-contract component benchmark; never connects to a running service.
use agentsdock_mailbox::{Mailbox, ReadRequest};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = Connection::open(
        std::env::args_os()
            .nth(1)
            .ok_or("fixture database required")?,
    )?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
    let version: String = db.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
    let pairs = vec![format!("pair_{}", "1".repeat(32))];
    let mut pages: Vec<Value> = vec![];
    let started = std::time::Instant::now();
    for index in 0..100_000 {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let page = Mailbox::new(&tx).read_sender(ReadRequest {
            target: "recipient",
            source: "sender",
            reader_run: "benchmark-run",
            request_id: &format!("read-{index}"),
            pairs: &pairs,
            now: "2026-01-01T00:00:00Z",
            after: 0,
            limit: 25,
        })?;
        tx.commit()?;
        let done = page["messages"].as_array().is_some_and(Vec::is_empty);
        pages.push(page);
        if done {
            break;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "{}",
        json!({"seconds":elapsed,"sqlite_version":version,"pages":pages})
    );
    Ok(())
}
