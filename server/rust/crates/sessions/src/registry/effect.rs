//! Application transaction boundary. No SDK or provider imports in registry.
use super::{Result, Snapshot};
use serde_json::Value;
use std::{future::Future, pin::Pin};
pub type EffectFuture = Pin<Box<dyn Future<Output = Result<Value>> + Send + 'static>>;
pub type CommittedEffect = Box<dyn FnOnce(Snapshot) -> EffectFuture + Send + 'static>;
