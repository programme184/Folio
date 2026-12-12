//! Provider infrastructure, independent of the supported host and HTTP.
pub mod codex;
#[cfg(unix)]
pub mod command;
#[cfg(unix)]
pub mod endpoint;
#[cfg(unix)]
mod owned;
/// Bounded cancellation-owned jobs shared by SDK/application maintenance ports.
#[cfg(unix)]
pub mod operations {
    pub use crate::owned::{Task, Tracker};
}
mod process;
