use super::*;
pub(super) fn exact(admin: &Directory, intent: &PendingHandoff) -> Result<()> {
    if admin.read(NAME, LIMIT)?.as_ref() != Some(&intent.bytes)
        || admin.read(super::super::CHANGE_NAME, LIMIT)?.is_some()
    {
        return Err(unavailable());
    }
    Ok(())
}
pub(super) fn context(root: &Directory, intent: &PendingHandoff) -> Result<()> {
    if root.read("settings.json", super::super::store::LIMIT)? != intent.settings {
        return Err(unavailable());
    }
    if let Some((name, bytes)) = &intent.credential
        && root.read(name, super::super::store::LIMIT)?.as_ref() != Some(bytes)
    {
        return Err(unavailable());
    }
    Ok(())
}
pub(super) fn before(root: &Directory, intent: &PendingHandoff) -> Result<()> {
    if let Some(thread) = &intent.thread
        && root.read(&binding_name(thread), super::super::store::LIMIT)? != intent.before
    {
        return Err(unavailable());
    }
    Ok(())
}
pub(super) fn publish(
    root: &Directory,
    intent: &PendingHandoff,
    guard: &dyn Fn() -> std::io::Result<()>,
) -> Result<()> {
    if let Some(thread) = &intent.thread {
        let name = binding_name(thread);
        let actual = root.read(&name, super::super::store::LIMIT)?;
        if actual != intent.before && actual != intent.after {
            return Err(unavailable());
        }
        guard()?;
        if actual != intent.after {
            root.write(
                &name,
                intent.after.as_deref().ok_or_else(unavailable)?,
                intent.before.as_deref(),
                super::super::store::LIMIT,
            )?;
        } else {
            root.sync()?;
        }
    }
    Ok(())
}
