//! Session settings transition. Runtime/catalog observations are explicit data
//! ports; this module never reads credentials, runs SDKs or publishes events.
use crate::{Error, Mutation, Result, identity, ordering, policy, scalar, title};
use serde_json::{Value, json};

const RUNTIME_FIELDS: [&str; 6] = [
    "codex_provider",
    "codex_provider_revision",
    "codex_provider_binding",
    "model",
    "effort",
    "_codex_provider_removed",
];
pub struct Context<'a> {
    pub default_backend: &'a str,
    pub defaults: &'a Value,
    pub max_prompt_chars: usize,
    pub subagent_control: &'a Value,
    pub now: &'a str,
}
pub struct Request {
    pub patch: Value,
    pub runtime: Value,
    pub defaults: Value,
    pub max_prompt_chars: usize,
    pub subagent_control: Value,
    pub default_backend: String,
    pub now: String,
}
pub struct Plan {
    pub backend: Mutation,
    pub settings: Mutation,
    pub backend_event: Option<Value>,
    pub cancel_title: bool,
    pub restore_runtime_on_failure: bool,
    pub restore_jobs_on_failure: bool,
}
impl Plan {
    pub fn wire(self) -> Value {
        json!({"backend":self.backend.wire(),"settings":self.settings.wire(),"backend_event":self.backend_event,
            "cancel_title":self.cancel_title,"restore_runtime_on_failure":self.restore_runtime_on_failure,
            "restore_jobs_on_failure":self.restore_jobs_on_failure})
    }
    pub fn apply(&self, session: &mut Value) -> Result<()> {
        self.backend.apply(session)?;
        self.settings.apply(session)
    }
}
fn has(patch: &Value, key: &str) -> bool {
    patch.as_object().is_some_and(|p| p.contains_key(key))
}
fn any(patch: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| has(patch, key))
}
fn put(session: &mut Value, key: &str, value: Value) {
    session
        .as_object_mut()
        .expect("validated session object")
        .insert(key.into(), value);
}
fn remove(session: &mut Value, keys: &[&str]) {
    let map = session.as_object_mut().expect("validated session object");
    for key in keys {
        map.remove(*key);
    }
}
fn selection(row: &Value) -> Value {
    Value::Object(
        RUNTIME_FIELDS
            .into_iter()
            .map(|key| (key.into(), row[key].clone()))
            .collect(),
    )
}
fn choice(value: &Value) -> Result<&str> {
    match value {
        Value::Null => Ok("default"),
        Value::String(value) if matches!(value.as_str(), "default" | "custom") => Ok(value),
        _ => Err(Error::Rule(
            400,
            "Codex provider must be default or custom.",
        )),
    }
}
fn identity_field(backend: &str) -> &'static str {
    // Preserve the existing update transition, including parked inactive IDs.
    match backend {
        "claude" => "claude_session_id",
        "cursor" => "cursor_session_id",
        "opencode" => "opencode_session_id",
        _ => "codex_thread_id",
    }
}
fn effective_opencode(session: &Value, default: &str) -> String {
    let value = scalar::or_string(&session["opencode_permission_mode"], default);
    let value = scalar::trim(&value);
    if ["default", "full_access", "plan"].contains(&value) {
        value.into()
    } else {
        default.into()
    }
}
fn difference(before: &Value, after: &Value) -> Mutation {
    let old = before.as_object().expect("validated session object");
    let new = after.as_object().expect("validated session object");
    let mut patch = Mutation::default();
    for (key, value) in new {
        if old.get(key) != Some(value) {
            patch.set.insert(key.clone(), value.clone());
        }
    }
    // Removals belong to fixed domain fields, never arbitrary caller keys.
    for key in [
        "_title_auto_value",
        "_title_seed",
        "opencode_session_cwd",
        "opencode_instruction_hash",
        "opencode_instruction_version",
        "_codex_subagent_limit_reset_pending",
        "gemini_permission_modes",
        "_codex_provider_pending",
    ] {
        if old.contains_key(key) && !new.contains_key(key) {
            patch.remove.push(key);
        }
    }
    patch
}
pub fn plan(
    session: &Value,
    patch: &Value,
    runtime: &Value,
    peers: &[Value],
    context: &Context<'_>,
) -> Result<Plan> {
    if !session.is_object() || !patch.is_object() || !runtime.is_object() {
        return Err(Error::Invalid("Session update requires objects"));
    }
    if has(patch, "subagent_limit") {
        policy::subagent_limit(&patch["subagent_limit"], context.subagent_control)?;
    }
    let previous_title = title::runtime_key(session, context.default_backend);
    let current = scalar::or_string(&session["backend"], context.default_backend).to_lowercase();
    let prospective =
        scalar::or_string(&runtime["backend"], context.default_backend).to_lowercase();
    let backend_changed = prospective != current;
    let provider_changed = runtime["codex_provider"] != choice(&session["codex_provider"])?
        || runtime["provider_connection"]
            != json!(scalar::or_string(
                &session["provider_connection"],
                "default"
            ));
    let old_section = ordering::section(session);
    let old_opencode = effective_opencode(
        session,
        context.defaults["opencode_permission_mode"]
            .as_str()
            .unwrap_or("default"),
    );
    let old_opencode_id = if current == "opencode" {
        scalar::trim(&scalar::or_string(
            identity::provider_id(session, context.default_backend),
            "",
        ))
        .to_owned()
    } else {
        String::new()
    };
    let previous_effort = if has(patch, "effort") {
        patch["effort"].clone()
    } else if backend_changed {
        Value::Null
    } else {
        session["effort"].clone()
    };
    let reset_effort =
        has(patch, "model") && !has(patch, "effort") && runtime["effort"] != previous_effort;
    let mut row = session.clone();
    let mut event = None;
    if has(patch, "backend") && !patch["backend"].is_null() {
        let backend = scalar::string(&patch["backend"]).to_lowercase();
        if !["claude", "codex", "cursor", "gemini", "opencode"].contains(&backend.as_str()) {
            return Err(Error::Rule(
                400,
                "backend must be one of ['claude', 'codex', 'cursor', 'gemini', 'opencode']",
            ));
        }
        let old = if scalar::truth(&row["backend"]) {
            row["backend"].clone()
        } else {
            json!(context.default_backend)
        };
        if old != backend {
            if identity::backend_locked(&row) {
                return Err(Error::Rule(
                    409,
                    "backend is locked after the chat starts; fork or create a new chat to use another backend",
                ));
            }
            if scalar::truth(&row["session_id"]) {
                let id = row["session_id"].clone();
                put(
                    &mut row,
                    identity_field(old.as_str().unwrap_or(context.default_backend)),
                    id,
                );
            }
            let id = row[identity_field(&backend)].clone();
            put(&mut row, "session_id", id);
            put(&mut row, "backend", json!(backend));
            if !has(patch, "model") {
                put(&mut row, "model", Value::Null);
            }
            if !has(patch, "effort") {
                put(&mut row, "effort", Value::Null);
            }
            event = Some(json!({"old":old,"new":backend}));
        }
    }
    let backend_patch = difference(session, &row);
    let after_backend = row.clone();
    if has(patch, "codex_provider") || backend_changed {
        for key in [
            "codex_provider",
            "codex_provider_binding",
            "codex_provider_revision",
        ] {
            put(&mut row, key, runtime[key].clone());
        }
    }
    if has(patch, "provider_connection") || backend_changed {
        for key in ["provider_connection", "provider_connection_revision"] {
            put(&mut row, key, runtime[key].clone());
        }
    }
    if provider_changed {
        for key in ["model", "effort"] {
            put(&mut row, key, runtime[key].clone());
        }
    }
    for key in ["title", "folder", "cwd"] {
        if has(patch, key) && !patch[key].is_null() {
            put(&mut row, key, patch[key].clone());
            if key == "title" {
                put(&mut row, "_title_source", json!("manual"));
                remove(&mut row, &["_title_auto_value", "_title_seed"]);
            }
        }
    }
    if has(patch, "ask_only") {
        put(
            &mut row,
            "ask_only",
            json!(scalar::truth(&patch["ask_only"])),
        );
    }
    if !patch["auto_title_enabled"].is_null() {
        put(
            &mut row,
            "auto_title_enabled",
            json!(scalar::truth(&patch["auto_title_enabled"])),
        );
    }
    for key in policy::FIELDS {
        if !has(patch, key) {
            continue;
        }
        let default = if key == "gemini_permission_mode" {
            "default"
        } else {
            context.defaults[key]
                .as_str()
                .ok_or(Error::Invalid("Missing permission default"))?
        };
        put(
            &mut row,
            key,
            policy::permission(key, &patch[key], default)?,
        );
    }
    if current == "opencode"
        && prospective == "opencode"
        && has(patch, "opencode_permission_mode")
        && !old_opencode_id.is_empty()
        && effective_opencode(
            &row,
            context.defaults["opencode_permission_mode"]
                .as_str()
                .unwrap_or("default"),
        ) != old_opencode
    {
        put(&mut row, "opencode_session_id", Value::Null);
        put(&mut row, "session_id", Value::Null);
        remove(
            &mut row,
            &[
                "opencode_session_cwd",
                "opencode_instruction_hash",
                "opencode_instruction_version",
            ],
        );
    }
    if has(patch, "codex_permission_profile") {
        put(
            &mut row,
            "codex_permission_profile",
            policy::profile(&patch["codex_permission_profile"])?,
        );
    }
    if has(patch, "subagent_limit") {
        remove(&mut row, &["_codex_subagent_limit_reset_pending"]);
        put(&mut row, "subagent_limit", patch["subagent_limit"].clone());
    }
    if has(patch, "system_prompt") {
        put(
            &mut row,
            "system_prompt",
            policy::system_prompt(&patch["system_prompt"], context.max_prompt_chars)?,
        );
    }
    if any(patch, &["cwd", "backend", "provider_connection"]) {
        remove(&mut row, &["gemini_permission_modes"]);
    }
    for key in ["model", "effort"] {
        if has(patch, key) {
            put(&mut row, key, runtime[key].clone());
        }
    }
    if reset_effort {
        put(&mut row, "effort", runtime["effort"].clone());
    }
    if runtime["codex_provider"] == "custom"
        && any(patch, &["backend", "codex_provider", "model", "effort"])
    {
        for key in [
            "model",
            "effort",
            "codex_provider_binding",
            "codex_provider_revision",
        ] {
            put(&mut row, key, runtime[key].clone());
        }
    }
    if has(patch, "pinned") && !patch["pinned"].is_null() {
        let pinned = scalar::truth(&patch["pinned"]);
        if pinned && !scalar::truth(&row["pinned"]) {
            put(&mut row, "pinned_at", json!(context.now));
        } else if !pinned {
            put(&mut row, "pinned_at", Value::Null);
        }
        put(&mut row, "pinned", json!(pinned));
    }
    if has(patch, "archived") && !patch["archived"].is_null() {
        let archived = scalar::truth(&patch["archived"]);
        if archived && !scalar::truth(&row["archived"]) {
            put(&mut row, "archived_at", json!(context.now));
        } else if !archived {
            put(&mut row, "archived_at", Value::Null);
        }
        put(&mut row, "archived", json!(archived));
        if archived {
            put(&mut row, "pinned", json!(false));
            put(&mut row, "pinned_at", Value::Null);
        }
    }
    let new_section = ordering::section(&row);
    if new_section != old_section {
        put(
            &mut row,
            "sort_order",
            json!(ordering::top_order(peers, &new_section, row_id(session))),
        );
    }
    let restore_runtime = any(
        patch,
        &[
            "codex_provider",
            "provider_connection",
            "subagent_limit",
            "model",
            "effort",
        ],
    ) || scalar::truth(&session["_codex_provider_pending"]);
    if restore_runtime
        && current == "codex"
        && prospective == "codex"
        && (has(patch, "codex_provider") || scalar::truth(&session["_codex_provider_pending"]))
    {
        let desired = selection(runtime);
        let active = selection(session);
        for (key, value) in active.as_object().expect("selection is object") {
            put(&mut row, key, value.clone());
        }
        if desired != active {
            put(&mut row, "_codex_provider_pending", desired);
        } else {
            remove(&mut row, &["_codex_provider_pending"]);
        }
    }
    let cancel_title = has(patch, "title")
        || title::runtime_key(&row, context.default_backend) != previous_title
        || patch["auto_title_enabled"] == false
        || patch["archived"] == true;
    put(&mut row, "updated_at", json!(context.now));
    Ok(Plan {
        backend: backend_patch,
        settings: difference(&after_backend, &row),
        backend_event: event,
        cancel_title,
        restore_runtime_on_failure: restore_runtime,
        restore_jobs_on_failure: has(patch, "provider_jobs_access"),
    })
}
fn row_id(row: &Value) -> Option<&str> {
    row["id"].as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn defaults() -> Value {
        json!({"claude_permission_mode":"default","cursor_permission_mode":"default","opencode_permission_mode":"default","codex_approval_policy":"never","codex_sandbox_mode":"danger-full-access","codex_approvals_reviewer":"user","provider_jobs_access":"full"})
    }
    #[test]
    fn backend_effect_and_settings_are_separate_and_preserve_unknown_fields() {
        let original = json!({"id":"a","backend":"codex","title":"New chat","codex_provider":"default","provider_connection":"default","folder":"General","private":{"token":"opaque"}});
        let runtime = json!({"backend":"claude","codex_provider":"default","provider_connection":"default","model":"native-model","effort":null});
        let context = Context {
            default_backend: "codex",
            defaults: &defaults(),
            max_prompt_chars: 5,
            subagent_control: &Value::Null,
            now: "now",
        };
        let plan = plan(
            &original,
            &json!({"backend":"claude","title":"Manual","system_prompt":" 文本 "}),
            &runtime,
            &[],
            &context,
        )
        .unwrap();
        assert_eq!(
            plan.backend_event,
            Some(json!({"old":"codex","new":"claude"}))
        );
        assert!(plan.cancel_title);
        let mut row = original.clone();
        plan.backend.apply(&mut row).unwrap();
        assert_eq!(row["backend"], "claude");
        assert_eq!(row["title"], "New chat");
        plan.settings.apply(&mut row).unwrap();
        assert_eq!(row["title"], "Manual");
        assert_eq!(row["system_prompt"], "文本");
        assert_eq!(row["private"], original["private"]);
    }
    #[test]
    fn invalid_settings_never_mutate_input_and_report_public_error_contract() {
        let row = json!({"id":"a","backend":"codex","codex_provider":"default"});
        let context = Context {
            default_backend: "codex",
            defaults: &defaults(),
            max_prompt_chars: 3,
            subagent_control: &json!({"supported":false,"message":"unsupported native runtime"}),
            now: "now",
        };
        let runtime =
            json!({"backend":"codex","codex_provider":"default","provider_connection":"default"});
        let error = plan(
            &row,
            &json!({"provider_jobs_access":"invalid","title":"do not apply"}),
            &runtime,
            &[],
            &context,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.to_string(),
            "provider_jobs_access must be one of ['blocked', 'full', 'read_only']"
        );
        assert!(row.get("title").is_none());
        assert!(matches!(
            plan(
                &row,
                &json!({"subagent_limit":true}),
                &runtime,
                &[],
                &context
            ),
            Err(Error::Rule(422, _))
        ));
        assert!(matches!(
            plan(&row, &json!({"subagent_limit":2}), &runtime, &[], &context),
            Err(Error::Message(409, _))
        ));
        assert!(
            plan(
                &row,
                &json!({"system_prompt":"中文😀"}),
                &runtime,
                &[],
                &context
            )
            .is_ok()
        );
        assert!(
            plan(
                &row,
                &json!({"system_prompt":"中文😀x"}),
                &runtime,
                &[],
                &context
            )
            .is_err()
        );
    }
}
