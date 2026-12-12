use super::{NewSelection, Status};
use serde_json::{Value, json};
#[derive(Default)]
pub(super) struct Checks {
    pub native_tool_call: bool,
    pub tool_roundtrip: bool,
    pub continuation: bool,
}
pub(super) struct Evidence {
    pub checks: Checks,
    pub basic_ready: bool,
    pub summary_supported: Option<bool>,
    pub summary_check: &'static str,
}
impl Default for Evidence {
    fn default() -> Self {
        Self {
            checks: Checks::default(),
            basic_ready: false,
            summary_supported: None,
            summary_check: "not_checked",
        }
    }
}
pub struct Report {
    public: Value,
    identity: [u8; 32],
    ready: bool,
}
impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeConnectionReport(<redacted>)")
    }
}
impl Report {
    pub fn public(&self) -> &Value {
        &self.public
    }
    /// A verified result belongs only to this exact normalized endpoint/key/model.
    pub fn verifies(&self, selected: &NewSelection) -> bool {
        self.ready && self.matches(selected)
    }
    pub(crate) fn matches(&self, selected: &NewSelection) -> bool {
        self.identity == selected.probe_identity()
    }
    pub(super) fn new(status: Status, selected: &NewSelection, evidence: Evidence) -> Self {
        let ready = status == Status::Ready
            && evidence.basic_ready
            && evidence.checks.native_tool_call
            && evidence.checks.tool_roundtrip
            && evidence.checks.continuation;
        let status = if status == Status::Ready && !ready {
            Status::Inconclusive
        } else {
            status
        };
        Self {
            public: json!({"ok":ready,"status":status.name(),"message":status.message(),"model":selected.model(),
            "compatibility":if ready{"verified"}else if matches!(status,Status::Unsupported|Status::UnsupportedParameter|Status::ModelUnavailable){"unsupported"}else{"unverified"},
            "scope":"isolated_native_tools_and_continuation","checks":{"native_tool_call":evidence.checks.native_tool_call,"tool_roundtrip":evidence.checks.tool_roundtrip,"continuation":evidence.checks.continuation},
            "reasoning_summary_supported":evidence.summary_supported,"summary_check":evidence.summary_check}),
            identity: selected.probe_identity(),
            ready,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn selection(key: &str, model: &str) -> NewSelection {
        NewSelection::parse(
            &json!({"base_url":"https://probe.example.invalid/v1","api_key":key,"model":model}),
        )
        .unwrap()
    }
    #[test]
    fn report_cannot_verify_incomplete_checks_or_changed_credentials() {
        let selected = selection("synthetic-key", "model");
        let partial = Report::new(Status::Ready, &selected, Evidence::default());
        assert!(!partial.verifies(&selected));
        assert_eq!(partial.public()["status"], "inconclusive");
        let evidence = Evidence {
            basic_ready: true,
            checks: Checks {
                native_tool_call: true,
                tool_roundtrip: true,
                continuation: true,
            },
            ..Evidence::default()
        };
        let complete = Report::new(Status::Ready, &selected, evidence);
        assert!(complete.verifies(&selected));
        assert!(!complete.verifies(&selection("other-key", "model")));
        assert!(!complete.verifies(&selection("synthetic-key", "other-model")));
        assert!(!format!("{complete:?}").contains("synthetic-key"));
    }
}
