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
    #[cfg(windows)]
    if !options.address.ip().is_loopback() {
        return Err("Windows native preview requires a loopback listener".into());
    }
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
    let event_store =
        agentsdock_sessions::application_events::Store::open(ownership.state_directory())?;
    if event_store.pending()? {
        // Startup is still single-owner: no manager or request mutation has
        // been admitted. Resolve the existing durable registry decision without
        // first rewriting a conflicting source as a new workflow baseline.
        event_store.recover(&sessions.snapshot().await?)?;
    }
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
        fork_ledger.clone(),
        options.default_backend.clone(),
    )?;
    #[cfg(unix)]
    forks.preserve_startup_owned().await?;
    #[cfg(unix)]
    let codex_connections = {
        let mut environment = std::collections::BTreeMap::new();
        if let Some((_, home)) = &options.codex {
            environment.insert(
                "HOME".into(),
                home.parent()
                    .ok_or("Codex home has no parent")?
                    .as_os_str()
                    .to_owned(),
            );
            environment.insert("CODEX_HOME".into(), home.as_os_str().to_owned());
            environment.insert("PATH".into(), "/usr/bin:/bin".into());
        }
        agentsdock_execution::codex::Connections::new(
            sessions.clone(),
            agentsdock_providers::codex::credentials::Store::new(fork_ledger.clone()),
            options.default_backend.clone(),
            agentsdock_execution::codex::ConnectionOptions {
                executable: options.codex.as_ref().map(|(bin, _)| bin.clone()),
                environment,
            },
        )?
    };
    #[cfg(unix)]
    let codex_manager = if let Some((bin, home)) = options.codex {
        let mut environment = std::collections::BTreeMap::new();
        environment.insert("CODEX_HOME".into(), home.as_os_str().to_owned());
        environment.insert(
            "HOME".into(),
            home.parent()
                .ok_or("Codex home has no parent")?
                .as_os_str()
                .to_owned(),
        );
        environment.insert("PATH".into(), "/usr/bin:/bin".into());
        let config = agentsdock_providers::codex::Config::new(bin, home.clone(), environment);
        Some(agentsdock_execution::codex::manager::Manager::new(
            sessions.clone(),
            codex_connections.store(),
            agentsdock_execution::codex::manager::Options {
                config,
                default_backend: options.default_backend.clone(),
                roots: agentsdock_execution::codex::idle::RolloutRoots {
                    sessions: home.join("sessions"),
                    archived: home.join("archived_sessions"),
                },
                generation_limit: 8,
                operation_limit: 128,
                session_limit: 4096,
            },
        )?)
    } else {
        None
    };
    #[cfg(unix)]
    if let Some(manager) = &codex_manager {
        codex_connections.set_manager(manager.clone());
    }
    #[cfg(unix)]
    let turn_receipts = if std::env::var("AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND").as_deref() == Ok("1")
    {
        if codex_manager.is_none() {
            return Err("native Codex send requires --codex-bin and --codex-home".into());
        }
        Some(
            agentsdock_execution::receipts::Receipts::new(ownership.clone(), sessions.clone(), 128)
                .await?,
        )
    } else {
        None
    };
    let listener = tokio::net::TcpListener::bind(options.address).await?;
    let address = listener.local_addr()?;
    let state_directory = ownership.state_directory().to_owned();
    let events = agentsdock_api::EventHub::default();
    let native_desktop_preview =
        std::env::var("AGENTSDOCK_NATIVE_DESKTOP_PREVIEW").as_deref() == Ok("1");
    if native_desktop_preview {
        #[cfg(unix)]
        if !address.ip().is_loopback() || turn_receipts.is_none() {
            return Err(
                "native desktop preview requires loopback and native Codex text send".into(),
            );
        }
        #[cfg(not(unix))]
        return Err("native desktop preview requires a Unix Codex manager".into());
    }
    let state = Arc::new(ServiceState {
        token,
        ownership,
        sessions: sessions.clone(),
        state_directory,
        default_backend: options.default_backend.clone(),
        events: events.clone(),
        native_desktop_preview,
        #[cfg(unix)]
        codex_manager: codex_manager.clone(),
        #[cfg(unix)]
        codex_connections: Some(codex_connections.clone()),
        #[cfg(unix)]
        turn_receipts: turn_receipts.clone(),
        #[cfg(unix)]
        turn_control: Default::default(),
    });
    #[cfg(unix)]
    agentsdock_api::recover_native_turns(&state).await;
    let app = agentsdock_api::router(state.clone());
    #[cfg(unix)]
    agentsdock_api::resume_native_queues(state);
    println!(
        "{}",
        serde_json::json!({"event":"listening", "address":address.to_string(), "client_api_ready":false})
    );
    let service = axum::serve(listener, app).with_graceful_shutdown(async move {
        shutdown().await;
        events.close();
    });
    // State remains held by the serve/router while active requests drain.
    // An unresponsive request cannot hold process shutdown indefinitely.
    let result = service.into_future();
    tokio::pin!(result);
    let outcome = tokio::select! {
        completed = &mut result => completed.map_err(|e| -> Box<dyn Error> { e.into() }),
        _ = shutdown_deadline() => Err("shutdown drain deadline exceeded".into()),
    };
    #[cfg(unix)]
    let receipt_shutdown = turn_receipts
        .as_ref()
        .map(|receipts| receipts.start_shutdown())
        .transpose()?;
    #[cfg(unix)]
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        codex_connections.shutdown(),
    )
    .await??;
    #[cfg(unix)]
    if let Some(manager) = codex_manager {
        tokio::time::timeout(std::time::Duration::from_secs(10), manager.close()).await??;
    }
    #[cfg(unix)]
    if let Some(shutdown) = receipt_shutdown {
        tokio::time::timeout(std::time::Duration::from_secs(10), shutdown.wait()).await??;
    }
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
