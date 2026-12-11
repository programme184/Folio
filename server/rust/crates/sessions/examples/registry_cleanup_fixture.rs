//! Disposable-state tooling only; never an installed production command.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let state = std::path::PathBuf::from(args.next().ok_or("fixture state required")?);
    let id = args
        .next()
        .ok_or("fixture session required")?
        .into_string()
        .map_err(|_| "invalid fixture identity")?;
    agentsdock_sessions::registry::fixtures::leave_committed_cleanup_fixture(&state, &id).await?;
    println!("Committed retirement fixture retained; cleanup required.");
    Ok(())
}
