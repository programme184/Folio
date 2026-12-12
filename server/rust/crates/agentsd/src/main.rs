//! Independent Rust service process. Does not spawn or embed Python.
mod options;
use agentsdock_api::ServiceState;
use agentsdock_lifecycle::ProcessOwnership;
use std::{error::Error, sync::Arc};

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("agentsd: {error}");
        std::process::exit(1);
    }
}
async fn run() -> Result<(), Box<dyn Error>> {
    let Some(options) = options::Options::parse(std::env::args().skip(1))? else {
        return Ok(());
    };
    let token = std::env::var("AGENTSDOCK_AGENT_TOKEN").unwrap_or_default();
    if agentsdock_identity::exact_header_secret(token.as_bytes()).is_none() {
        return Err("AGENTSDOCK_AGENT_TOKEN must be a nonempty ASCII native header secret".into());
    }
    let ownership = Arc::new(ProcessOwnership::acquire(&options.state)?);
    // Complete metadata recovery before accepting requests or exposing any
    // provider manager. This does not authorize SDK deletion of old orphans.
    #[cfg(unix)]
    let fork_ledger = {
        let owner = ownership.clone();
        tokio::task::spawn_blocking(move || {
            agentsdock_providers::codex::persistence::ForkLedger::open(owner)
        })
        .await??
    };
    let sessions = agentsdock_sessions::registry::Registry::open(
        ownership.clone(),
        agentsdock_sessions::registry::Config::from_settings(|name| std::env::var(name).ok())?,
    )
    .await?;
    sessions.drain_cleanup().await?;
    #[cfg(unix)]
    agentsdock_execution::codex::Handoff::new(
        sessions.clone(),
        agentsdock_providers::codex::credentials::Store::new(fork_ledger.clone()),
        options.default_backend.clone(),
    )?
    .recover()
    .await?;
    #[cfg(unix)]
    agentsdock_execution::codex::Settings::new(
        sessions.clone(),
        agentsdock_providers::codex::credentials::Store::new(fork_ledger.clone()),
        options.default_backend.clone(),
    )?
    .recover()
    .await?;
    #[cfg(unix)]
    let forks = agentsdock_execution::codex::Forks::capture(
        sessions.clone(),
        fork_ledger,
        options.default_backend,
    )?;
    #[cfg(unix)]
    forks.preserve_startup_owned().await?;
    let listener = tokio::net::TcpListener::bind(options.address).await?;
    let address = listener.local_addr()?;
    let app = agentsdock_api::router(Arc::new(ServiceState {
        token,
        ownership,
        sessions: sessions.clone(),
    }));
    println!(
        "{}",
        serde_json::json!({"event":"listening", "address":address.to_string(), "client_api_ready":false})
    );
    let service = axum::serve(listener, app).with_graceful_shutdown(shutdown());
    // State remains held by the serve/router while active requests drain.
    // An unresponsive request cannot hold process shutdown indefinitely.
    let result = service.into_future();
    tokio::pin!(result);
    let outcome = tokio::select! {
        completed = &mut result => completed.map_err(|e| -> Box<dyn Error> { e.into() }),
        _ = shutdown_deadline() => Err("shutdown drain deadline exceeded".into()),
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), sessions.shutdown()).await??;
    outcome
}
async fn shutdown_deadline() {
    shutdown().await;
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
}
async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! { _ = tokio::signal::ctrl_c() => (), _ = terminate.recv() => () }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
