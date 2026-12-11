//! Session retirement: exact pair authority changes and rooted file cleanup.
//! Provider/task quiescence and cross-chat ledger terminalization are separate
//! application preconditions, never implied by deleting a registry row.
pub mod files;
pub mod outbox;
pub mod pairs;
pub mod routes;
#[cfg(test)]
pub(crate) mod tests;
