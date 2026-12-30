//! Provider infrastructure, independent of the supported host and HTTP.
pub mod codex;
pub mod command;
pub mod endpoint;
mod owned;
/// Bounded cancellation-owned jobs shared by SDK/application maintenance ports.
pub mod operations {
    pub use crate::owned::{Task, Tracker};
}
#[cfg(unix)]
mod process;
#[cfg(windows)]
#[path = "windows_process.rs"]
mod process;
#[cfg(windows)]
pub fn spawn_owned(
    command: &mut tokio::process::Command,
) -> Result<
    (
        tokio::process::Child,
        Option<std::os::windows::io::OwnedHandle>,
    ),
    codex::Error,
> {
    process::spawn(command)
}
