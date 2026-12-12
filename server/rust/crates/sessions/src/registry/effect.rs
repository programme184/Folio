//! Application transaction boundary. No SDK or provider imports in registry.
use super::{Command, Result, Snapshot};
use serde_json::Value;
use std::{future::Future, pin::Pin};
pub type EffectFuture = Pin<Box<dyn Future<Output = Result<Value>> + Send + 'static>>;
pub type CommittedEffect = Box<dyn FnOnce(Snapshot) -> EffectFuture + Send + 'static>;

pub type WorkflowFuture = Pin<Box<dyn Future<Output = Result<CommittedStep>> + Send + 'static>>;
pub type CommittedWorkflow = Box<dyn FnOnce(Snapshot) -> WorkflowFuture + Send + 'static>;
/// Fast immutable preflight under the mutation barrier, before forced baseline
/// publication. Some(value) returns without starting a write/effect.
pub type WorkflowCheck = Box<dyn FnOnce(&Snapshot) -> Result<Option<Value>> + Send + 'static>;

/// An application workflow may interleave external effects and durable native
/// commits without releasing its mutation barrier. Each committed step becomes
/// visible to snapshot readers before the next external effect starts.
pub enum CommittedStep {
    Done(Value),
    Commit {
        command: Command,
        next: CommittedWorkflow,
    },
}
