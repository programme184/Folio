use super::*;
use agentsdock_storage::private_directory::Directory;
pub struct Subject {
    pub(super) input: NewSelection,
    pub(super) revision: Option<String>,
}
impl std::fmt::Debug for Subject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderCapabilitySubject(<redacted>)")
    }
}
impl Clone for Subject {
    fn clone(&self) -> Self {
        Self {
            input: self.input.snapshot(),
            revision: self.revision.clone(),
        }
    }
}
impl Subject {
    pub fn unsaved(input: &NewSelection) -> Self {
        Self {
            input: input.snapshot(),
            revision: None,
        }
    }
    pub fn saved(selection: &Selection) -> Self {
        Self {
            input: selection.input(),
            revision: Some(selection.credential_id().into()),
        }
    }
    pub fn with_model(mut self, model: Option<&str>) -> Result<Self> {
        self.input.set_model(model)?;
        Ok(self)
    }
    pub fn credential_id(&self) -> Option<&str> {
        self.revision.as_deref()
    }
    pub(super) fn key(&self) -> String {
        self.input.catalog_key()
    }
    pub(super) fn binding(&self) -> String {
        self.input.fingerprint()
    }
    pub(super) fn validate(&self, root: &Directory) -> Result<()> {
        if let Some(id) = &self.revision {
            let selected =
                super::super::store::selection(root, Some(id))?.ok_or_else(disconnected)?;
            if selected.input().catalog_key() != self.key() {
                return Err(disconnected());
            }
        }
        Ok(())
    }
}
