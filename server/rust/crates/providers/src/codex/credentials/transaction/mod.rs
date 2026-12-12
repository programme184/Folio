//! Two-phase settings publication. Before the durable commit decision recovery
//! rolls back; afterwards it rolls forward. All intent bytes are private.
pub(super) mod codec;
mod contract;
mod effects;
use super::writing::WriteStage;
use agentsdock_storage::private_directory::Directory;
use std::io;
pub(crate) const NAME: &str = "provider-settings-transaction.json";
pub(super) const LIMIT: usize = 16 * 1024 * 1024;
pub(super) const MAX_CHANGES: usize = 65_536;
pub(super) struct Change {
    pub name: String,
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}
pub(super) struct Intent {
    pub action: String,
    pub committed: bool,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
    pub changes: Vec<Change>,
}
fn bad() -> io::Error {
    io::Error::other("invalid native provider settings transaction")
}
pub(crate) fn recover(
    admin: &Directory,
    root: &Directory,
    guard: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    guard()?;
    if let Some(bytes) = admin.read(NAME, LIMIT)? {
        let intent = Intent::decode(&bytes)?;
        effects::complete(admin, root, &intent, &bytes, &|_| {}, guard)
    } else {
        admin.sync()
    }
}
pub(super) fn run(
    admin: &Directory,
    root: &Directory,
    mut intent: Intent,
    hook: &dyn Fn(WriteStage),
    guard: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    // Validate the exact journal shape and all source bytes before publication.
    let prepared = intent.encode()?;
    let _ = Intent::decode(&prepared)?;
    effects::check(root, &intent, guard)?;
    guard()?;
    admin.write(NAME, &prepared, None, LIMIT)?;
    hook(WriteStage::Prepared);
    effects::stage(root, &intent, hook, guard)?;
    intent.committed = true;
    let committed = intent.encode()?;
    guard()?;
    admin.write(NAME, &committed, Some(&prepared), LIMIT)?;
    hook(WriteStage::Committed);
    effects::complete(admin, root, &intent, &committed, hook, guard)
}
