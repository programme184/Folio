//! Owned Unix process groups. Observe exit without reaping before signaling:
//! an unreaped leader keeps its PID/PGID from being reused beneath cleanup.
use crate::codex::{Error, ErrorKind};
use std::{sync::Arc, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::watch,
    task::JoinHandle,
};

#[cfg(unix)]
pub(crate) fn spawn(command: &mut Command) -> Result<(Child, tokio::signal::unix::Signal), Error> {
    let signals =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()).map_err(|_| {
            Error::local(
                ErrorKind::Disconnected,
                "could not monitor native process exit",
            )
        })?;
    // SAFETY: setsid is the only child-side syscall; no allocation or locks
    // occur between fork and exec. Failure prevents the process from starting.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let child = command.kill_on_drop(true).spawn().map_err(|_| {
        Error::local(
            ErrorKind::Disconnected,
            "could not start native provider process",
        )
    })?;
    Ok((child, signals))
}
#[cfg(unix)]
pub(crate) async fn wait_for_exit(_: &mut Child, signals: &mut tokio::signal::unix::Signal) {
    signals.recv().await;
}
#[cfg(unix)]
pub(crate) fn exited_unreaped(pid: u32) -> std::io::Result<bool> {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: valid siginfo storage and our unreaped direct child identity.
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::Interrupted {
            return exited_unreaped(pid);
        }
        return Err(error);
    }
    // SAFETY: waitid initialized the child-status union above.
    Ok(unsafe { info.si_pid() } != 0)
}
#[cfg(unix)]
pub(crate) async fn supervise(
    mut child: Child,
    mut signals: tokio::signal::unix::Signal,
    state: Arc<crate::codex::state::State>,
    tasks: Vec<JoinHandle<()>>,
    grace: Duration,
    done: watch::Sender<bool>,
) {
    let pid = child.id().expect("new native child");
    let mut stop = state.stop.subscribe();
    loop {
        if *stop.borrow() || exited_unreaped(pid).unwrap_or(true) {
            break;
        }
        tokio::select! {
            _ = stop.changed() => break,
            _ = signals.recv() => (),
        }
    }
    state.fail(Error::local(
        ErrorKind::Disconnected,
        "native provider generation closed",
    ));
    let _ = terminate(&mut child, &mut signals, grace).await;
    for task in &tasks {
        task.abort();
    }
    for task in tasks {
        let _ = task.await;
    }
    done.send_replace(true);
}

#[cfg(unix)]
pub(crate) async fn terminate(
    child: &mut Child,
    signals: &mut tokio::signal::unix::Signal,
    grace: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    let pid = child.id().expect("owned unreaped native child");
    // No other task owns/reaps `child`. Check child ownership again before
    // signaling an integer process-group identity, including on normal EOF.
    if exited_unreaped(pid).is_ok() {
        // SAFETY: spawn proved setsid; the unreaped leader reserves this PGID.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        let deadline = tokio::time::Instant::now() + grace;
        while !exited_unreaped(pid).unwrap_or(true) {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                _ = signals.recv() => (),
            }
        }
        // Also reap descendants that ignored TERM or retained stdio after
        // their leader exited. Send before wait() releases the leader's PID.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    child.wait().await
}
