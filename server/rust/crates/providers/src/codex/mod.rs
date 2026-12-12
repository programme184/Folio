//! One supervised, bidirectional stdio generation of native Codex app-server.
//! No request replay, credential discovery, permission inference or event
//! rewriting. Application turn ownership belongs above this transport.
pub mod activity;
#[cfg(unix)]
pub mod catalog;
mod client;
mod config;
mod handles;
mod io;
#[cfg(unix)]
pub mod persistence;
pub mod runtime;
pub(crate) mod state;
mod wire;
pub use client::Client;
pub use config::{Config, SendGuard};
pub use handles::{PendingRequest, ServerRequest, ServerRequests, Subscription};
pub use state::{Delivery, Error, ErrorKind, Notification, Reply, Scope};

#[cfg(unix)]
pub mod credentials;
#[cfg(unix)]
pub mod probe;
