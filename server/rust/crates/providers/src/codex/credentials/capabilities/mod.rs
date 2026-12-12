//! Key-bound display metadata, separate from credential authority and SDK I/O.
mod catalog;
mod codec;
mod policy;
mod projection;
mod subject;
mod summary;
#[cfg(test)]
mod tests;
use super::{NewSelection, Result, Selection, Store, disconnected, unavailable};
use crate::codex::probe::Report;
use indexmap::IndexMap;
pub(crate) use policy::EFFORTS;
pub use policy::{model_capability, runtime_options};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub use subject::Subject;
#[derive(Default)]
pub(in crate::codex::credentials) struct Cache {
    catalogs: BTreeMap<String, Value>,
    observations: BTreeMap<String, BTreeMap<String, Value>>,
    saved: BTreeMap<String, (String, Value)>,
    summaries: BTreeMap<String, (String, IndexMap<String, bool>)>,
}
impl Store {
    /// Synchronous metadata operations belong on an application blocking worker.
    /// None selects current settings; an unsaved Subject never writes revision
    /// files. Invalid optional records cannot make credential selection fail.
    pub fn cached_catalog(&self, subject: Option<&Subject>, now: f64) -> Result<Value> {
        if !now.is_finite() {
            return Err(unavailable());
        }
        self.ledger.provider_display(|root, guard| {
            let current;
            let subject = if let Some(subject) = subject {
                Some(subject)
            } else {
                current = super::store::selection(root, None)?
                    .map(|selection| Subject::saved(&selection));
                current.as_ref()
            };
            if let Some(subject) = subject {
                subject.validate(root)?;
            }
            let mut cache = self.display.lock().expect("provider display cache");
            let result = projection::catalog(root, &mut cache, subject, now);
            guard()?;
            result
        })
    }
    /// Reports remain scoped even when they report a negative/inconclusive
    /// check. A public JSON verification flag is not accepted as evidence.
    pub fn record_probe(&self, subject: &Subject, report: &Report) -> Result<()> {
        if !report.matches(&subject.input) {
            return Err(disconnected());
        }
        let mut observation = json!({"compatibility":report.public()["compatibility"]});
        if report.public()["reasoning_summary_supported"].is_boolean() {
            observation["reasoning_summary_supported"] =
                report.public()["reasoning_summary_supported"].clone();
        }
        self.record_observation(subject, &observation)
    }
    /// Trusted application/discovery port, not an HTTP request body parser.
    fn record_observation(&self, subject: &Subject, observation: &Value) -> Result<()> {
        let model = subject.input.model().ok_or_else(unavailable)?;
        self.ledger.provider_display(|root, guard| {
            subject.validate(root)?;
            let mut cache = self.display.lock().expect("provider display cache");
            let observations = cache.observations.entry(subject.key()).or_default();
            let previous = observations
                .get(model)
                .cloned()
                .unwrap_or_else(|| json!({}));
            let merged = policy::observation(&previous, observation)?;
            guard()?;
            observations.insert(model.into(), merged);
            if let Some(supported) = observation["reasoning_summary_supported"].as_bool() {
                summary::record(
                    root,
                    &mut cache,
                    subject,
                    [(model.to_owned(), supported)].into_iter(),
                    guard,
                )?;
            }
            Ok(())
        })
    }
    #[cfg(feature = "fixture-tools")]
    pub fn fixture_observation(&self, subject: &Subject, observation: &Value) -> Result<()> {
        self.record_observation(subject, observation)
    }
    /// Input is a prepared discovery result. Failure retains only this
    /// credential's saved inventory; it never borrows another endpoint's list.
    pub fn record_catalog(&self, subject: &Subject, catalog: &Value, now: f64) -> Result<()> {
        if !now.is_finite() {
            return Err(unavailable());
        }
        self.ledger.provider_display(|root, guard| {
            subject.validate(root)?;
            let mut cache = self.display.lock().expect("provider display cache");
            catalog::record(root, &mut cache, subject, catalog, now, guard)
        })
    }
}
