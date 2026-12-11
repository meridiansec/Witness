pub mod flows;
pub mod jscout;

use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;

use crate::{
    database::Database,
    error::{Result, WitnessError},
    event_bus::{Event, PluginEvent},
    state::AppState,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const DISPATCH_TICK: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginSettings {
    pub enabled: BTreeMap<String, bool>,
    pub config: BTreeMap<String, Value>,
}

impl PluginSettings {
    pub fn is_enabled(&self, id: &str) -> bool {
        if id == flows::ID {
            return true;
        }
        self.enabled.get(id).copied().unwrap_or(false)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

pub trait Plugin: Send + Sync {
    fn id(&self) -> &'static str;

    fn name(&self) -> &'static str;

    fn description(&self) -> &'static str;

    fn default_config(&self) -> Value;

    fn normalize_config(&self, config: Value) -> Result<Value>;

    fn on_enabled<'a>(&'a self, _state: &'a AppState) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn on_disabled<'a>(&'a self, _state: &'a AppState) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn on_event<'a>(
        &'a self,
        _state: &'a AppState,
        _config: &'a Value,
        _event: &'a Event,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn on_tick<'a>(&'a self, _state: &'a AppState, _config: &'a Value) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

#[derive(Clone)]
pub struct PluginRegistry {
    jscout: Arc<jscout::JScoutPlugin>,
    flows: Arc<flows::FlowsPlugin>,
    started: Arc<AtomicBool>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self {
            jscout: Arc::new(jscout::JScoutPlugin::new()),
            flows: Arc::new(flows::FlowsPlugin::new()),
            started: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn jscout(&self) -> &Arc<jscout::JScoutPlugin> {
        &self.jscout
    }

    pub fn flows(&self) -> &Arc<flows::FlowsPlugin> {
        &self.flows
    }

    pub fn all(&self) -> Vec<Arc<dyn Plugin>> {
        let jscout: Arc<dyn Plugin> = self.jscout.clone();
        let flows: Arc<dyn Plugin> = self.flows.clone();
        vec![jscout, flows]
    }

    pub fn find(&self, id: &str) -> Option<Arc<dyn Plugin>> {
        self.all().into_iter().find(|plugin| plugin.id() == id)
    }

    pub fn start(&self, state: &AppState) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        for plugin in self.all() {
            spawn_dispatcher(plugin, state.clone());
        }
    }

    pub async fn list(&self, state: &AppState) -> Vec<PluginInfo> {
        let settings = state.settings.read().await;
        self.all()
            .into_iter()
            .map(|plugin| PluginInfo {
                id: plugin.id().to_string(),
                name: plugin.name().to_string(),
                description: plugin.description().to_string(),
                enabled: settings.plugins.is_enabled(plugin.id()),
            })
            .collect()
    }

    pub async fn set_enabled(
        &self,
        state: &AppState,
        id: &str,
        enabled: bool,
    ) -> Result<PluginSettings> {
        let plugin = self
            .find(id)
            .ok_or_else(|| invalid(format!("unknown plugin: {id}")))?;
        let (plugins, was_enabled) = {
            let mut guard = state.settings.write().await;
            let mut updated = guard.clone();
            let was_enabled = updated.plugins.is_enabled(id);
            updated.plugins.enabled.insert(id.to_string(), enabled);
            crate::settings::save_global(&updated)?;
            let plugins = updated.plugins.clone();
            *guard = updated;
            (plugins, was_enabled)
        };
        if enabled && !was_enabled {
            plugin.on_enabled(state).await;
        } else if !enabled && was_enabled {
            plugin.on_disabled(state).await;
        }
        state.event_bus.publish(Event::Plugin(PluginEvent {
            plugin_id: id.to_string(),
            name: "stateChanged".into(),
            data: serde_json::json!({ "enabled": enabled }),
        }));
        Ok(plugins)
    }

    pub async fn config_value(&self, state: &AppState, id: &str) -> Result<Value> {
        let plugin = self
            .find(id)
            .ok_or_else(|| invalid(format!("unknown plugin: {id}")))?;
        let stored = state.settings.read().await.plugins.config.get(id).cloned();
        Ok(resolve_config(plugin.as_ref(), stored))
    }

    pub async fn save_config(&self, state: &AppState, id: &str, config: Value) -> Result<Value> {
        let plugin = self
            .find(id)
            .ok_or_else(|| invalid(format!("unknown plugin: {id}")))?;
        let normalized = plugin.normalize_config(config)?;
        let mut guard = state.settings.write().await;
        let mut updated = guard.clone();
        updated
            .plugins
            .config
            .insert(id.to_string(), normalized.clone());
        crate::settings::save_global(&updated)?;
        *guard = updated;
        Ok(normalized)
    }
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Other(anyhow::anyhow!(message.into()))
}

pub(crate) async fn with_database<T, F>(state: &AppState, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Database) -> Result<T> + Send + 'static,
{
    let guard = state.database_reader.acquire().await;
    tokio::task::spawn_blocking(move || {
        let database = guard
            .as_ref()
            .ok_or_else(|| WitnessError::Project("no project is open".into()))?;
        work(database)
    })
    .await
    .map_err(|error| invalid(format!("plugin database task failed: {error}")))?
}

pub(crate) async fn with_database_write<T, F>(state: &AppState, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Database) -> Result<T> + Send + 'static,
{
    let _save_guard = state.project_save_lock.lock().await;
    let database = state.database.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut guard = database.blocking_lock();
        let database = guard
            .as_mut()
            .ok_or_else(|| WitnessError::Project("no project is open".into()))?;
        work(database)
    })
    .await
    .map_err(|error| invalid(format!("plugin database task failed: {error}")))??;
    state.project.write().await.mark_dirty();
    Ok(result)
}

fn resolve_config(plugin: &dyn Plugin, stored: Option<Value>) -> Value {
    match stored {
        Some(value) => plugin
            .normalize_config(value)
            .unwrap_or_else(|_| plugin.default_config()),
        None => plugin.default_config(),
    }
}

async fn enabled_config(state: &AppState, plugin: &Arc<dyn Plugin>) -> Option<Value> {
    let stored = {
        let settings = state.settings.read().await;
        if !settings.plugins.is_enabled(plugin.id()) {
            return None;
        }
        settings.plugins.config.get(plugin.id()).cloned()
    };
    Some(resolve_config(plugin.as_ref(), stored))
}

fn spawn_dispatcher(plugin: Arc<dyn Plugin>, state: AppState) {
    tauri::async_runtime::spawn(async move {
        let mut receiver = state.event_bus.subscribe(None);
        let mut ticker = tokio::time::interval(DISPATCH_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = receiver.recv() => match received {
                    Ok(event) => {
                        if matches!(event, Event::Forward(_) | Event::Log(_)) {
                            continue;
                        }
                        if let Some(config) = enabled_config(&state, &plugin).await {
                            plugin.on_event(&state, &config, &event).await;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
                _ = ticker.tick() => {
                    if let Some(config) = enabled_config(&state, &plugin).await {
                        plugin.on_tick(&state, &config).await;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    async fn store_config(state: &AppState, id: &str, config: Value) {
        state
            .settings
            .write()
            .await
            .plugins
            .config
            .insert(id.into(), config);
    }

    mod plugin_settings {
        use super::*;

        #[test]
        fn treats_a_plugin_without_a_stored_flag_as_disabled() {
            let settings = PluginSettings {
                enabled: BTreeMap::from([(flows::ID.to_string(), true)]),
                ..PluginSettings::default()
            };

            assert!(!settings.is_enabled(jscout::ID));
        }

        #[test]
        fn treats_flows_as_always_enabled() {
            let settings = PluginSettings {
                enabled: BTreeMap::from([(flows::ID.to_string(), false)]),
                ..PluginSettings::default()
            };

            assert!(settings.is_enabled(flows::ID));
            assert!(PluginSettings::default().is_enabled(flows::ID));
        }
    }

    mod list {
        use super::*;

        #[tokio::test]
        async fn reports_the_enabled_state_of_each_plugin() {
            let state = AppState::new();
            state
                .settings
                .write()
                .await
                .plugins
                .enabled
                .insert(jscout::ID.into(), true);

            let plugins = state.plugins.list(&state).await;

            let enabled: Vec<(&str, bool)> = plugins
                .iter()
                .map(|plugin| (plugin.id.as_str(), plugin.enabled))
                .collect();
            assert_eq!(enabled, [(jscout::ID, true), (flows::ID, true)]);
        }
    }

    mod config_value {
        use super::*;

        #[tokio::test]
        async fn returns_the_default_configuration_when_none_is_stored() {
            let state = AppState::new();

            let config = state.plugins.config_value(&state, flows::ID).await;

            assert_eq!(
                config.expect("read config"),
                state.plugins.flows().default_config()
            );
        }

        #[tokio::test]
        async fn fills_fields_missing_from_the_stored_configuration() {
            let state = AppState::new();
            store_config(&state, jscout::ID, json!({ "scanWhen": "live" })).await;

            let config = state
                .plugins
                .config_value(&state, jscout::ID)
                .await
                .expect("read config");

            let defaults = state.plugins.jscout().default_config();
            assert_eq!(config["scanWhen"], "live");
            assert_eq!(config["maxBodyKb"], defaults["maxBodyKb"]);
        }

        #[tokio::test]
        async fn falls_back_to_the_default_when_the_stored_configuration_is_invalid() {
            let state = AppState::new();
            store_config(&state, flows::ID, json!({ "maxRunsPerFlow": 0 })).await;

            let config = state.plugins.config_value(&state, flows::ID).await;

            assert_eq!(
                config.expect("read config"),
                state.plugins.flows().default_config()
            );
        }
    }

    mod save_config {
        use super::*;

        #[tokio::test]
        async fn rejects_an_invalid_configuration_without_storing_it() {
            let state = AppState::new();
            store_config(&state, flows::ID, json!({ "maxRunsPerFlow": 25 })).await;

            let result = state
                .plugins
                .save_config(&state, flows::ID, json!({ "maxRunsPerFlow": 0 }))
                .await;

            assert!(result.is_err());
            assert_eq!(
                state.settings.read().await.plugins.config.get(flows::ID),
                Some(&json!({ "maxRunsPerFlow": 25 }))
            );
        }
    }

    mod plugin_registry {
        use super::*;

        #[tokio::test]
        async fn rejects_an_unknown_plugin_id_in_every_operation() {
            let state = AppState::new();
            let registry = &state.plugins;

            assert!(registry.set_enabled(&state, "scanner", true).await.is_err());
            assert!(registry.config_value(&state, "scanner").await.is_err());
            assert!(registry
                .save_config(&state, "scanner", Value::Null)
                .await
                .is_err());
        }
    }
}
