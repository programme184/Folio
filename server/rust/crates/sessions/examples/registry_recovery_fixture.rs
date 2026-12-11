//! Explicit disposable-state fixture; never an installed production command.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let root = std::path::PathBuf::from(args.next().ok_or("fixture path required")?);
    let id = args
        .next()
        .ok_or("fixture session id required")?
        .into_string()
        .map_err(|_| "invalid fixture id")?;
    agentsdock_sessions::registry::fixtures::leave_prepared_permission_fixture(&root, &id)?;
    println!("Prepared transaction fixture retained; recovery required.");
    Ok(())
}
