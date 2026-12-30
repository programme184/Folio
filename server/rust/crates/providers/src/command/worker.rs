use super::*;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

async fn read(mut pipe: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let length = pipe
            .read(&mut chunk)
            .await
            .map_err(|_| Error::local(ErrorKind::Disconnected, "native command pipe failed"))?;
        if length == 0 {
            return Ok(output);
        }
        if output.len().saturating_add(length) > limit {
            return Err(Error::local(
                ErrorKind::Capacity,
                "native command output limit exceeded",
            ));
        }
        output.extend_from_slice(&chunk[..length]);
    }
}

pub(super) async fn run(spec: Spec, mut cancel: watch::Receiver<bool>) -> Result<Output, Error> {
    let cancelled = || Error::local(ErrorKind::Closed, "native command cancelled");
    if *cancel.borrow() {
        return Err(cancelled());
    }
    let mut command = Command::new(&spec.executable);
    let deadline = tokio::time::Instant::now()
        .checked_add(spec.timeout)
        .ok_or_else(|| Error::local(ErrorKind::Protocol, "invalid native command deadline"))?;
    command
        .args(spec.arguments)
        .current_dir(spec.cwd)
        .env_clear()
        .envs(spec.environment)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    if spec.private_outputs {
        // SAFETY: umask is the only syscall in this pre-exec callback.
        unsafe {
            command.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
    }
    let (mut child, mut signals) = crate::process::spawn(&mut command)?;
    #[cfg(unix)]
    let pid = child.id().expect("spawned native command");
    let mut output = tokio::spawn(read(
        child.stdout.take().expect("stdout"),
        spec.stream_limit,
    ));
    let mut errors = tokio::spawn(read(
        child.stderr.take().expect("stderr"),
        spec.stream_limit,
    ));
    let mut input = child.stdin.take().expect("stdin");
    let mut writer = tokio::spawn(async move {
        input.write_all(&spec.input).await?;
        input.shutdown().await
    });
    let mut stdout = None;
    let mut stderr = None;
    let mut written = false;
    let result = loop {
        if *cancel.borrow() {
            break Err(cancelled());
        }
        #[cfg(unix)]
        match crate::process::exited_unreaped(pid) {
            Ok(true) => break Ok(()),
            Ok(false) => (),
            Err(_) => {
                break Err(Error::local(
                    ErrorKind::Disconnected,
                    "native command exit observation failed",
                ));
            }
        }
        tokio::select! {
            _=cancel.changed()=>break Err(cancelled()),
            _=tokio::time::sleep_until(deadline)=>break Err(Error::local(ErrorKind::Timeout,"native command timed out")),
            _=crate::process::wait_for_exit(&mut child, &mut signals)=>{
                #[cfg(windows)]
                break Ok(());
            },
            result=&mut output,if stdout.is_none()=>match result {
                Ok(Ok(bytes))=>stdout=Some(bytes),
                Ok(Err(error))=>break Err(error),
                Err(_)=>break Err(Error::local(ErrorKind::Disconnected,"native command reader stopped")),
            },
            result=&mut errors,if stderr.is_none()=>match result {
                Ok(Ok(bytes))=>stderr=Some(bytes),
                Ok(Err(error))=>break Err(error),
                Err(_)=>break Err(Error::local(ErrorKind::Disconnected,"native command reader stopped")),
            },
            result=&mut writer,if !written=>match result {
                Ok(Ok(()))=>written=true,
                _=>break Err(Error::local(ErrorKind::Disconnected,"native command input failed")),
            },
        }
    };
    // Signal before reap so the leader reserves the process-group identity.
    let status = crate::process::terminate(&mut child, &mut signals, spec.exit_grace).await;
    let collected = match result {
        Err(error) => Err(error),
        Ok(()) => {
            // Process-group termination closes inherited pipes too. A bounded
            // drain also covers a foreign process retaining an inherited pipe.
            tokio::time::timeout(Duration::from_secs(1), async {
                let stdout = match stdout {
                    Some(bytes) => bytes,
                    None => (&mut output).await.map_err(|_| {
                        Error::local(ErrorKind::Disconnected, "native command reader stopped")
                    })??,
                };
                let stderr = match stderr {
                    Some(bytes) => bytes,
                    None => (&mut errors).await.map_err(|_| {
                        Error::local(ErrorKind::Disconnected, "native command reader stopped")
                    })??,
                };
                if !written {
                    (&mut writer)
                        .await
                        .map_err(|_| {
                            Error::local(
                                ErrorKind::Disconnected,
                                "native command input worker stopped",
                            )
                        })?
                        .map_err(|_| {
                            Error::local(ErrorKind::Disconnected, "native command input failed")
                        })?;
                }
                Ok::<_, Error>(Output { stdout, stderr })
            })
            .await
            .map_err(|_| Error::local(ErrorKind::Timeout, "native command pipe drain timed out"))
            .and_then(|value| value)
        }
    };
    output.abort();
    errors.abort();
    writer.abort();
    // A completed JoinHandle must never be polled a second time.
    if !output.is_finished() {
        let _ = output.await;
    }
    if !errors.is_finished() {
        let _ = errors.await;
    }
    if !writer.is_finished() {
        let _ = writer.await;
    }
    let result = match status {
        Err(_) => Err(Error::local(
            ErrorKind::Disconnected,
            "native command could not be reaped",
        )),
        Ok(status) if !status.success() && collected.is_ok() => Err(Error::local(
            ErrorKind::Rejected,
            "native command failed; check its installation",
        )),
        Ok(_) => collected,
    };
    // Successful spawn crossed the execution boundary. A later cancellation,
    // timeout or output error must never be presented as safe queued replay.
    result.map_err(|mut error| {
        error.delivery = Delivery::Sent;
        error
    })
}
