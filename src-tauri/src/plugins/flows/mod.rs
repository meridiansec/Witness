use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{invalid, with_database, with_database_write, Plugin};
use crate::{
    database::flows::{
        FlowRecord, FlowRunRecord, FlowRunSummary, FlowSummary, NewFlowRun, MAX_FLOW_DOC_BYTES,
        MAX_RUN_DOC_BYTES,
    },
    error::Result,
    event_bus::{Event, PluginEvent},
    state::AppState,
};

pub const ID: &str = "flows";

const MAX_STEPS: usize = 200;
const MAX_ID_CHARS: usize = 100;
const MAX_NAME_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 2_000;
const MAX_SUMMARY_CHARS: usize = 500;
const MAX_SCOPE_HOSTS: usize = 500;
const RUN_LIST_LIMIT: u32 = 1000;
const RUN_STATUSES: &[&str] = &["passed", "failed", "cancelled", "blocked"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FlowsConfig {
    pub max_runs_per_flow: u32,
}

impl Default for FlowsConfig {
    fn default() -> Self {
        Self {
            max_runs_per_flow: 1000,
        }
    }
}

impl FlowsConfig {
    pub fn from_value(value: Value) -> Result<Self> {
        let config: Self = if value.is_null() {
            Self::default()
        } else {
            serde_json::from_value(value)
                .map_err(|error| invalid(format!("invalid Flows configuration: {error}")))?
        };
        if !(1..=1000).contains(&config.max_runs_per_flow) {
            return Err(invalid("maxRunsPerFlow must be between 1 and 1000"));
        }
        Ok(config)
    }
}

#[derive(Debug, Default)]
pub struct FlowsPlugin;

impl FlowsPlugin {
    pub fn new() -> Self {
        Self
    }

    pub async fn get_config(&self, state: &AppState) -> Result<FlowsConfig> {
        let value = state.plugins.config_value(state, ID).await?;
        FlowsConfig::from_value(value)
    }

    pub async fn set_config(&self, state: &AppState, config: FlowsConfig) -> Result<FlowsConfig> {
        let value = serde_json::to_value(&config)?;
        let stored = state.plugins.save_config(state, ID, value).await?;
        FlowsConfig::from_value(stored)
    }

    pub async fn list(&self, state: &AppState) -> Result<Vec<FlowSummary>> {
        with_database(state, |db| db.flows_list()).await
    }

    pub async fn get(&self, state: &AppState, id: String) -> Result<Option<FlowRecord>> {
        with_database(state, move |db| db.flows_get(&id)).await
    }

    pub async fn save(
        &self,
        state: &AppState,
        id: String,
        name: String,
        description: String,
        doc: Value,
    ) -> Result<FlowSummary> {
        let id = validate_id(&id)?;
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(invalid("a flow needs a name"));
        }
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(invalid(format!(
                "flow names are limited to {MAX_NAME_CHARS} characters"
            )));
        }
        let description = clip(description.trim(), MAX_DESCRIPTION_CHARS);
        let step_count = validate_flow_doc(&doc)?;

        let summary = with_database_write(state, move |db| {
            db.flows_save(&id, &name, &description, step_count, &doc)
        })
        .await?;
        self.emit(state, "changed", json!({ "flowId": summary.id }));
        Ok(summary)
    }

    pub async fn delete(&self, state: &AppState, id: String) -> Result<bool> {
        let removed = with_database_write(state, {
            let id = id.clone();
            move |db| db.flows_delete(&id)
        })
        .await?;
        if removed {
            self.emit(state, "changed", json!({ "flowId": id }));
        }
        Ok(removed)
    }

    pub async fn list_runs(
        &self,
        state: &AppState,
        flow_id: String,
    ) -> Result<Vec<FlowRunSummary>> {
        with_database(state, move |db| db.flow_runs_list(&flow_id, RUN_LIST_LIMIT)).await
    }

    pub async fn get_run(&self, state: &AppState, id: String) -> Result<Option<FlowRunRecord>> {
        with_database(state, move |db| db.flow_run_get(&id)).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn save_run(
        &self,
        state: &AppState,
        id: String,
        flow_id: String,
        started_at: String,
        finished_at: String,
        status: String,
        summary: String,
        doc: Value,
    ) -> Result<FlowRunSummary> {
        let id = validate_id(&id)?;
        let flow_id = validate_id(&flow_id)?;
        if !RUN_STATUSES.contains(&status.as_str()) {
            return Err(invalid(format!("unknown run status: {status}")));
        }
        if !doc.is_object() {
            return Err(invalid("a run document must be a JSON object"));
        }
        if serde_json::to_string(&doc)?.len() > MAX_RUN_DOC_BYTES {
            return Err(invalid("the run is too large to store"));
        }
        let summary = clip(summary.trim(), MAX_SUMMARY_CHARS);
        let keep = self.get_config(state).await?.max_runs_per_flow;

        with_database_write(state, move |db| {
            db.flow_run_save(
                &NewFlowRun {
                    id: &id,
                    flow_id: &flow_id,
                    started_at: &started_at,
                    finished_at: &finished_at,
                    status: &status,
                    summary: &summary,
                    doc: &doc,
                },
                keep,
            )
        })
        .await
    }

    pub async fn delete_runs(
        &self,
        state: &AppState,
        flow_id: String,
        run_id: Option<String>,
    ) -> Result<usize> {
        with_database_write(state, move |db| {
            db.flow_runs_delete(&flow_id, run_id.as_deref())
        })
        .await
    }

    pub async fn out_of_scope_hosts(
        &self,
        state: &AppState,
        hosts: Vec<String>,
    ) -> Result<Vec<String>> {
        if hosts.len() > MAX_SCOPE_HOSTS {
            return Err(invalid(format!(
                "at most {MAX_SCOPE_HOSTS} hosts can be checked at once"
            )));
        }
        let mut blocked = Vec::new();
        for host in hosts {
            let bare = host_without_port(&host);
            if bare.is_empty() || blocked.contains(&host) {
                continue;
            }
            if !state.scope.is_in_scope(&bare).await {
                blocked.push(host);
            }
        }
        Ok(blocked)
    }

    fn emit(&self, state: &AppState, name: &str, data: Value) {
        state.event_bus.publish(Event::Plugin(PluginEvent {
            plugin_id: ID.to_string(),
            name: name.to_string(),
            data,
        }));
    }
}

impl Plugin for FlowsPlugin {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Flows"
    }

    fn description(&self) -> &'static str {
        "Ordered sets of requests where data from one response feeds the next, \
         for testing multi-step processes such as registration or checkout."
    }

    fn default_config(&self) -> Value {
        serde_json::to_value(FlowsConfig::default()).unwrap_or(Value::Null)
    }

    fn normalize_config(&self, config: Value) -> Result<Value> {
        let config = FlowsConfig::from_value(config)?;
        serde_json::to_value(config)
            .map_err(|error| invalid(format!("cannot encode configuration: {error}")))
    }
}

fn clip(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn validate_id(id: &str) -> Result<String> {
    let id = id.trim();
    let valid = !id.is_empty()
        && id.chars().count() <= MAX_ID_CHARS
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    if valid {
        Ok(id.to_string())
    } else {
        Err(invalid(
            "ids must be 1-100 characters of letters, digits, '-' or '_'",
        ))
    }
}

fn validate_flow_doc(doc: &Value) -> Result<i64> {
    let Some(object) = doc.as_object() else {
        return Err(invalid("a flow document must be a JSON object"));
    };
    let steps = object
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("a flow document needs a steps array"))?;
    if steps.len() > MAX_STEPS {
        return Err(invalid(format!(
            "a flow can have at most {MAX_STEPS} steps"
        )));
    }
    if serde_json::to_string(doc)?.len() > MAX_FLOW_DOC_BYTES {
        return Err(invalid("the flow is too large to store (16 MiB limit)"));
    }
    Ok(i64::try_from(steps.len()).unwrap_or(i64::MAX))
}

fn host_without_port(host: &str) -> String {
    let host = host.trim().trim_end_matches('.');
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    match host.rsplit_once(':') {
        Some((name, port))
            if !name.contains(':')
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            name.to_string()
        }
        _ => host.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::{
        database::DatabaseReaders,
        scope::{ScopeEntry, ScopeSnapshot},
        test_support::temp_database,
    };

    async fn state_with_project() -> (TempDir, AppState) {
        let (dir, database) = temp_database();
        let state = AppState::new();
        *state.database.lock().await = Some(database);
        let readers = DatabaseReaders::open_connections(dir.path()).expect("open project readers");
        state.database_reader.install(readers).await;
        (dir, state)
    }

    fn checkout_doc() -> Value {
        json!({ "steps": [{ "name": "Add to cart" }, { "name": "Pay" }] })
    }

    async fn save_flow(state: &AppState, id: &str, name: &str, doc: Value) -> Result<FlowSummary> {
        FlowsPlugin::new()
            .save(state, id.into(), name.into(), String::new(), doc)
            .await
    }

    async fn save_run(
        state: &AppState,
        id: &str,
        started_at: &str,
        status: &str,
        doc: Value,
    ) -> Result<FlowRunSummary> {
        FlowsPlugin::new()
            .save_run(
                state,
                id.into(),
                "checkout".into(),
                started_at.into(),
                started_at.into(),
                status.into(),
                String::new(),
                doc,
            )
            .await
    }

    mod flows_config {
        use super::*;

        #[test]
        fn treats_a_missing_or_empty_configuration_as_the_default() {
            for stored in [Value::Null, json!({})] {
                assert_eq!(
                    FlowsConfig::from_value(stored.clone()).ok(),
                    Some(FlowsConfig::default()),
                    "{stored}"
                );
            }
        }

        #[test]
        fn accepts_run_limits_from_one_to_one_thousand() {
            for limit in [1, 1000] {
                let config = FlowsConfig::from_value(json!({ "maxRunsPerFlow": limit }));

                assert_eq!(
                    config.ok().map(|config| config.max_runs_per_flow),
                    Some(limit)
                );
            }
        }

        #[test]
        fn rejects_run_limits_outside_one_to_one_thousand() {
            for limit in [0, 1001] {
                assert!(
                    FlowsConfig::from_value(json!({ "maxRunsPerFlow": limit })).is_err(),
                    "{limit}"
                );
            }
        }

        #[test]
        fn rejects_a_run_limit_that_is_not_a_number() {
            assert!(FlowsConfig::from_value(json!({ "maxRunsPerFlow": "ten" })).is_err());
        }
    }

    mod save {
        use super::*;

        #[tokio::test]
        async fn stores_the_document_with_its_step_count() {
            let (_dir, state) = state_with_project().await;

            save_flow(&state, "checkout", "Checkout", checkout_doc())
                .await
                .expect("save flow");

            let stored = FlowsPlugin::new()
                .get(&state, "checkout".into())
                .await
                .expect("read flow")
                .expect("flow exists");
            assert_eq!(stored.summary.step_count, 2);
            assert_eq!(stored.doc, checkout_doc());
        }

        #[tokio::test]
        async fn trims_surrounding_whitespace_from_the_id_and_name() {
            let (_dir, state) = state_with_project().await;

            let summary = save_flow(&state, " checkout ", "  Checkout  ", checkout_doc())
                .await
                .expect("save flow");

            assert_eq!(
                (summary.id.as_str(), summary.name.as_str()),
                ("checkout", "Checkout")
            );
        }

        #[tokio::test]
        async fn rejects_an_id_outside_the_allowed_characters() {
            let (_dir, state) = state_with_project().await;
            let too_long = "a".repeat(MAX_ID_CHARS + 1);

            for id in ["", "checkout flow", "../checkout", too_long.as_str()] {
                let result = save_flow(&state, id, "Checkout", checkout_doc()).await;

                assert!(result.is_err(), "{id:?}");
            }
        }

        #[tokio::test]
        async fn rejects_a_blank_name() {
            let (_dir, state) = state_with_project().await;

            let result = save_flow(&state, "checkout", "   ", checkout_doc()).await;

            assert!(result.is_err());
        }

        #[tokio::test]
        async fn limits_names_to_the_maximum_length() {
            let (_dir, state) = state_with_project().await;
            let longest = "n".repeat(MAX_NAME_CHARS);
            let too_long = "n".repeat(MAX_NAME_CHARS + 1);

            assert!(save_flow(&state, "checkout", &longest, checkout_doc())
                .await
                .is_ok());
            assert!(save_flow(&state, "checkout", &too_long, checkout_doc())
                .await
                .is_err());
        }

        #[tokio::test]
        async fn rejects_a_document_without_a_steps_array() {
            let (_dir, state) = state_with_project().await;
            let cases = [
                ("a list", json!([{ "name": "Pay" }])),
                ("no steps", json!({ "name": "Checkout" })),
                ("steps that are not a list", json!({ "steps": "Pay" })),
            ];

            for (name, doc) in cases {
                assert!(
                    save_flow(&state, "checkout", "Checkout", doc)
                        .await
                        .is_err(),
                    "{name}"
                );
            }
        }

        #[tokio::test]
        async fn limits_documents_to_the_maximum_number_of_steps() {
            let (_dir, state) = state_with_project().await;
            let steps =
                |count: usize| json!({ "steps": vec![json!({ "name": "Request" }); count] });

            assert!(save_flow(&state, "checkout", "Checkout", steps(MAX_STEPS))
                .await
                .is_ok());
            assert!(
                save_flow(&state, "checkout", "Checkout", steps(MAX_STEPS + 1))
                    .await
                    .is_err()
            );
        }

        #[tokio::test]
        async fn rejects_a_document_larger_than_the_storage_limit() {
            let (_dir, state) = state_with_project().await;
            let doc = json!({ "steps": [], "notes": "n".repeat(MAX_FLOW_DOC_BYTES) });

            let result = save_flow(&state, "checkout", "Checkout", doc).await;

            assert!(result.is_err());
        }
    }

    mod save_run {
        use super::*;

        #[tokio::test]
        async fn keeps_only_the_most_recent_runs_up_to_the_configured_limit() {
            let (_dir, state) = state_with_project().await;
            state
                .settings
                .write()
                .await
                .plugins
                .config
                .insert(ID.into(), json!({ "maxRunsPerFlow": 2 }));
            save_flow(&state, "checkout", "Checkout", checkout_doc())
                .await
                .expect("save flow");

            for (id, started_at) in [
                ("monday", "2026-03-02T09:00:00Z"),
                ("tuesday", "2026-03-03T09:00:00Z"),
                ("wednesday", "2026-03-04T09:00:00Z"),
            ] {
                save_run(&state, id, started_at, "passed", json!({}))
                    .await
                    .expect("save run");
            }

            let runs = FlowsPlugin::new()
                .list_runs(&state, "checkout".into())
                .await
                .expect("list runs");
            let ids: Vec<&str> = runs.iter().map(|run| run.id.as_str()).collect();
            assert_eq!(ids, ["wednesday", "tuesday"]);
        }

        #[tokio::test]
        async fn rejects_an_unknown_status() {
            let (_dir, state) = state_with_project().await;
            save_flow(&state, "checkout", "Checkout", checkout_doc())
                .await
                .expect("save flow");

            let result = save_run(
                &state,
                "monday",
                "2026-03-02T09:00:00Z",
                "skipped",
                json!({}),
            )
            .await;

            assert!(result.is_err());
        }

        #[tokio::test]
        async fn rejects_a_document_that_is_not_an_object() {
            let (_dir, state) = state_with_project().await;
            save_flow(&state, "checkout", "Checkout", checkout_doc())
                .await
                .expect("save flow");

            let result = save_run(
                &state,
                "monday",
                "2026-03-02T09:00:00Z",
                "passed",
                json!([]),
            )
            .await;

            assert!(result.is_err());
        }
    }

    mod out_of_scope_hosts {
        use super::*;

        async fn state_with_scope(patterns: &[&str]) -> AppState {
            let state = AppState::new();
            let entries = patterns
                .iter()
                .zip(1..)
                .map(|(pattern, id)| ScopeEntry {
                    id,
                    pattern: (*pattern).into(),
                    is_regex: false,
                    include_subdomains: false,
                    is_in_scope: true,
                })
                .collect();
            state.scope.replace(ScopeSnapshot { entries }).await;
            state
        }

        async fn blocked(state: &AppState, hosts: &[&str]) -> Result<Vec<String>> {
            let hosts = hosts.iter().map(|host| (*host).to_string()).collect();
            FlowsPlugin::new().out_of_scope_hosts(state, hosts).await
        }

        #[tokio::test]
        async fn reports_hosts_outside_the_scope() {
            let state = state_with_scope(&["api.example.com"]).await;

            let result = blocked(&state, &["api.example.com", "other.example.com"]).await;

            assert_eq!(result.expect("check hosts"), ["other.example.com"]);
        }

        #[tokio::test]
        async fn ignores_the_port_and_trailing_dot_when_matching_the_scope() {
            let state = state_with_scope(&["api.example.com", "2001:db8::1"]).await;

            let result = blocked(
                &state,
                &[
                    "api.example.com:8443",
                    "api.example.com.",
                    "[2001:db8::1]:8080",
                ],
            )
            .await;

            assert_eq!(result.expect("check hosts"), Vec::<String>::new());
        }

        #[tokio::test]
        async fn reports_each_blocked_host_once() {
            let state = state_with_scope(&["api.example.com"]).await;

            let result = blocked(&state, &["other.example.com", "other.example.com"]).await;

            assert_eq!(result.expect("check hosts"), ["other.example.com"]);
        }

        #[tokio::test]
        async fn rejects_more_hosts_than_the_limit() {
            let state = state_with_scope(&["api.example.com"]).await;
            let hosts = vec!["api.example.com"; MAX_SCOPE_HOSTS + 1];

            assert!(blocked(&state, &hosts).await.is_err());
        }
    }
}
