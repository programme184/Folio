//! Keep each provider and its descendants in a private Windows job. Start
//! suspended so even an immediately spawned grandchild belongs to the job.
use crate::codex::{Error, ErrorKind, state::State};
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    sync::watch,
    task::JoinHandle,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, GetProcessIdOfThread, OpenThread, ResumeThread,
            THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
        },
    },
};

fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: callers transfer one freshly created kernel handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn launch(command: &mut Command) -> io::Result<(Child, OwnedHandle)> {
    // SAFETY: default security attributes, no name, and a correctly sized
    // structure that remains live for the entire call.
    let job = unsafe {
        let job = own(CreateJobObjectW(std::ptr::null(), std::ptr::null()))?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        job
    };
    let child = command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn()?;
    let pid = child
        .id()
        .ok_or_else(|| io::Error::other("missing child process"))?;
    let handle = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("missing child handle"))?;
    // SAFETY: job and child own both handles. The suspended child has one
    // startup thread. Recheck its owner after opening the snapshot entry.
    unsafe {
        if AssignProcessToJobObject(job.as_raw_handle(), handle) == 0 {
            return Err(io::Error::last_os_error());
        }
        let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut found = Thread32First(snapshot.as_raw_handle(), &mut entry);
        while found != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = own(OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                ))?;
                if GetProcessIdOfThread(thread.as_raw_handle()) != pid
                    || ResumeThread(thread.as_raw_handle()) != 1
                {
                    return Err(io::Error::other("cannot resume owned provider"));
                }
                return Ok((child, job));
            }
            found = Thread32Next(snapshot.as_raw_handle(), &mut entry);
        }
    }
    Err(io::Error::other("no suspended provider thread"))
}

pub(crate) type Job = Option<OwnedHandle>;
pub(crate) fn spawn(command: &mut Command) -> Result<(Child, Job), Error> {
    launch(command)
        .map(|(child, job)| (child, Some(job)))
        .map_err(|_| {
            Error::local(
                ErrorKind::Disconnected,
                "could not start provider in an owned Windows job",
            )
        })
}

pub(crate) async fn wait_for_exit(child: &mut Child, _: &mut Job) {
    let _ = child.wait().await;
}

pub(crate) async fn terminate(
    child: &mut Child,
    job: &mut Job,
    _: Duration,
) -> io::Result<std::process::ExitStatus> {
    drop(job.take());
    child.wait().await
}

pub(crate) async fn supervise(
    mut child: Child,
    mut job: Job,
    state: Arc<State>,
    tasks: Vec<JoinHandle<()>>,
    grace: Duration,
    done: watch::Sender<bool>,
) {
    let mut stop = state.stop.subscribe();
    if !*stop.borrow() {
        tokio::select! { _ = stop.changed()=>(), _ = child.wait()=>() }
    }
    state.fail(Error::local(
        ErrorKind::Disconnected,
        "native provider generation closed",
    ));
    let _ = terminate(&mut child, &mut job, grace).await;
    for task in &tasks {
        task.abort();
    }
    for task in tasks {
        let _ = task.await;
    }
    done.send_replace(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Runner, Spec};
    use std::{env, fs, os::windows::fs::OpenOptionsExt};

    const FIXTURE: &str = "process::tests::job_fixture";

    #[test]
    #[ignore = "subprocess fixture run by cancellation test"]
    fn job_fixture() {
        if env::var_os("FOLIO_CHILD").is_some() {
            let _lock = fs::File::options()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open("held")
                .unwrap();
            std::thread::sleep(Duration::from_secs(30));
        } else {
            let _ = std::process::Command::new(env::current_exe().unwrap())
                .args(["--exact", FIXTURE, "--ignored"])
                .env("FOLIO_CHILD", "1")
                .status()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn cancellation_releases_descendant_handle() {
        let cwd = env::temp_dir().join(format!("folio-job-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&cwd).unwrap();
        let runner = Runner::new(1).unwrap();
        let task = runner
            .start(Spec {
                executable: env::current_exe().unwrap(),
                arguments: ["--exact", FIXTURE, "--ignored"].map(Into::into).into(),
                cwd: cwd.clone(),
                environment: env::vars_os()
                    .filter(|(k, _)| k.eq_ignore_ascii_case("SYSTEMROOT"))
                    .collect(),
                input: Vec::new(),
                timeout: Duration::from_secs(15),
                exit_grace: Duration::ZERO,
                stream_limit: 4096,
                private_outputs: false,
            })
            .unwrap();
        let held = cwd.join("held");
        for _ in 0..200 {
            if held.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(fs::File::open(&held).unwrap_err().raw_os_error(), Some(32));
        assert_eq!(
            task.cancel_and_wait().await.unwrap_err().kind,
            ErrorKind::Closed
        );
        runner.shutdown().await.unwrap();
        for _ in 0..80 {
            if fs::remove_file(&held).is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        fs::remove_dir(cwd).unwrap();
    }
}
