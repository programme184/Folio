//! Independent Rust service process. Does not spawn or embed Python.
mod options;
use agentsdock_api::ServiceState;
use agentsdock_lifecycle::ProcessOwnership;
use std::{error::Error, sync::Arc};

fn provider_environment(
    env: &mut std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) {
    #[cfg(unix)]
    env.insert("PATH".into(), "/usr/bin:/bin".into());
    #[cfg(windows)]
    {
        if let Some(home) = env.get(std::ffi::OsStr::new("HOME")).cloned() {
            env.insert("USERPROFILE".into(), home);
        }
        for name in [
            "SYSTEMROOT",
            "WINDIR",
            "TEMP",
            "TMP",
            "PATH",
            "PATHEXT",
            "COMSPEC",
            "ProgramData",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            if let Some(value) = std::env::var_os(name) {
                env.insert(name.into(), value);
            }
        }
        // Use only the loopback proxy explicitly configured by this desktop
        // installation. Keep unrelated provider secrets out of the child.
        if std::env::var("FOLIO_MANAGED_SERVER").as_deref() == Ok("1")
            && let Some(port) = desktop_proxy_port()
        {
            for key in ["HTTPS_PROXY", "HTTP_PROXY"] {
                env.insert(key.into(), format!("http://127.0.0.1:{port}").into());
            }
        }
    }
}

#[cfg(windows)]
fn desktop_config() -> Option<serde_json::Value> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("rust-preview.json");
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(windows)]
fn desktop_proxy_port() -> Option<u16> {
    let config = desktop_config()?;
    u16::try_from(config["codexProxyPort"].as_u64()?)
        .ok()
        .filter(|n| *n > 0)
}

fn main() -> std::process::ExitCode {
    match supervise_service() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("agentsd: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn supervise_service() -> Result<(), Box<dyn Error>> {
    if std::env::args().nth(1).as_deref() == Some("managed") {
        let mut args = std::env::args().skip(1).collect::<Vec<_>>();
        args[0] = "serve".into();
        let options =
            options::Options::parse(args.iter().cloned())?.ok_or("missing service options")?;
        if options.address.port() == 0 {
            return Err("Managed service requires a fixed port".into());
        }
        agentsdock_api::supervise(&options.state, &args)?;
        return Ok(());
    }
    let mut previous = None;
    loop {
        let runtime = tokio::runtime::Runtime::new()?;
        let result = runtime.block_on(run(previous));
        drop(runtime);
        match result? {
            Some((_, v)) if v["phase"] == "activating" => std::process::exit(75),
            Some(restart) => previous = Some(restart),
            None => return Ok(()),
        }
    }
}
type Restart = (std::net::SocketAddr, serde_json::Value);
async fn run(previous: Option<Restart>) -> Result<Option<Restart>, Box<dyn Error>> {
    let Some(mut options) = options::Options::parse(std::env::args().skip(1))? else {
        return Ok(None);
    };
    if let Some((addr, _)) = &previous {
        options.address = *addr
    }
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
    agentsdock_execution::codex::Handoff::new(
        sessions.clone(),
        agentsdock_providers::codex::credentials::Store::new(fork_ledger.clone()),
        options.default_backend.clone(),
    )?
    .recover()
    .await?;
    agentsdock_execution::codex::Settings::new(
        sessions.clone(),
        agentsdock_providers::codex::credentials::Store::new(fork_ledger.clone()),
        options.default_backend.clone(),
    )?
    .recover()
    .await?;
    let forks = agentsdock_execution::codex::Forks::capture(
        sessions.clone(),
        fork_ledger.clone(),
        options.default_backend.clone(),
    )?;
    forks.preserve_startup_owned().await?;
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
            provider_environment(&mut environment);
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
    let codex_home = options.codex.as_ref().map(|(_, home)| home.clone());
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
        provider_environment(&mut environment);
        let mut config = agentsdock_providers::codex::Config::new(bin, home.clone(), environment);
        config.forward_server_requests =
            std::env::var("AGENTSDOCK_NATIVE_DESKTOP_PREVIEW").as_deref() == Ok("1")
                && options.address.ip().is_loopback();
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
    if let Some(manager) = &codex_manager {
        codex_connections.set_manager(manager.clone());
    }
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
        if !address.ip().is_loopback() || turn_receipts.is_none() {
            return Err(
                "native desktop preview requires loopback and native Codex text send".into(),
            );
        }
    }
    let state = Arc::new(ServiceState {
        control: agentsdock_api::maintenance::Control::new(previous.map(|(_, receipt)| receipt)),
        provider_settings: Default::default(),
        tunnels: Default::default(),
        listener: address,
        token,
        ownership,
        sessions: sessions.clone(),
        state_directory,
        codex_home,
        default_backend: options.default_backend.clone(),
        events: events.clone(),
        maintenance: Default::default(),
        native_desktop_preview,
        questions: Default::default(),
        side_chats: Default::default(),
        terminals: Default::default(),
        subagents: Default::default(),
        codex_observations: Default::default(),
        codex_manager: codex_manager.clone(),
        codex_connections: Some(codex_connections.clone()),
        turn_receipts: turn_receipts.clone(),
        turn_control: Default::default(),
    });
    agentsdock_api::recover_native_turns(&state).await;
    agentsdock_api::recover_mailbox(&state).await;
    let app = agentsdock_api::router(state.clone());
    agentsdock_api::confirm_update(&state)?;
    agentsdock_api::start_scheduler(&state);
    agentsdock_api::monitor(&state);
    agentsdock_api::monitor_updates(&state);
    let mut restart = state.control.subscribe();
    let mut deadline = restart.clone();
    let receipt = restart.clone();
    agentsdock_api::resume_native_queues(state);
    println!(
        "{}",
        serde_json::json!({"event":"listening", "address":address.to_string(), "client_api_ready":false})
    );
    // The Windows desktop owns the write end of this pipe. EOF also covers
    // a desktop crash. Use a dedicated thread so shutdown never waits on stdin.
    let desktop_closed = async {
        #[cfg(windows)]
        if desktop_config().is_some_and(|c| c["keepRunningAfterClose"] == true) {
            return std::future::pending::<()>().await;
        }
        if !cfg!(windows) || std::env::var("FOLIO_MANAGED_SERVER").as_deref() != Ok("1") {
            return std::future::pending::<()>().await;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            let _ = tx.send(());
        });
        let _ = rx.await;
    };
    let service = axum::serve(listener, app).with_graceful_shutdown(async move {
        tokio::select!{_=desktop_closed=>(),_=shutdown()=>(),Ok(())=restart.changed()=>tokio::time::sleep(std::time::Duration::from_millis(500)).await}
        events.close();
    });
    // State remains held by the serve/router while active requests drain.
    // An unresponsive request cannot hold process shutdown indefinitely.
    let result = service.into_future();
    tokio::pin!(result);
    let outcome = tokio::select! {
        completed = &mut result => completed.map_err(|e| -> Box<dyn Error> { e.into() }),
        _ = shutdown_deadline(&mut deadline) => Err("shutdown drain deadline exceeded".into()),
    };
    let receipt_shutdown = turn_receipts
        .as_ref()
        .map(|receipts| receipts.start_shutdown())
        .transpose()?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        codex_connections.shutdown(),
    )
    .await??;
    if let Some(manager) = codex_manager {
        tokio::time::timeout(std::time::Duration::from_secs(10), manager.close()).await??;
    }
    if let Some(shutdown) = receipt_shutdown {
        tokio::time::timeout(std::time::Duration::from_secs(10), shutdown.wait()).await??;
    }
    tokio::time::timeout(std::time::Duration::from_secs(10), sessions.shutdown()).await??;
    outcome?;
    let next = receipt.borrow().clone();
    Ok(next.map(|v| (address, v)))
}
async fn shutdown_deadline(rx: &mut tokio::sync::watch::Receiver<Option<serde_json::Value>>) {
    tokio::select! {_=shutdown()=>(),Ok(())=rx.changed()=>()}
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
