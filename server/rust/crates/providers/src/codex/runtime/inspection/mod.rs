//! Native ownership/history metadata. No application handoff or activity guess.
mod paging;
mod permissions;
mod terminals;
mod threads;
use super::{Runtime, protocol};
use crate::codex::{Error, ErrorKind};
use serde_json::{Value, json};
fn limit(value: Option<u64>) -> Result<(), Error> {
    if value == Some(0) {
        return Err(Error::local(
            ErrorKind::Protocol,
            "native page size must be positive",
        ));
    }
    Ok(())
}
