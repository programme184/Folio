//! Offline, credential-free native model and protocol metadata. This is not
//! endpoint discovery, a connection check or model compatibility evidence.
mod isolation;
mod offline;
mod policy;
use super::{Error, ErrorKind};
pub use isolation::{arguments, isolated_config};
pub use offline::Workspace;
pub use policy::{
    models_without_reasoning_defaults, supports_empty_turn_environments, supports_native_side_chat,
};
fn unavailable() -> Error {
    Error::local(
        ErrorKind::Protocol,
        "native Codex metadata is unavailable; update or repair Codex",
    )
}
