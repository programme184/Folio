//! Async application persistence port. Runtime never selects credentials or
//! infers that a receipt has become a durable local chat.
use crate::codex::Error;
use std::{future::Future, pin::Pin};
pub type Effect<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[derive(Debug)]
pub struct PersistenceFailure {
    pub cause: Error,
    /// Only an adapter that proved the target was previously absent may grant
    /// cleanup after an incomplete publication. Conflicts must preserve history.
    pub allow_retire: bool,
}
pub trait ForkPersistence: Send + Sync {
    fn validate_source<'a>(&'a self, thread: &'a str) -> Effect<'a, Result<(), Error>>;
    fn created<'a>(&'a self, thread: &'a str) -> Effect<'a, Result<(), PersistenceFailure>>;
    fn retired<'a>(&'a self, thread: &'a str) -> Effect<'a, Result<(), Error>>;
    /// Cache only: no filesystem or SDK calls on synchronous admission paths.
    fn fenced(&self, thread: &str) -> bool;
}
