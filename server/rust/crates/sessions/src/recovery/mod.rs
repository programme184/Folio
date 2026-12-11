//! Restart decisions, separate from grant reconciliation, provider retirement,
//! file deletion and publication. An observation is never a cleanup receipt.
pub mod normalize;
pub mod staging;
#[cfg(test)]
pub(crate) mod tests;
