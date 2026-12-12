//! Commands run only in a caller-owned, initially empty private directory.
//! Keep that directory until tracked command cleanup finishes on cancellation.
use super::{
    Error, arguments, isolated_config, models_without_reasoning_defaults,
    supports_empty_turn_environments, supports_native_side_chat, unavailable,
};
use crate::command::{Runner, Spec};
use agentsdock_storage::private_directory::Directory;
use serde_json::json;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub struct Workspace {
    root: Arc<Directory>,
    path: PathBuf,
}
impl Workspace {
    pub(crate) async fn validate(&self) -> Result<(), Error> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || root.validate().map_err(|_| unavailable()))
            .await
            .map_err(|_| unavailable())?
    }
    pub fn open(path: &Path) -> Result<Self, Error> {
        if !path.is_absolute() {
            return Err(unavailable());
        }
        let root = Directory::open(path, true).map_err(|_| unavailable())?;
        if !root.names(0).map_err(|_| unavailable())?.is_empty() {
            return Err(unavailable());
        }
        Ok(Self {
            root: Arc::new(root),
            path: path.into(),
        })
    }
    fn environment(
        &self,
        environment: &BTreeMap<OsString, OsString>,
    ) -> BTreeMap<OsString, OsString> {
        let mut clean = environment
            .iter()
            .filter(|(key, _)| {
                key.to_str().is_some_and(|key| {
                    ["PATH", "LANG", "LC_ALL", "SYSTEMROOT", "WINDIR", "PATHEXT"].contains(&key)
                })
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<BTreeMap<_, _>>();
        for key in ["HOME", "CODEX_HOME", "TMPDIR", "TMP", "TEMP"] {
            clean.insert(key.into(), self.path.clone().into_os_string());
        }
        clean.insert("RUST_LOG".into(), "off".into());
        clean.insert("OTEL_SDK_DISABLED".into(), "true".into());
        clean
    }
    async fn command(
        &self,
        runner: &Runner,
        executable: &Path,
        args: Vec<OsString>,
        environment: &BTreeMap<OsString, OsString>,
    ) -> Result<Vec<u8>, Error> {
        self.validate().await?;
        let spec = Spec {
            executable: executable.into(),
            arguments: args,
            cwd: self.path.clone(),
            environment: self.environment(environment),
            input: vec![],
            timeout: Duration::from_secs(15),
            exit_grace: Duration::from_secs(1),
            stream_limit: 1024 * 1024,
            private_outputs: true,
        };
        let result = runner.start(spec)?.wait().await?;
        self.validate().await?;
        Ok(result.stdout)
    }
    pub async fn verify_protocol(
        &self,
        runner: &Runner,
        executable: &Path,
        environment: &BTreeMap<OsString, OsString>,
        require_empty_environments: bool,
    ) -> Result<(), Error> {
        let schema_path = self.path.join("schema");
        let args = vec![
            "app-server".into(),
            "generate-json-schema".into(),
            "--experimental".into(),
            "--out".into(),
            schema_path.into_os_string(),
        ];
        self.command(runner, executable, args, environment).await?;
        let root = self.root.clone();
        let supported = tokio::task::spawn_blocking(move || {
            root.validate().map_err(|_| unavailable())?;
            let schema = root.child("schema", true).map_err(|_| unavailable())?;
            let bytes = schema
                .read(
                    "codex_app_server_protocol.v2.schemas.json",
                    20 * 1024 * 1024,
                )
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            let value = agentsdock_contracts::json::parse(
                std::str::from_utf8(&bytes).map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?;
            Ok::<_, Error>(
                supports_native_side_chat(&value)
                    && (!require_empty_environments || supports_empty_turn_environments(&value)),
            )
        })
        .await
        .map_err(|_| unavailable())??;
        if !supported {
            return Err(unavailable());
        }
        Ok(())
    }
    /// Native metadata retains tools/instructions while clearing reasoning
    /// defaults. It cannot establish endpoint-supported models or a default.
    pub async fn prepare_models(
        &self,
        runner: &Runner,
        executable: &Path,
        environment: &BTreeMap<OsString, OsString>,
    ) -> Result<PathBuf, Error> {
        let mut config = isolated_config();
        config.as_object_mut().expect("isolated config").extend(json!({
            "cli_auth_credentials_store":"ephemeral","history.persistence":"none","check_for_update_on_startup":false,
            "analytics.enabled":false,"otel.exporter":"none","otel.trace_exporter":"none",
            "model_provider":"agentsdock_catalog","model_providers":{"agentsdock_catalog":{
                "name":"Offline native catalog","base_url":"http://127.0.0.1:9/v1","requires_openai_auth":false,
                "wire_api":"responses","request_max_retries":0,"stream_max_retries":0}},
        }).as_object().expect("catalog config").clone());
        let mut args = arguments(&config)?;
        args.extend(["debug".into(), "models".into()]);
        let raw = self.command(runner, executable, args, environment).await?;
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let value = agentsdock_contracts::json::parse(
                std::str::from_utf8(&raw).map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?;
            let catalog = models_without_reasoning_defaults(&value)?;
            let bytes = serde_json::to_vec(&catalog).map_err(|_| unavailable())?;
            let before = root
                .read("models.json", 2 * 1024 * 1024)
                .map_err(|_| unavailable())?;
            root.write("models.json", &bytes, before.as_deref(), 2 * 1024 * 1024)
                .map_err(|_| unavailable())
        })
        .await
        .map_err(|_| unavailable())??;
        Ok(self.path.join("models.json"))
    }
}
