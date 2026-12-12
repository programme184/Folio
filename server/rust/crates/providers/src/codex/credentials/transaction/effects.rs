use super::*;
use crate::codex::credentials::store::LIMIT as RECORD_LIMIT;
pub(super) fn check(
    root: &Directory,
    intent: &Intent,
    guard: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    guard()?;
    let settings = root.read("settings.json", RECORD_LIMIT)?;
    if if intent.committed {
        settings != intent.before && settings != intent.after
    } else {
        settings != intent.before
    } {
        return Err(io::Error::other(
            "native settings pointer recovery conflict",
        ));
    }
    for change in &intent.changes {
        guard()?;
        let actual = root.read(&change.name, RECORD_LIMIT)?;
        if actual != change.before && actual.as_ref() != Some(&change.after) {
            return Err(io::Error::other(
                "native provider settings file recovery conflict",
            ));
        }
    }
    Ok(())
}
pub(super) fn stage(
    root: &Directory,
    intent: &Intent,
    hook: &dyn Fn(WriteStage),
    guard: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    for change in &intent.changes {
        guard()?;
        let actual = root.read(&change.name, RECORD_LIMIT)?;
        if actual.as_ref() != Some(&change.after) {
            if actual != change.before {
                return Err(io::Error::other(
                    "native provider settings staging conflict",
                ));
            }
            root.write(&change.name, &change.after, actual.as_deref(), RECORD_LIMIT)?;
        }
        hook(WriteStage::Record);
    }
    root.sync()
}
pub(super) fn complete(
    admin: &Directory,
    root: &Directory,
    intent: &Intent,
    bytes: &[u8],
    hook: &dyn Fn(WriteStage),
    guard: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    check(root, intent, guard)?;
    if intent.committed {
        stage(root, intent, hook, guard)?;
        guard()?;
        let actual = root.read("settings.json", RECORD_LIMIT)?;
        if actual != intent.after {
            if let Some(after) = &intent.after {
                root.write("settings.json", after, actual.as_deref(), RECORD_LIMIT)?;
            } else {
                root.remove("settings.json", actual.as_deref(), RECORD_LIMIT)?;
            }
        } else {
            root.sync()?;
        }
        hook(WriteStage::Pointer);
    } else {
        for change in intent.changes.iter().rev() {
            guard()?;
            let actual = root.read(&change.name, RECORD_LIMIT)?;
            if actual != change.before {
                if let Some(before) = &change.before {
                    root.write(&change.name, before, actual.as_deref(), RECORD_LIMIT)?;
                } else {
                    root.remove(&change.name, actual.as_deref(), RECORD_LIMIT)?;
                }
            } else {
                root.sync()?;
            }
        }
    }
    guard()?;
    admin.remove(NAME, Some(bytes), LIMIT)?;
    hook(WriteStage::Retired);
    Ok(())
}
