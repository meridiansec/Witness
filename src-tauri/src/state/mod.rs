use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use rustls::ClientConfig;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::{
    database::{Database, DatabaseReaders},
    event_bus::EventBus,
    logging::LogStore,
    plugins::{PluginRegistry, PluginSettings},
    proxy::InterceptionManager,
    scope::ScopeManager,
    tls::CertificateAuthority,
    worker::{TaskQueue, WorkerPool},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyState {
    pub port: u16,
    pub bind_address: String,
    pub running: bool,
    pub connection_count: usize,
    pub intercepting: bool,
    pub certificate_status: String,
}

impl Default for ProxyState {
    fn default() -> Self {
        Self {
            port: 8080,
            bind_address: "127.0.0.1".into(),
            running: false,
            connection_count: 0,
            intercepting: false,
            certificate_status: "unknown".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectState {
    pub current_project_path: Option<PathBuf>,
    pub archive_path: Option<PathBuf>,
    pub name: Option<String>,
    pub temporary: bool,
    pub dirty: bool,
    pub autosave_interval_seconds: u64,
    #[serde(skip)]
    pub save_generation: u64,
    #[serde(skip)]
    pub working_path_owned: bool,
}

impl Default for ProjectState {
    fn default() -> Self {
        Self {
            current_project_path: None,
            archive_path: None,
            name: None,
            temporary: false,
            dirty: false,
            autosave_interval_seconds: 30,
            save_generation: 0,
            working_path_owned: false,
        }
    }
}

impl ProjectState {
    pub fn mark_dirty(&mut self) {
        if !self.dirty {
            if let Some(path) = self.current_project_path.as_deref() {
                crate::project::mark_working_copy_dirty(path);
            }
        }
        self.dirty = true;
        self.save_generation = self.save_generation.wrapping_add(1);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct UpstreamProxyConfig {
    pub enabled: bool,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl Default for UpstreamProxyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            kind: "http".into(),
            host: String::new(),
            port: 8080,
            username: String::new(),
            password: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct InterceptionRule {
    pub id: String,
    pub enabled: bool,
    pub operator: String,
    pub match_type: String,
    pub relationship: String,
    pub condition: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct MatchReplaceRule {
    pub id: String,
    pub enabled: bool,
    #[serde(default)]
    pub location: String,
    #[serde(rename = "type", default)]
    pub rule_type: String,
    #[serde(rename = "match")]
    pub match_str: String,
    pub replace: String,
    #[serde(default)]
    pub is_regex: bool,
}

impl MatchReplaceRule {
    pub fn effective_type(&self) -> &str {
        if !self.rule_type.is_empty() {
            &self.rule_type
        } else if self.location == "response" {
            "responseBody"
        } else {
            "requestBody"
        }
    }
}

pub const AI_REQUEST_TIMEOUT_MAX_SECONDS: u64 = 180;
pub const AI_REQUEST_TIMEOUT_DEFAULT_SECONDS: u64 = 180;
pub const AI_TURN_STEP_LIMIT_DEFAULT: usize = 300;
pub const AI_TURN_STEP_LIMIT_MAX: usize = 500;
pub const AI_LIMITS_REVISION: u32 = 1;

fn legacy_ai_limits_revision() -> u32 {
    0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct SettingsState {
    pub theme: String,
    pub proxy_port: u16,
    pub proxy_bind_address: String,
    pub proxy_intercepting: bool,
    pub proxy_intercept_mode: String,
    pub intercept_content_types: Vec<String>,
    pub request_interception_rules: Vec<InterceptionRule>,
    pub response_interception_rules: Vec<InterceptionRule>,
    pub certificate_directory: String,
    pub autosave_interval_seconds: u64,
    pub compression_mode: String,
    pub intercept_in_scope_only: bool,
    pub upstream_timeout_seconds: u64,
    pub upstream_proxy: UpstreamProxyConfig,
    pub ignore_upstream_certificate_errors: bool,
    pub worker_threads: usize,
    pub history_limit: usize,
    pub font_size: u8,
    pub message_editor_font_size: u8,
    pub layout_split_percent: u8,
    #[serde(default = "default_shortcut_modifier")]
    pub shortcut_modifier: String,
    pub show_logs_tab: bool,
    #[serde(default)]
    pub match_replace_rules: Vec<MatchReplaceRule>,
    pub ai_enabled: bool,
    pub ai_base_url: String,
    pub ai_model_name: String,
    pub ai_request_timeout_seconds: u64,
    pub ai_turn_step_limit: usize,
    #[serde(default = "legacy_ai_limits_revision")]
    pub ai_limits_revision: u32,
    pub ai_enter_to_send: bool,
    pub ai_api_key_configured: bool,
    pub ai_api_key_prefix: String,
    pub ai_api_key_suffix: String,
    pub ai_api_key_origin: String,
    pub plugins: PluginSettings,
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    pub mcp_read_only: bool,
    pub mcp_token: String,
}

fn default_shortcut_modifier() -> String {
    if cfg!(target_os = "macos") {
        "command".into()
    } else {
        "control".into()
    }
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            proxy_port: 8080,
            proxy_bind_address: "127.0.0.1".into(),
            proxy_intercepting: false,
            proxy_intercept_mode: "none".into(),
            intercept_content_types: Vec::new(),
            request_interception_rules: Vec::new(),
            response_interception_rules: Vec::new(),
            certificate_directory: dirs::home_dir()
                .map(|path| path.join(".witness/certs").display().to_string())
                .unwrap_or_else(|| ".witness/certs".into()),
            autosave_interval_seconds: 30,
            compression_mode: "decompressAll".into(),
            intercept_in_scope_only: false,
            upstream_timeout_seconds: 30,
            upstream_proxy: UpstreamProxyConfig::default(),
            ignore_upstream_certificate_errors: false,
            worker_threads: 4,
            history_limit: 100_000,
            font_size: 14,
            message_editor_font_size: 12,
            layout_split_percent: 46,
            shortcut_modifier: default_shortcut_modifier(),
            show_logs_tab: false,
            ai_enabled: false,
            ai_base_url: String::new(),
            ai_model_name: String::new(),
            ai_request_timeout_seconds: AI_REQUEST_TIMEOUT_DEFAULT_SECONDS,
            ai_turn_step_limit: AI_TURN_STEP_LIMIT_DEFAULT,
            ai_limits_revision: AI_LIMITS_REVISION,
            ai_enter_to_send: true,
            ai_api_key_configured: false,
            ai_api_key_prefix: String::new(),
            ai_api_key_suffix: String::new(),
            ai_api_key_origin: String::new(),
            match_replace_rules: Vec::new(),
            plugins: PluginSettings::default(),
            mcp_enabled: false,
            mcp_port: crate::mcp::DEFAULT_PORT,
            mcp_read_only: true,
            mcp_token: String::new(),
        }
    }
}

impl SettingsState {
    pub fn interception_enabled(&self) -> bool {
        self.proxy_intercepting && self.proxy_intercept_mode != "none"
    }

    pub fn normalize_ai_limits(&mut self) {
        if self.ai_limits_revision < AI_LIMITS_REVISION {
            if self.ai_request_timeout_seconds == 60 {
                self.ai_request_timeout_seconds = AI_REQUEST_TIMEOUT_DEFAULT_SECONDS;
            }
            if self.ai_turn_step_limit == 8 {
                self.ai_turn_step_limit = AI_TURN_STEP_LIMIT_DEFAULT;
            }
            self.ai_limits_revision = AI_LIMITS_REVISION;
        }
        self.ai_request_timeout_seconds = self
            .ai_request_timeout_seconds
            .clamp(1, AI_REQUEST_TIMEOUT_MAX_SECONDS);
        self.ai_turn_step_limit = self.ai_turn_step_limit.clamp(1, AI_TURN_STEP_LIMIT_MAX);
    }

    pub fn bind_legacy_ai_key_origin(&mut self) {
        if self.ai_api_key_configured && self.ai_api_key_origin.is_empty() {
            if let Some(origin) = crate::ai::key_origin(&self.ai_base_url) {
                self.ai_api_key_origin = origin;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub proxy: ProxyState,
    pub project: ProjectState,
    pub settings: SettingsState,
    pub memory_usage_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrafficStatsSnapshot {
    pub requests_processed: u64,
    pub total_requests_sent: u64,
    pub total_responses_received: u64,
    pub packet_loss_percent: f64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub volume_transferred_bytes: u64,
    pub uptime_seconds: u64,
}

#[derive(Clone)]
pub struct TrafficStats {
    started_at: Instant,
    requests_processed: Arc<AtomicU64>,
    total_requests_sent: Arc<AtomicU64>,
    total_responses_received: Arc<AtomicU64>,
    bytes_sent: Arc<AtomicU64>,
    bytes_received: Arc<AtomicU64>,
}

impl Default for TrafficStats {
    fn default() -> Self {
        Self {
            started_at: Instant::now(),
            requests_processed: Arc::new(AtomicU64::new(0)),
            total_requests_sent: Arc::new(AtomicU64::new(0)),
            total_responses_received: Arc::new(AtomicU64::new(0)),
            bytes_sent: Arc::new(AtomicU64::new(0)),
            bytes_received: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl TrafficStats {
    pub fn record_processed(&self) {
        self.requests_processed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_sent(&self, bytes: usize) {
        self.total_requests_sent.fetch_add(1, Ordering::Relaxed);
        self.bytes_sent.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn record_received(&self, bytes: usize) {
        self.total_responses_received
            .fetch_add(1, Ordering::Relaxed);
        self.bytes_received
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> TrafficStatsSnapshot {
        let total_requests_sent = self.total_requests_sent.load(Ordering::Relaxed);
        let total_responses_received = self.total_responses_received.load(Ordering::Relaxed);
        let bytes_sent = self.bytes_sent.load(Ordering::Relaxed);
        let bytes_received = self.bytes_received.load(Ordering::Relaxed);
        let lost_requests = total_requests_sent.saturating_sub(total_responses_received);
        let packet_loss_percent = if total_requests_sent == 0 {
            0.0
        } else {
            (lost_requests as f64 / total_requests_sent as f64) * 100.0
        };
        TrafficStatsSnapshot {
            requests_processed: self.requests_processed.load(Ordering::Relaxed),
            total_requests_sent,
            total_responses_received,
            packet_loss_percent,
            bytes_sent,
            bytes_received,
            volume_transferred_bytes: bytes_sent.saturating_add(bytes_received),
            uptime_seconds: self.started_at.elapsed().as_secs(),
        }
    }
}

#[derive(Default)]
pub struct TemporaryProjectCleanup {
    path: std::sync::Mutex<Option<PathBuf>>,
}

impl TemporaryProjectCleanup {
    pub fn replace(&self, path: Option<PathBuf>) -> Option<PathBuf> {
        let mut path_guard = self
            .path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::replace(&mut *path_guard, path)
    }

    pub fn take(&self) -> Option<PathBuf> {
        self.path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

#[derive(Clone)]
pub struct RepeaterCancellation {
    pub operation_id: String,
    pub token: CancellationToken,
}

#[derive(Clone)]
pub struct AppState {
    pub ai_credentials: Arc<std::sync::Mutex<Option<crate::ai::AiCredentialStore>>>,
    pub ai_credentials_paths: Arc<std::sync::Mutex<Option<(PathBuf, PathBuf)>>>,
    pub ai_credentials_generation: Arc<AtomicU64>,
    pub ai_credentials_ready: Arc<watch::Sender<Option<Result<(), String>>>>,
    pub ai_credentials_operation: Arc<AtomicU8>,
    pub ai_credentials_error: Arc<std::sync::Mutex<Option<String>>>,
    pub ai_inference_cancellations: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pub proxy: Arc<RwLock<ProxyState>>,
    pub project: Arc<RwLock<ProjectState>>,
    pub settings: Arc<RwLock<SettingsState>>,
    pub event_bus: EventBus,
    pub task_queue: TaskQueue,
    pub proxy_lifecycle: Arc<Mutex<()>>,
    pub proxy_task: Arc<Mutex<Option<ProxyTask>>>,
    pub certificate_authority: Arc<RwLock<Option<Arc<CertificateAuthority>>>>,
    pub upstream_tls_config: Arc<RwLock<Arc<ClientConfig>>>,
    pub http3_origins: Arc<RwLock<HashMap<String, u16>>>,
    pub database: Arc<Mutex<Option<Database>>>,
    pub database_reader: DatabaseReaders,
    pub history_recorder_started: Arc<AtomicBool>,
    pub history_query_cancellation: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pub repeater_cancellations: Arc<Mutex<HashMap<String, RepeaterCancellation>>>,
    pub project_save_lock: Arc<Mutex<()>>,
    pub project_export_lock: Arc<Mutex<()>>,
    pub project_generation: Arc<AtomicU64>,
    pub interceptions: InterceptionManager,
    pub project_autosave_cancellation: Arc<Mutex<Option<CancellationToken>>>,
    pub temporary_project_cleanup: Arc<TemporaryProjectCleanup>,
    pub scope: ScopeManager,
    pub logs: LogStore,
    pub traffic_stats: TrafficStats,
    pub plugins: PluginRegistry,
    pub proxy_environment: Arc<RwLock<ProxyEnvironment>>,
    pub mcp: crate::mcp::McpServer,
    memory_system: Arc<std::sync::Mutex<sysinfo::System>>,
}

#[derive(Clone, Debug, Default)]
pub struct ProxyEnvironment {
    pub enabled: bool,
    pub variables: Vec<crate::environment::EnvironmentVariable>,
}

pub struct ProxyTask {
    pub cancellation: CancellationToken,
    pub handle: tauri::async_runtime::JoinHandle<()>,
}

impl AppState {
    pub fn new() -> Self {
        let event_bus = EventBus::new(1_024);
        let logs = LogStore::default();
        logs.connect(event_bus.clone());
        #[cfg(not(test))]
        let settings = crate::settings::load_global().unwrap_or_else(|error| {
            tracing::warn!(%error, "failed to load persisted settings; using defaults");
            SettingsState::default()
        });
        #[cfg(test)]
        let settings = SettingsState::default();
        let worker_threads = settings.worker_threads;
        let upstream_tls_config = CertificateAuthority::upstream_client_config(
            settings.ignore_upstream_certificate_errors,
        );
        let interception_enabled = settings.interception_enabled();
        let traffic_stats = TrafficStats::default();
        let interceptions = InterceptionManager::new(interception_enabled);
        let (task_queue, receiver) = TaskQueue::new(256);
        WorkerPool::spawn(
            worker_threads,
            receiver,
            event_bus.clone(),
            traffic_stats.clone(),
        );

        let proxy = ProxyState {
            port: settings.proxy_port,
            bind_address: settings.proxy_bind_address.clone(),
            intercepting: interception_enabled,
            ..ProxyState::default()
        };
        let project = ProjectState {
            autosave_interval_seconds: settings.autosave_interval_seconds,
            ..ProjectState::default()
        };

        let (ai_credentials_ready, _) = watch::channel(None);

        Self {
            ai_credentials: Arc::new(std::sync::Mutex::new(None)),
            ai_credentials_paths: Arc::new(std::sync::Mutex::new(None)),
            ai_credentials_generation: Arc::new(AtomicU64::new(0)),
            ai_credentials_ready: Arc::new(ai_credentials_ready),
            ai_credentials_operation: Arc::new(AtomicU8::new(0)),
            ai_credentials_error: Arc::new(std::sync::Mutex::new(None)),
            ai_inference_cancellations: Arc::new(Mutex::new(HashMap::new())),
            proxy: Arc::new(RwLock::new(proxy)),
            project: Arc::new(RwLock::new(project)),
            settings: Arc::new(RwLock::new(settings)),
            event_bus,
            task_queue,
            proxy_lifecycle: Arc::new(Mutex::new(())),
            proxy_environment: Arc::new(RwLock::new(ProxyEnvironment::default())),
            proxy_task: Arc::new(Mutex::new(None)),
            certificate_authority: Arc::new(RwLock::new(None)),
            upstream_tls_config: Arc::new(RwLock::new(upstream_tls_config)),
            http3_origins: Arc::new(RwLock::new(HashMap::new())),
            database: Arc::new(Mutex::new(None)),
            database_reader: DatabaseReaders::default(),
            history_recorder_started: Arc::new(AtomicBool::new(false)),
            history_query_cancellation: Arc::new(Mutex::new(HashMap::new())),
            repeater_cancellations: Arc::new(Mutex::new(HashMap::new())),
            project_save_lock: Arc::new(Mutex::new(())),
            project_export_lock: Arc::new(Mutex::new(())),
            project_generation: Arc::new(AtomicU64::new(0)),
            interceptions,
            project_autosave_cancellation: Arc::new(Mutex::new(None)),
            temporary_project_cleanup: Arc::new(TemporaryProjectCleanup::default()),
            scope: ScopeManager::default(),
            logs,
            traffic_stats,
            plugins: PluginRegistry::new(),
            mcp: crate::mcp::McpServer::new(),
            memory_system: Arc::new(std::sync::Mutex::new(sysinfo::System::new())),
        }
    }

    pub async fn snapshot(&self) -> AppSnapshot {
        AppSnapshot {
            proxy: self.proxy.read().await.clone(),
            project: self.project.read().await.clone(),
            settings: self.settings.read().await.clone(),
            memory_usage_bytes: self.memory_usage_bytes(),
        }
    }

    pub(crate) fn memory_usage_bytes(&self) -> Option<u64> {
        let pid = sysinfo::Pid::from_u32(std::process::id());
        let mut system = self.memory_system.lock().ok()?;
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
        system.process(pid).map(sysinfo::Process::memory)
    }

    pub async fn upstream_timeout(&self) -> Duration {
        Duration::from_secs(self.settings.read().await.upstream_timeout_seconds)
    }

    pub async fn upstream_proxy(&self) -> Option<UpstreamProxyConfig> {
        let config = self.settings.read().await.upstream_proxy.clone();
        (config.enabled && !config.host.trim().is_empty()).then_some(config)
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod project_state {
        use super::*;

        #[test]
        fn marking_dirty_flags_the_project_as_unsaved() {
            let mut project = ProjectState::default();

            project.mark_dirty();

            assert!(project.dirty);
        }

        #[test]
        fn every_edit_advances_the_save_generation_even_when_already_dirty() {
            let mut project = ProjectState::default();
            project.mark_dirty();
            let after_first_edit = project.save_generation;

            project.mark_dirty();

            assert_eq!(project.save_generation, after_first_edit + 1);
        }
    }

    mod match_replace_rule {
        use super::*;

        #[test]
        fn reads_the_wire_names_for_type_and_match() {
            let json = serde_json::json!({
                "id": "strip-user-agent",
                "enabled": true,
                "type": "requestHeader",
                "match": "^User-Agent:.*$",
                "replace": "User-Agent: witness",
                "isRegex": true
            });

            let rule: MatchReplaceRule = serde_json::from_value(json).unwrap();

            assert_eq!(rule.rule_type, "requestHeader");
            assert_eq!(rule.match_str, "^User-Agent:.*$");
        }

        #[test]
        fn effective_type_prefers_the_explicit_type_over_the_legacy_location() {
            let cases = [
                ("requestHeader", "response", "requestHeader"),
                ("", "response", "responseBody"),
                ("", "request", "requestBody"),
                ("", "", "requestBody"),
            ];

            for (rule_type, location, expected) in cases {
                let rule = MatchReplaceRule {
                    rule_type: rule_type.into(),
                    location: location.into(),
                    ..MatchReplaceRule::default()
                };

                assert_eq!(
                    rule.effective_type(),
                    expected,
                    "type {rule_type:?}, location {location:?}"
                );
            }
        }
    }

    mod settings_state {
        use super::*;

        #[test]
        fn fills_fields_missing_from_a_stored_document_with_defaults() {
            let stored = serde_json::json!({ "theme": "light" });

            let settings: SettingsState = serde_json::from_value(stored).unwrap();

            assert_eq!(settings.theme, "light");
            assert_eq!(settings.proxy_port, SettingsState::default().proxy_port);
        }

        #[test]
        fn interception_is_enabled_only_when_switched_on_with_a_mode() {
            let cases = [
                (true, "allRequests", true),
                (true, "none", false),
                (false, "allRequests", false),
            ];

            for (intercepting, mode, expected) in cases {
                let settings = SettingsState {
                    proxy_intercepting: intercepting,
                    proxy_intercept_mode: mode.into(),
                    ..SettingsState::default()
                };

                assert_eq!(
                    settings.interception_enabled(),
                    expected,
                    "intercepting {intercepting}, mode {mode:?}"
                );
            }
        }
    }

    mod normalize_ai_limits {
        use super::*;

        const PREVIOUS_DEFAULT_TIMEOUT_SECONDS: u64 = 60;
        const PREVIOUS_DEFAULT_STEP_LIMIT: usize = 8;

        fn legacy_settings(timeout_seconds: u64, step_limit: usize) -> SettingsState {
            serde_json::from_value(serde_json::json!({
                "aiRequestTimeoutSeconds": timeout_seconds,
                "aiTurnStepLimit": step_limit
            }))
            .unwrap()
        }

        #[test]
        fn raises_the_previous_defaults_in_settings_saved_before_the_limits_revision() {
            let mut settings = legacy_settings(
                PREVIOUS_DEFAULT_TIMEOUT_SECONDS,
                PREVIOUS_DEFAULT_STEP_LIMIT,
            );

            settings.normalize_ai_limits();

            assert_eq!(
                settings.ai_request_timeout_seconds,
                AI_REQUEST_TIMEOUT_DEFAULT_SECONDS
            );
            assert_eq!(settings.ai_turn_step_limit, AI_TURN_STEP_LIMIT_DEFAULT);
        }

        #[test]
        fn keeps_custom_limits_from_settings_saved_before_the_limits_revision() {
            let mut settings = legacy_settings(90, 40);

            settings.normalize_ai_limits();

            assert_eq!(settings.ai_request_timeout_seconds, 90);
            assert_eq!(settings.ai_turn_step_limit, 40);
        }

        #[test]
        fn keeps_the_previous_default_values_when_chosen_after_the_revision() {
            let mut settings = SettingsState {
                ai_request_timeout_seconds: PREVIOUS_DEFAULT_TIMEOUT_SECONDS,
                ai_turn_step_limit: PREVIOUS_DEFAULT_STEP_LIMIT,
                ..SettingsState::default()
            };

            settings.normalize_ai_limits();

            assert_eq!(
                settings.ai_request_timeout_seconds,
                PREVIOUS_DEFAULT_TIMEOUT_SECONDS
            );
            assert_eq!(settings.ai_turn_step_limit, PREVIOUS_DEFAULT_STEP_LIMIT);
        }

        #[test]
        fn clamps_limits_into_the_supported_range() {
            let cases = [
                ("zero", 0, 0, 1, 1),
                (
                    "past the maximum",
                    AI_REQUEST_TIMEOUT_MAX_SECONDS + 1,
                    AI_TURN_STEP_LIMIT_MAX + 1,
                    AI_REQUEST_TIMEOUT_MAX_SECONDS,
                    AI_TURN_STEP_LIMIT_MAX,
                ),
            ];

            for (name, timeout, steps, expected_timeout, expected_steps) in cases {
                let mut settings = SettingsState {
                    ai_request_timeout_seconds: timeout,
                    ai_turn_step_limit: steps,
                    ..SettingsState::default()
                };

                settings.normalize_ai_limits();

                assert_eq!(
                    (
                        settings.ai_request_timeout_seconds,
                        settings.ai_turn_step_limit
                    ),
                    (expected_timeout, expected_steps),
                    "{name}"
                );
            }
        }
    }

    mod bind_legacy_ai_key_origin {
        use super::*;

        fn settings_with_key(base_url: &str, origin: &str) -> SettingsState {
            SettingsState {
                ai_api_key_configured: true,
                ai_base_url: base_url.into(),
                ai_api_key_origin: origin.into(),
                ..SettingsState::default()
            }
        }

        #[test]
        fn binds_an_unbound_key_to_the_origin_of_the_base_url() {
            let mut settings = settings_with_key("https://api.example.com/v1", "");

            settings.bind_legacy_ai_key_origin();

            assert_eq!(settings.ai_api_key_origin, "https://api.example.com");
        }

        #[test]
        fn keeps_the_origin_a_key_is_already_bound_to() {
            let mut settings =
                settings_with_key("https://other.example.com/v1", "https://api.example.com");

            settings.bind_legacy_ai_key_origin();

            assert_eq!(settings.ai_api_key_origin, "https://api.example.com");
        }

        #[test]
        fn leaves_the_key_unbound_when_the_base_url_is_plain_http_to_a_remote_host() {
            let mut settings = settings_with_key("http://api.example.com/v1", "");

            settings.bind_legacy_ai_key_origin();

            assert_eq!(settings.ai_api_key_origin, "");
        }

        #[test]
        fn does_nothing_when_no_key_is_configured() {
            let mut settings = SettingsState {
                ai_base_url: "https://api.example.com/v1".into(),
                ..SettingsState::default()
            };

            settings.bind_legacy_ai_key_origin();

            assert_eq!(settings.ai_api_key_origin, "");
        }
    }

    mod traffic_stats {
        use super::*;

        #[test]
        fn reports_requests_without_a_response_as_packet_loss() {
            let stats = TrafficStats::default();
            for _ in 0..4 {
                stats.record_sent(100);
            }
            for _ in 0..3 {
                stats.record_received(100);
            }

            assert_eq!(stats.snapshot().packet_loss_percent, 25.0);
        }

        #[test]
        fn reports_no_packet_loss_before_any_request_is_sent() {
            let stats = TrafficStats::default();

            assert_eq!(stats.snapshot().packet_loss_percent, 0.0);
        }

        #[test]
        fn reports_no_packet_loss_when_responses_outnumber_requests() {
            let stats = TrafficStats::default();
            stats.record_sent(100);
            stats.record_received(100);
            stats.record_received(100);

            assert_eq!(stats.snapshot().packet_loss_percent, 0.0);
        }

        #[test]
        fn adds_sent_and_received_bytes_into_the_transferred_volume() {
            let stats = TrafficStats::default();
            stats.record_sent(512);
            stats.record_received(2_048);

            assert_eq!(stats.snapshot().volume_transferred_bytes, 2_560);
        }

        #[test]
        fn clones_record_into_the_same_counters() {
            let stats = TrafficStats::default();

            stats.clone().record_processed();

            assert_eq!(stats.snapshot().requests_processed, 1);
        }
    }

    mod temporary_project_cleanup {
        use super::*;

        #[test]
        fn replace_returns_the_previously_registered_path() {
            let cleanup = TemporaryProjectCleanup::default();
            let first = PathBuf::from("/tmp/witness-session-first");
            cleanup.replace(Some(first.clone()));

            let previous = cleanup.replace(Some(PathBuf::from("/tmp/witness-session-second")));

            assert_eq!(previous, Some(first));
        }

        #[test]
        fn take_hands_out_the_path_only_once() {
            let cleanup = TemporaryProjectCleanup::default();
            cleanup.replace(Some(PathBuf::from("/tmp/witness-session")));

            let first = cleanup.take();
            let second = cleanup.take();

            assert!(first.is_some());
            assert_eq!(second, None);
        }

        #[test]
        fn dropping_leaves_the_working_copy_on_disk_for_recovery() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let working_copy = root.path().join("session");
            std::fs::create_dir(&working_copy).expect("create working copy");

            {
                let cleanup = TemporaryProjectCleanup::default();
                cleanup.replace(Some(working_copy.clone()));
            }

            assert!(working_copy.is_dir());
        }
    }

    mod app_state {
        use super::*;

        #[tokio::test]
        async fn upstream_proxy_is_used_only_when_enabled_with_a_host() {
            let cases = [
                ("disabled", false, "proxy.example.com", false),
                ("enabled without a host", true, "  ", false),
                ("enabled with a host", true, "proxy.example.com", true),
            ];
            let state = AppState::new();

            for (name, enabled, host, expected) in cases {
                state.settings.write().await.upstream_proxy = UpstreamProxyConfig {
                    enabled,
                    host: host.into(),
                    ..UpstreamProxyConfig::default()
                };

                assert_eq!(state.upstream_proxy().await.is_some(), expected, "{name}");
            }
        }
    }
}
