//! Isolated component benchmark; no API or provider throughput claim.
use agentsdock_sessions::registry::{Command, Registry, SaveMode};
use serde_json::json;
use std::{path::PathBuf, sync::Arc, time::Instant};
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let state = PathBuf::from(args.next().ok_or("fixture state required")?);
    if !state.join(".native-registry-fixture").is_file() {
        return Err("refusing unmarked state".into());
    }
    let operations: usize = args.next().ok_or("operation count required")?.parse()?;
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&state)?);
    let registry = Registry::open(owner, Default::default()).await?;
    let count = registry.snapshot().await?.records.len();
    if count == 0 {
        return Err("fixture cannot be empty".into());
    }
    let started = Instant::now();
    for index in 0..operations {
        registry
            .apply(
                Command::MarkRead {
                    id: format!("session-{:04}", index % count),
                    requested: Some(json!(100 + index)),
                    now: "2026-12-12T00:00:00Z".into(),
                },
                None,
                SaveMode::Flush,
            )
            .await?;
    }
    let elapsed = started.elapsed().as_secs_f64();
    let snapshot = registry.snapshot().await?;
    println!(
        "{}",
        json!({"elapsed_seconds":elapsed,"writes":snapshot.writes,"sessions":snapshot.records})
    );
    registry.shutdown().await?;
    Ok(())
}
