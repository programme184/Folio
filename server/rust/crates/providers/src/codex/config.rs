//! Explicit provider process configuration; no ambient credential discovery.
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, sync::Arc, time::Duration};
pub type SendGuard = Arc<dyn Fn() -> bool + Send + Sync>;
#[derive(Clone)]
pub struct Config {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    /// Complete environment. Credentials/configuration are supplied by the
    /// application, never discovered in the transport or inherited silently.
    pub environment: BTreeMap<OsString, OsString>,
    pub app_server_args: Vec<OsString>,
    pub initialize: Value,
    pub request_timeout: Duration,
    pub process_exit_timeout: Duration,
    pub frame_limit: usize,
    pub pending_limit: usize,
    pub subscription_limit: usize,
    pub notification_limit: usize,
    pub parse_offload_threshold: usize,
    pub sensitive_values: Vec<String>,
    pub forward_server_requests: bool,
}
impl Config {
    pub fn new(
        executable: PathBuf,
        cwd: PathBuf,
        environment: BTreeMap<OsString, OsString>,
    ) -> Self {
        Self {
            executable,
            cwd,
            environment,
            app_server_args: vec![],
            initialize: json!({"clientInfo":{"name":"agents_server","title":"AgentsServer","version":"1"},"capabilities":{"experimentalApi":true}}),
            request_timeout: Duration::from_secs(30),
            process_exit_timeout: Duration::from_secs(1),
            frame_limit: 16 * 1024 * 1024,
            pending_limit: 1024,
            subscription_limit: 1024,
            notification_limit: 8192,
            parse_offload_threshold: 1024 * 1024,
            sensitive_values: vec![],
            forward_server_requests: false,
        }
    }
}
