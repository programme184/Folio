use super::*;
use std::{
    env,
    process::{Command, Stdio},
    thread,
};
pub(super) fn binary() -> Result<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            fail(
                StatusCode::NOT_IMPLEMENTED,
                "git_unavailable",
                "Install Git on the server to use workspace changes.",
            )
        })
}
pub(super) fn failed() -> Failure {
    problem(
        "git_command_failed",
        "Git could not complete this operation. Check repository status in a terminal.",
    )
}
fn timeout() -> Failure {
    fail(
        StatusCode::GATEWAY_TIMEOUT,
        "git_timeout",
        "Git exceeded its 30 second deadline. Refresh before trying again.",
    )
}
impl Repo {
    pub(super) fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        let (output, success, _) = self.run(args, None, None, false)?;
        if !success {
            return Err(failed());
        }
        Ok(output)
    }
    pub(super) fn run(
        &self,
        args: &[&str],
        index: Option<&FsPath>,
        input: Option<&[u8]>,
        truncate: bool,
    ) -> Result<(Vec<u8>, bool, bool)> {
        if Instant::now() >= self.deadline {
            return Err(timeout());
        }
        let mut cmd = Command::new(&self.binary);
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy().to_ascii_uppercase();
            if name.starts_with("GIT_")
                && !matches!(
                    name.as_str(),
                    "GIT_CONFIG_GLOBAL" | "GIT_CONFIG_SYSTEM" | "GIT_CONFIG_NOSYSTEM"
                )
            {
                cmd.env_remove(key);
            }
        }
        cmd.current_dir(&self.root)
            .envs([
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_EDITOR", "true"),
                ("GIT_SEQUENCE_EDITOR", "true"),
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("LC_ALL", "C"),
            ])
            .args([
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
                "-c",
                "credential.interactive=false",
                "-c",
                "core.pager=cat",
            ])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        if let Some(path) = index {
            cmd.env("GIT_INDEX_FILE", path);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().map_err(std_io_error)?;
        let stdout = child.stdout.take().unwrap();
        let reader = thread::spawn(move || {
            let mut output = Vec::new();
            let mut pipe = stdout.take(MAX_TEXT as u64 + 1);
            pipe.read_to_end(&mut output)?;
            std::io::copy(&mut pipe.into_inner(), &mut std::io::sink())?;
            Ok::<_, std::io::Error>(output)
        });
        let writer = child.stdin.take().map(|mut pipe| {
            let bytes = input.unwrap_or_default().to_vec();
            thread::spawn(move || pipe.write_all(&bytes))
        });
        let status = loop {
            if let Some(status) = child.try_wait().map_err(std_io_error)? {
                break status;
            }
            if Instant::now() >= self.deadline {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(timeout());
            }
            thread::sleep(Duration::from_millis(5));
        };
        while !reader.is_finished() || writer.as_ref().is_some_and(|t| !t.is_finished()) {
            if Instant::now() >= self.deadline {
                return Err(timeout());
            }
            thread::sleep(Duration::from_millis(2));
        }
        if let Some(writer) = writer {
            writer.join().map_err(|_| failed())?.map_err(std_io_error)?;
        }
        let mut out = reader.join().map_err(|_| failed())?.map_err(std_io_error)?;
        let clipped = out.len() > MAX_TEXT;
        if clipped && !truncate {
            return Err(fail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "git_result_too_large",
                "Git output exceeds the workspace limit.",
            ));
        }
        out.truncate(MAX_TEXT);
        Ok((out, status.success(), clipped))
    }
}
