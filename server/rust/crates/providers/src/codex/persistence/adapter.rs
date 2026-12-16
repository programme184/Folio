//! Exact-scope native adapter. Credential selection/verification is an
//! application responsibility before attaching this immutable generation.
use super::{Binding, ForkLedger};
use crate::codex::{
    Error, ErrorKind,
    runtime::{Effect, ForkPersistence, PersistenceFailure},
};
use std::sync::Arc;
pub struct RuntimePersistence {
    ledger: Arc<ForkLedger>,
    binding: Binding,
    aliases: Vec<Binding>,
}
impl RuntimePersistence {
    pub fn new(ledger: Arc<ForkLedger>, binding: Binding) -> Self {
        Self {
            ledger,
            aliases: vec![binding.clone()],
            binding,
        }
    }
    pub(crate) fn with_aliases(
        ledger: Arc<ForkLedger>,
        binding: Binding,
        aliases: Vec<Binding>,
    ) -> Self {
        Self {
            ledger,
            binding,
            aliases,
        }
    }
}
fn error(_: std::io::Error) -> Error {
    Error::local(
        ErrorKind::Ownership,
        "native provider metadata requires recovery or original scope",
    )
}
impl ForkPersistence for RuntimePersistence {
    fn validate_source<'a>(&'a self, thread: &'a str) -> Effect<'a, Result<(), Error>> {
        let ledger = self.ledger.clone();
        let aliases = self.aliases.clone();
        let thread = thread.to_owned();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                // Aliases were frozen from one verified credential identity
                // before SDK startup. Never reopen revoked secrets for work
                // that already owns this immutable generation.
                ledger
                    .validate_source_aliases(&thread, &aliases)
                    .map_err(error)
            })
            .await
            .map_err(|_| {
                Error::local(
                    ErrorKind::Ownership,
                    "native provider metadata worker failed",
                )
            })?
        })
    }
    fn created<'a>(&'a self, thread: &'a str) -> Effect<'a, Result<(), PersistenceFailure>> {
        let ledger = self.ledger.clone();
        let binding = self.binding.clone();
        let thread = thread.to_owned();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                ledger
                    .record_created(&thread, &binding)
                    .map_err(|failure| PersistenceFailure {
                        cause: error(failure.error),
                        allow_retire: failure.allow_retire,
                    })
            })
            .await
            .map_err(|_| PersistenceFailure {
                cause: Error::local(
                    ErrorKind::Ownership,
                    "native provider metadata worker failed",
                ),
                allow_retire: false,
            })?
        })
    }
    fn retired<'a>(&'a self, thread: &'a str) -> Effect<'a, Result<(), Error>> {
        let ledger = self.ledger.clone();
        let binding = self.binding.clone();
        let thread = thread.to_owned();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                // A failed create may have published only its journal. Complete it
                // before acknowledging deletion, never guess an absent binding.
                ledger.recover().map_err(error)?;
                // The initial intent write may have failed before any reference
                // existed. Here SDK deletion is already positively acknowledged
                // under the runtime's fresh-target authority, so absence needs no
                // guessed normal-account binding or synthetic ledger entry.
                if !ledger.is_pending(&thread) {
                    return Ok(());
                }
                ledger.resolve(&thread, &binding).map(|_| ()).map_err(error)
            })
            .await
            .map_err(|_| {
                Error::local(
                    ErrorKind::Ownership,
                    "native provider metadata worker failed",
                )
            })?
        })
    }
    fn fenced(&self, thread: &str) -> bool {
        self.ledger.is_quarantined() || self.ledger.is_pending(thread)
    }
}
