//! Provider infrastructure, independent of the supported host and HTTP.
pub mod codex;
#[cfg(unix)]
pub mod command;
#[cfg(unix)]
pub mod endpoint;
#[cfg(unix)]
mod owned;
mod process;
