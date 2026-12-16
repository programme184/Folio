//! Session domain rules independent of HTTP, provider SDKs and Python.
pub mod application_events;
pub mod creation;
pub mod deletion;
pub mod identity;
pub mod ordering;
pub mod policy;
pub mod projection;
pub mod provider_settings;
pub mod read_state;
pub mod recovery;
pub mod references;
pub mod registry;
pub mod scalar;
pub mod title;
pub mod update;
use serde_json::{Map, Value, json};
#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    Rule(u16, &'static str),
    Message(u16, String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) | Self::Rule(_, s) => f.write_str(s),
            Self::Message(_, s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
/// In-place effects are explicit: preserve omitted/private record fields and
/// existing host object identity. Persistence belongs to the application owner.
#[derive(Default)]
pub struct Mutation {
    pub set: Map<String, Value>,
    pub remove: Vec<&'static str>,
}
impl Mutation {
    pub fn wire(self) -> Value {
        json!({"set":self.set,"remove":self.remove})
    }
    pub fn apply(&self, record: &mut Value) -> Result<()> {
        let map = record
            .as_object_mut()
            .ok_or(Error::Invalid("Session must be an object"))?;
        for key in &self.remove {
            map.remove(*key);
        }
        map.extend(self.set.clone());
        Ok(())
    }
}
