//! Ordered filesystem effects and roll-forward replay under the store writer.
use super::*;
impl ForkLedger {
    pub(super) fn transact(&self, intent: &journal::Intent) -> io::Result<()> {
        self.cache
            .lock()
            .expect("native provider cache")
            .inflight
            .insert(intent.id.clone());
        self.quarantined.store(true, Ordering::Release);
        let bytes = intent.encode()?;
        self.admin
            .write(journal::NAME, &bytes, None, JOURNAL_LIMIT)?;
        self.checkpoint(Stage::Intent);
        self.apply(intent, &bytes)?;
        self.publish_cache(Some(&intent.after))?;
        self.quarantined.store(false, Ordering::Release);
        Ok(())
    }
    pub(super) fn apply(&self, intent: &journal::Intent, bytes: &[u8]) -> io::Result<()> {
        self.validate()?;
        let name = binding_name(&intent.id);
        let current_raw = self.binding_raw(&intent.id)?;
        let current = current_raw.as_ref().map(|bytes| parse(bytes)).transpose()?;
        if current != intent.before_binding && current != intent.after_binding {
            return Err(io::Error::other(
                "native provider binding recovery conflict",
            ));
        }
        let (ledger_raw, ledger) = self.ledger()?;
        if ledger != intent.before && ledger.as_ref() != Some(&intent.after) {
            return Err(io::Error::other("native provider ledger recovery conflict"));
        }
        if intent.action == "prepare" {
            let record =
                serde_json::to_vec(intent.after_binding.as_ref().expect("validated binding"))
                    .map_err(io::Error::other)?;
            if current != intent.after_binding {
                self.bindings
                    .write(&name, &record, current_raw.as_deref(), BINDING_LIMIT)?;
            } else {
                self.bindings.sync()?;
            }
            self.checkpoint(Stage::Binding);
        }
        if ledger.as_ref() != Some(&intent.after) {
            let encoded = serde_json::to_vec(&intent.after).map_err(io::Error::other)?;
            self.admin
                .write(LEDGER, &encoded, ledger_raw.as_deref(), LEDGER_LIMIT)?;
        } else {
            self.admin.sync()?;
        }
        self.checkpoint(Stage::Ledger);
        self.admin
            .remove(journal::NAME, Some(bytes), JOURNAL_LIMIT)?;
        self.checkpoint(Stage::Retired);
        self.validate()
    }
}
