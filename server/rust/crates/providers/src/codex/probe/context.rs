use super::{handler::Tools, instructions::INSTRUCTIONS, report::Evidence, *};
use crate::{
    codex::{
        Client, Config, catalog,
        runtime::{Options, Runtime},
    },
    command::Runner,
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;
pub(super) struct Context {
    pub spec: Spec,
    pub selected: Arc<NewSelection>,
    pub evidence: Evidence,
    pub tools: Arc<Mutex<Tools>>,
    utilities: Runner,
    catalog: Option<JoinHandle<Result<Arc<catalog::Workspace>, Error>>>,
    opening: Option<JoinHandle<Result<Client, Error>>>,
    client: Option<Client>,
    pub runtime: Option<Runtime>,
    handler: Option<JoinHandle<()>>,
}
impl Context {
    fn environment(&self) -> BTreeMap<OsString, OsString> {
        let mut env = self
            .spec
            .environment
            .iter()
            .filter(|(key, _)| {
                #[cfg(windows)]
                let key = key.to_ascii_uppercase();
                let key = key.as_encoded_bytes();
                ![
                    b"AGENTSDOCK".as_slice(),
                    b"ZENITHDOCK",
                    b"ZENITHBOT",
                    b"CLAUDECODE",
                    b"CLAUDE_CODE_",
                    b"CODEX_THREAD",
                    b"CODEX_SESSION",
                ]
                .iter()
                .any(|prefix| key.starts_with(prefix))
                    && ![
                        b"AGENT_TOKEN".as_slice(),
                        b"AGENT_SERVER_TOKEN",
                        b"TMUX",
                        b"TMUX_PANE",
                    ]
                    .contains(&key)
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<BTreeMap<_, _>>();
        for key in ["CODEX_HOME", "TMPDIR"] {
            env.insert(key.into(), self.spec.workspace.clone().into_os_string());
        }
        env.insert("RUST_LOG".into(), "off".into());
        env.insert("OTEL_SDK_DISABLED".into(), "true".into());
        env
    }
    async fn run(&mut self, summary: Duration) -> Result<Status, Error> {
        let path = self.spec.workspace.clone();
        let executable = self.spec.executable.clone();
        let env = self.spec.environment.clone();
        let runner = self.utilities.clone();
        self.catalog = Some(tokio::spawn(async move {
            let workspace = Arc::new(
                tokio::task::spawn_blocking(move || catalog::Workspace::open(&path))
                    .await
                    .map_err(|_| {
                        Error::local(ErrorKind::Protocol, "catalog workspace task stopped")
                    })??,
            );
            workspace
                .verify_protocol(&runner, &executable, &env, true)
                .await?;
            workspace.prepare_models(&runner, &executable, &env).await?;
            Ok(workspace)
        }));
        let result = self.catalog.as_mut().expect("catalog task").await;
        self.catalog.take();
        let workspace = result
            .map_err(|_| Error::local(ErrorKind::Protocol, "catalog preparation task stopped"))??;
        workspace.validate().await?;
        let mut overrides = catalog::isolated_config();
        overrides.as_object_mut().expect("isolated config").extend(
            self.selected
                .native_config()
                .as_object()
                .expect("native config")
                .clone(),
        );
        for (key,value) in json!({"cli_auth_credentials_store":"ephemeral","tools.update_plan.enabled":true,"developer_instructions":INSTRUCTIONS,
            "log_dir":self.spec.workspace.join("logs"),"sqlite_home":self.spec.workspace.join("db"),"history.persistence":"none","check_for_update_on_startup":false,
            "analytics.enabled":false,"otel.exporter":"none","otel.trace_exporter":"none","model_catalog_json":self.spec.workspace.join("models.json")}).as_object().expect("probe config") {overrides[key]=value.clone();}
        overrides["model_providers"]["agentsdock_custom"]["request_max_retries"] = json!(0);
        overrides["model_providers"]["agentsdock_custom"]["stream_max_retries"] = json!(0);
        let mut config = self.selected.configure(Config::new(
            self.spec.executable.clone(),
            self.spec.workspace.clone(),
            self.environment(),
        ));
        config
            .app_server_args
            .extend(catalog::arguments(&overrides)?);
        config.request_timeout = Duration::from_secs(15);
        config.forward_server_requests = true;
        self.opening = Some(tokio::spawn(Client::start(config)));
        let result = self.opening.as_mut().expect("SDK opening task").await;
        self.opening.take();
        self.client = Some(result.map_err(|_| {
            Error::local(
                ErrorKind::Disconnected,
                "native connection check startup stopped",
            )
        })??);
        let client = self.client.as_ref().expect("opened client");
        let requests = client.take_server_requests().ok_or_else(|| {
            Error::local(ErrorKind::Protocol, "connection check callback unavailable")
        })?;
        self.handler = Some(tokio::spawn(handler::handle(requests, self.tools.clone())));
        self.runtime = Some(Runtime::attach(
            client.clone(),
            Options {
                protected_environment_keys: super::super::credentials::PROTECTED_ENVIRONMENT_KEYS
                    .iter()
                    .map(|key| (*key).into())
                    .collect(),
                ..Options::default()
            },
        )?);
        let effective = client
            .request("config/read", json!({"includeLayers":false}))
            .await?
            .value;
        let settings = &effective["config"];
        let provider = &settings["model_providers"]["agentsdock_custom"];
        if settings["cli_auth_credentials_store"] != "ephemeral"
            || settings["model_provider"] != "agentsdock_custom"
            || provider["requires_openai_auth"] != false
            || provider["env_key"] != "AGENTSDOCK_CODEX_PROVIDER_API_KEY"
            || provider["base_url"] != self.selected.base_url()
            || !settings["mcp_servers"].is_object()
        {
            return Ok(Status::Failed);
        }
        overrides["mcp_servers"] = json!(
            settings["mcp_servers"]
                .as_object()
                .expect("checked MCP map")
                .keys()
                .map(|name| (name.clone(), json!({"enabled":false})))
                .collect::<serde_json::Map<_, _>>()
        );
        self.check_turns(overrides, summary).await
    }
    async fn cleanup(&mut self) -> Result<(), Error> {
        let utilities = self.utilities.shutdown().await;
        if let Some(catalog) = self.catalog.take() {
            let _ = catalog.await;
        }
        if let Some(opening) = self.opening.take()
            && let Ok(Ok(client)) = opening.await
        {
            client.close().await;
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.close().await;
        }
        if let Some(client) = self.client.take() {
            client.close().await;
        }
        if let Some(handler) = self.handler.take() {
            handler.abort();
            let _ = handler.await;
        }
        utilities
    }
}
pub(super) async fn execute(
    spec: Spec,
    selected: NewSelection,
    mut cancel: watch::Receiver<bool>,
    total: Duration,
    summary: Duration,
) -> Result<Report, Error> {
    let selected = Arc::new(selected);
    let mut context = Context {
        spec,
        selected: selected.clone(),
        evidence: Evidence::default(),
        tools: Tools::new()?,
        utilities: Runner::new(1)?,
        catalog: None,
        opening: None,
        client: None,
        runtime: None,
        handler: None,
    };
    let (cancelled, result) = if *cancel.borrow() {
        (
            true,
            Err(Error::local(
                ErrorKind::Closed,
                "connection check cancelled",
            )),
        )
    } else {
        tokio::select! {
            result=context.run(summary)=>(false,result),
            _=cancel.changed()=>(true,Err(Error::local(ErrorKind::Closed,"connection check cancelled"))),
            _=tokio::time::sleep(total)=>(false,Err(Error::local(ErrorKind::Timeout,"connection check timed out"))),
        }
    };
    context.cleanup().await?;
    if cancelled || *cancel.borrow() {
        return Err(Error::local(
            ErrorKind::Closed,
            "connection check cancelled",
        ));
    }
    let status = match result {
        Ok(status) => status,
        Err(error) => {
            if context.evidence.basic_ready {
                Status::Ready
            } else {
                policy::from_error(&error)
            }
        }
    };
    Ok(Report::new(status, &selected, context.evidence))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;
    #[test]
    fn sdk_environment_preserves_tls_configuration_and_home_without_run_authority() {
        let mut environment = BTreeMap::from([
            ("HOME".into(), "/synthetic/home".into()),
            ("CODEX_HOME".into(), "/synthetic/old".into()),
            ("SSL_CERT_FILE".into(), "/synthetic/ca.pem".into()),
            ("TMUX".into(), "unrelated".into()),
            ("AGENT_SERVER_TOKEN".into(), "unrelated".into()),
            ("AGENTSDOCK_CHAT_ID".into(), "unrelated".into()),
            ("OPENAI_API_KEY".into(), "normal-key".into()),
            ("https_proxy".into(), "unrelated".into()),
        ]);
        #[cfg(unix)]
        let hidden = OsString::from_vec(b"AGENTSDOCK\xffAUTH".to_vec());
        #[cfg(windows)]
        let hidden = OsString::from("AgentsDock_Test");
        environment.insert(hidden.clone(), "unrelated".into());
        let context=Context {spec:Spec {executable:"/nonexistent".into(),workspace:"/synthetic/check".into(),environment},
            selected:Arc::new(NewSelection::parse(&json!({"base_url":"https://probe.example.invalid/v1","api_key":"probe-key","model":"model"})).unwrap()),
            evidence:Evidence::default(),tools:Tools::new().unwrap(),utilities:Runner::new(1).unwrap(),catalog:None,opening:None,client:None,runtime:None,handler:None};
        let config = context.selected.configure(Config::new(
            context.spec.executable.clone(),
            context.spec.workspace.clone(),
            context.environment(),
        ));
        let env = &config.environment;
        assert_eq!(env[&OsString::from("HOME")], "/synthetic/home");
        assert_eq!(env[&OsString::from("SSL_CERT_FILE")], "/synthetic/ca.pem");
        assert_eq!(env[&OsString::from("CODEX_HOME")], "/synthetic/check");
        for key in [
            "TMUX",
            "AGENT_SERVER_TOKEN",
            "AGENTSDOCK_CHAT_ID",
            "OPENAI_API_KEY",
            "https_proxy",
        ] {
            assert!(!env.contains_key(&OsString::from(key)));
        }
        assert!(!env.contains_key(&hidden));
    }
}
