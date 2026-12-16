//! Native legacy-compatible credential selection. No network or SDK effects.
//! Files share the fork store's process ownership and serialization boundary.
pub mod capabilities;
mod handoff;
pub mod routing;
pub(crate) use handoff::NAME as HANDOFF_NAME;
pub use handoff::PendingHandoff;
mod change;
mod configuration;
pub(crate) use change::NAME as CHANGE_NAME;
pub use change::{ChangeState, PendingChange};
mod endpoint;
mod input;
mod public;
pub(crate) mod transaction;
mod writing;
pub use input::NewSelection;
pub use writing::WriteStage;
mod selection;
mod store;
pub use configuration::PROTECTED_ENVIRONMENT_KEYS;
pub use selection::Selection;
use std::fmt;
pub use store::{Resolved, RouteIdentity, Store};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub status: u16,
    pub message: &'static str,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        unavailable()
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn unavailable() -> Error {
    Error {
        status: 503,
        message: "Saved provider settings or credentials are unavailable.",
    }
}
fn disconnected() -> Error {
    Error {
        status: 409,
        message: "This chat's API connection is disconnected. Reconnect its original endpoint and API key, then retry.",
    }
}
fn original_unavailable() -> Error {
    Error {
        status: 409,
        message: "This conversation's original Codex endpoint is unavailable.",
    }
}
fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
