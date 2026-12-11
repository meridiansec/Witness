use std::{
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    ai::{AiConnectionResult, AiInferenceRequest, AiInferenceResponse},
    comparer::DiffResult,
    database::{
        artifacts::{ArtifactActor, ArtifactDocument, ArtifactFolderRecord, ArtifactLibrary},
        forge_chats::{ForgeChatInput, ForgeChatRecord, ForgeChatSummary},
        fuzz_results::{FuzzResultBodies, FuzzResultInput, FuzzResultRow},
        replay_history::{ReplaySendHistoryEntry, ReplaySendHistoryMatch, ReplaySendHistoryMeta},
        replay_tabs::{ReplayTabContent, ReplayTabContentImport, ReplayTabContentMatch},
        Database, DatabaseReaders, FuzzScanRecord, HistoryDeleteResult, HistoryDetail,
        HistoryEndpointPage, HistoryExportResult, HistoryFilter, HistoryNeighbors, HistoryPage,
        HistorySummary, Identity, IdentityBundle, IdentityGroup, IdentityGroupInput,
        IdentityInjectionDescriptor, IdentityInput, OrganizerBundle, OrganizerFolder,
        OrganizerHistoryLink, OrganizerItem, OrganizerItemInput, OrganizerItemsPatch,
        OrganizerPatchResult, ReaderGuard,
    },
    decoder::DecodeResult,
    demo::DemoSeed,
    event_bus::{Event, LogEvent, ProjectEvent, ProxyEvent, RepeaterEvent},
    history::{start_history_recorder, HistoryEntry},
    logging,
    project::{
        checkpoint_for_archive, start_autosave, update_resume, ProjectInfo, ProjectManager,
        RecentProject, RecoverableCopy, UpdateResume, PROJECT_EXTENSION,
    },
    proxy::{InterceptionResolution, ProxyEngine},
    repeater::RepeaterResponse,
    scope::{validate as validate_scope, ScopeEntry, ScopeSnapshot},
    slices::{SliceClause, SliceRecord},
    state::{
        AppSnapshot, AppState, InterceptionRule, MatchReplaceRule, ProxyTask, SettingsState,
        TrafficStatsSnapshot,
    },
    tls::CertificateAuthority,
    worker::{Task, TaskResult},
};

type CommandResult<T> = std::result::Result<T, String>;

pub(crate) const NO_PROJECT_MSG: &str = "No project is open";

const MAX_IMPORT_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_DECODER_INPUT_BYTES: usize = 5 * 1024 * 1024;
const MAX_COMPARE_INPUT_BYTES: usize = 1024 * 1024;

async fn require_db(
    state: &AppState,
) -> CommandResult<tokio::sync::MutexGuard<'_, Option<Database>>> {
    let guard = state.database.lock().await;
    if guard.is_none() {
        return Err(NO_PROJECT_MSG.to_string());
    }
    Ok(guard)
}

async fn require_reader(state: &AppState) -> CommandResult<ReaderGuard> {
    let guard = state.database_reader.acquire().await;
    if guard.is_none() {
        return Err(NO_PROJECT_MSG.to_string());
    }
    Ok(guard)
}

async fn read_database<T, F>(state: &AppState, job: F) -> CommandResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Database) -> crate::error::Result<T> + Send + 'static,
{
    let guard = require_reader(state).await?;
    tokio::task::spawn_blocking(move || {
        let database = guard.as_ref().expect(NO_PROJECT_MSG);
        job(database).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn mark_dirty(state: &AppState) {
    state.project.write().await.mark_dirty();
}

async fn ensure_wns(state: &AppState) -> CommandResult<PathBuf> {
    state
        .project
        .read()
        .await
        .current_project_path
        .clone()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())
}

const AI_CREDENTIAL_OPERATION_IDLE: u8 = 0;
const AI_CREDENTIAL_OPERATION_SAVE: u8 = 1;
const AI_CREDENTIAL_OPERATION_DELETE: u8 = 2;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    theme: Option<String>,
    proxy_port: Option<u16>,
    proxy_bind_address: Option<String>,
    proxy_intercepting: Option<bool>,
    proxy_intercept_mode: Option<String>,
    intercept_content_types: Option<Vec<String>>,
    request_interception_rules: Option<Vec<InterceptionRule>>,
    response_interception_rules: Option<Vec<InterceptionRule>>,
    certificate_directory: Option<String>,
    autosave_interval_seconds: Option<u64>,
    compression_mode: Option<String>,
    intercept_in_scope_only: Option<bool>,
    upstream_timeout_seconds: Option<u64>,
    upstream_proxy: Option<crate::state::UpstreamProxyConfig>,
    ignore_upstream_certificate_errors: Option<bool>,
    worker_threads: Option<usize>,
    history_limit: Option<usize>,
    font_size: Option<u8>,
    message_editor_font_size: Option<u8>,
    layout_split_percent: Option<u8>,
    shortcut_modifier: Option<String>,
    show_logs_tab: Option<bool>,
    ai_enabled: Option<bool>,
    ai_base_url: Option<String>,
    ai_model_name: Option<String>,
    ai_request_timeout_seconds: Option<u64>,
    ai_turn_step_limit: Option<usize>,
    ai_enter_to_send: Option<bool>,
    match_replace_rules: Option<Vec<MatchReplaceRule>>,
    mcp_enabled: Option<bool>,
    mcp_port: Option<u16>,
    mcp_read_only: Option<bool>,
}

impl SettingsPatch {
    fn apply(self, settings: &mut SettingsState) {
        macro_rules! apply {
            ($field:ident) => {
                if let Some(value) = self.$field {
                    settings.$field = value;
                }
            };
        }
        apply!(theme);
        apply!(proxy_port);
        apply!(proxy_bind_address);
        apply!(proxy_intercepting);
        apply!(proxy_intercept_mode);
        apply!(intercept_content_types);
        apply!(request_interception_rules);
        apply!(response_interception_rules);
        apply!(certificate_directory);
        apply!(autosave_interval_seconds);
        apply!(compression_mode);
        apply!(intercept_in_scope_only);
        apply!(upstream_timeout_seconds);
        apply!(upstream_proxy);
        apply!(ignore_upstream_certificate_errors);
        apply!(worker_threads);
        apply!(history_limit);
        apply!(font_size);
        apply!(message_editor_font_size);
        apply!(layout_split_percent);
        apply!(shortcut_modifier);
        apply!(show_logs_tab);
        apply!(ai_enabled);
        apply!(ai_base_url);
        apply!(ai_model_name);
        apply!(ai_request_timeout_seconds);
        apply!(ai_turn_step_limit);
        apply!(ai_enter_to_send);
        apply!(match_replace_rules);
        apply!(mcp_enabled);
        apply!(mcp_port);
        apply!(mcp_read_only);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CertificateInfo {
    certificate_path: String,
    generated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiKeyStatus {
    configured: bool,
    prefix: String,
    suffix: String,
    pending: bool,
    operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiRuntimeStatus {
    ready: bool,
    initializing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn ai_key_status(state: &AppState, settings: &SettingsState) -> AiKeyStatus {
    let operation = match state.ai_credentials_operation.load(Ordering::Acquire) {
        AI_CREDENTIAL_OPERATION_SAVE => Some("save".to_string()),
        AI_CREDENTIAL_OPERATION_DELETE => Some("delete".to_string()),
        _ => None,
    };
    let error = state
        .ai_credentials_error
        .lock()
        .ok()
        .and_then(|error| error.clone());
    AiKeyStatus {
        configured: settings.ai_api_key_configured,
        prefix: settings.ai_api_key_prefix.clone(),
        suffix: settings.ai_api_key_suffix.clone(),
        pending: operation.is_some(),
        operation,
        error,
    }
}

fn ai_runtime_status(state: &AppState) -> AiRuntimeStatus {
    let store_ready = state
        .ai_credentials
        .lock()
        .map(|credentials| credentials.is_some())
        .unwrap_or(false);
    if store_ready {
        return AiRuntimeStatus {
            ready: true,
            initializing: false,
            error: None,
        };
    }

    match state.ai_credentials_ready.borrow().clone() {
        None => AiRuntimeStatus {
            ready: false,
            initializing: true,
            error: None,
        },
        Some(Ok(())) => AiRuntimeStatus {
            ready: false,
            initializing: false,
            error: Some("AI credential store is unavailable".into()),
        },
        Some(Err(error)) => AiRuntimeStatus {
            ready: false,
            initializing: false,
            error: Some(error),
        },
    }
}

fn begin_ai_credential_operation(state: &AppState, operation: u8) -> CommandResult<()> {
    state
        .ai_credentials_error
        .lock()
        .map_err(|_| "AI credential operation state lock poisoned".to_string())?
        .take();
    state
        .ai_credentials_operation
        .compare_exchange(
            AI_CREDENTIAL_OPERATION_IDLE,
            operation,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .map(|_| ())
        .map_err(|_| "another AI credential operation is already in progress".to_string())
}

fn complete_ai_credential_operation(state: &AppState, result: CommandResult<()>) {
    if let Err(error) = result {
        tracing::error!(module = "credentials", %error, "AI credential operation failed");
        if let Ok(mut saved_error) = state.ai_credentials_error.lock() {
            *saved_error = Some(error);
        }
    }
    state
        .ai_credentials_operation
        .store(AI_CREDENTIAL_OPERATION_IDLE, Ordering::Release);
}

async fn save_ai_key_settings(
    state: &AppState,
    prefix: String,
    suffix: String,
    origin: String,
) -> CommandResult<()> {
    let mut settings = state.settings.write().await;
    let mut updated = settings.clone();
    updated.ai_api_key_configured = true;
    updated.ai_api_key_prefix = prefix;
    updated.ai_api_key_suffix = suffix;
    updated.ai_api_key_origin = origin;
    crate::settings::save_global(&updated).map_err(|error| error.to_string())?;
    *settings = updated;
    Ok(())
}

async fn clear_ai_key_settings(state: &AppState) -> CommandResult<()> {
    let mut settings = state.settings.write().await;
    let mut updated = settings.clone();
    updated.ai_api_key_configured = false;
    updated.ai_api_key_prefix.clear();
    updated.ai_api_key_suffix.clear();
    updated.ai_api_key_origin.clear();
    crate::settings::save_global(&updated).map_err(|error| error.to_string())?;
    *settings = updated;
    Ok(())
}

fn ensure_ai_credentials_idle(state: &AppState) -> CommandResult<()> {
    if state.ai_credentials_operation.load(Ordering::Acquire) != AI_CREDENTIAL_OPERATION_IDLE {
        return Err("an AI credential operation is still in progress; please wait".to_string());
    }
    Ok(())
}

async fn wait_for_ai_credentials(state: &AppState) -> CommandResult<()> {
    if state
        .ai_credentials
        .lock()
        .map_err(|_| "AI credential store lock poisoned".to_string())?
        .is_some()
    {
        return Ok(());
    }
    tokio::time::timeout(Duration::from_secs(90), async {
        let mut ready = state.ai_credentials_ready.subscribe();
        loop {
            if let Some(result) = ready.borrow().clone() {
                return result
                    .map_err(|error| format!("AI credential store is unavailable: {error}"));
            }
            ready
                .changed()
                .await
                .map_err(|_| "AI credential store initialization task stopped".to_string())?;
        }
    })
    .await
    .map_err(|_| {
        "AI credential store is still initializing; please try again shortly".to_string()
    })?
}

async fn delete_ai_credentials(state: &AppState) -> CommandResult<()> {
    let credentials = state.ai_credentials.clone();
    let credential_paths = state.ai_credentials_paths.clone();
    let credentials_generation = state.ai_credentials_generation.clone();
    tracing::info!(module = "credentials", "AI credential deletion requested");
    tokio::task::spawn_blocking(move || {
        let credentials = credentials
            .lock()
            .map_err(|_| "AI credential store lock poisoned".to_string())?;
        if let Some(store) = credentials.as_ref() {
            store.delete_key().map_err(|error| error.to_string())?;
        } else {
            credentials_generation.fetch_add(1, Ordering::AcqRel);
            let snapshot = credential_paths
                .lock()
                .map_err(|_| "AI credential path lock poisoned".to_string())?
                .as_ref()
                .map(|(snapshot, _)| snapshot.clone());
            if let Some(snapshot) = snapshot {
                match std::fs::remove_file(snapshot) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!("could not remove AI credential snapshot: {error}"));
                    }
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|error| format!("AI credential deletion task failed: {error}"))??;
    tracing::info!(module = "credentials", "AI credential deletion completed");
    Ok(())
}

fn validate_interception_rules(rules: &[InterceptionRule], label: &str) -> CommandResult<()> {
    if rules.len() > 100 {
        return Err(format!(
            "{label} interception rules cannot exceed 100 entries"
        ));
    }
    for rule in rules {
        if rule.id.trim().is_empty() || rule.id.len() > 128 {
            return Err(format!("{label} interception rules require a valid id"));
        }
        if !matches!(rule.operator.as_str(), "and" | "or") {
            return Err(format!(
                "invalid boolean operator in {label} interception rules"
            ));
        }
        if !matches!(
            rule.match_type.as_str(),
            "url"
                | "domain"
                | "ipAddress"
                | "protocol"
                | "fileExtension"
                | "httpMethod"
                | "contentType"
                | "request"
                | "cookieName"
                | "cookieValue"
                | "anyHeader"
                | "body"
                | "paramName"
                | "paramValue"
                | "listenerPort"
                | "inScope"
        ) {
            return Err(format!("invalid match type in {label} interception rules"));
        }
        let scope_rule = rule.match_type == "inScope";
        if scope_rule && !matches!(rule.relationship.as_str(), "isInScope" | "isNotInScope") {
            return Err("scope rules must use an in-scope relationship".to_string());
        }
        if !scope_rule
            && !matches!(
                rule.relationship.as_str(),
                "matches" | "doesNotMatch" | "contains" | "doesNotContain"
            )
        {
            return Err(format!(
                "invalid relationship in {label} interception rules"
            ));
        }
        if !scope_rule && (rule.condition.trim().is_empty() || rule.condition.len() > 512) {
            return Err(format!(
                "{label} interception rule conditions must be 1 to 512 characters"
            ));
        }
        if matches!(rule.relationship.as_str(), "matches" | "doesNotMatch") {
            regex::RegexBuilder::new(&rule.condition)
                .case_insensitive(true)
                .build()
                .map_err(|error| {
                    format!("invalid regular expression in {label} interception rules: {error}")
                })?;
        }
    }
    Ok(())
}

fn validate_match_replace_rules(rules: &[MatchReplaceRule]) -> CommandResult<()> {
    if rules.len() > 100 {
        return Err("match/replace rules cannot exceed 100 entries".into());
    }
    const ALLOWED: &[&str] = &[
        "requestHost",
        "requestHeader",
        "requestBody",
        "requestParamName",
        "requestParamValue",
        "responseHeader",
        "responseBody",
        "responseParamName",
        "responseParamValue",
    ];
    for rule in rules {
        if rule.id.trim().is_empty() || rule.id.len() > 128 {
            return Err("match/replace rules require a valid id".into());
        }
        let effective = rule.effective_type();
        if !ALLOWED.contains(&effective)
            && (!rule.rule_type.is_empty()
                || !matches!(rule.location.as_str(), "request" | "response"))
        {
            return Err(format!(
                "invalid match/replace type '{}'; must be one of {}",
                rule.rule_type,
                ALLOWED.join(", ")
            ));
        }
        if rule.match_str.is_empty() || rule.match_str.len() > 2048 {
            return Err("match/replace match must be 1 to 2048 characters".into());
        }
        if rule.replace.len() > 4096 {
            return Err("match/replace replacement cannot exceed 4096 characters".into());
        }
        if rule.is_regex {
            if rule.match_str.len() > crate::proxy::match_replace::MAX_REGEX_LEN {
                return Err(format!(
                    "match/replace regex must not exceed {} characters",
                    crate::proxy::match_replace::MAX_REGEX_LEN
                ));
            }
            regex::Regex::new(&rule.match_str).map_err(|error| {
                format!("invalid regular expression in match/replace rule: {error}")
            })?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn get_log_entries(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> CommandResult<Vec<LogEvent>> {
    let _operation = logging::OperationGuard::new("command.get_log_entries");
    let limit = limit
        .unwrap_or(logging::DEFAULT_LOG_DISPLAY_LIMIT)
        .clamp(1, logging::MAX_LOG_DISPLAY_LIMIT);
    Ok(state.logs.entries(limit))
}

#[tauri::command]
pub async fn get_traffic_stats(state: State<'_, AppState>) -> CommandResult<TrafficStatsSnapshot> {
    let _operation = logging::OperationGuard::new("command.get_traffic_stats");
    Ok(state.traffic_stats.snapshot())
}

#[tauri::command]
pub async fn get_organizer_summary(state: State<'_, AppState>) -> CommandResult<OrganizerBundle> {
    let _operation = logging::OperationGuard::new("command.get_organizer_summary");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .organizer_summary()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_organizer_item(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<OrganizerItem> {
    let _operation = logging::OperationGuard::new("command.get_organizer_item");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .organizer_item(&id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Organizer item was not found".to_string())
}

#[tauri::command]
pub async fn search_organizer_bodies(
    state: State<'_, AppState>,
    needle: String,
) -> CommandResult<Vec<String>> {
    let _operation = logging::OperationGuard::new("command.search_organizer_bodies");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .organizer_body_match_ids(&needle)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_organizer(state: State<'_, AppState>) -> CommandResult<OrganizerBundle> {
    let _operation = logging::OperationGuard::new("command.get_organizer");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .organizer_snapshot()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn create_organizer_folder(
    state: State<'_, AppState>,
    name: String,
    parent_id: Option<String>,
) -> CommandResult<OrganizerFolder> {
    let _operation = logging::OperationGuard::new("command.create_organizer_folder");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let folder = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_organizer_folder(&name, parent_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(folder)
}

#[tauri::command]
pub async fn update_organizer_folder(
    state: State<'_, AppState>,
    id: String,
    name: String,
    parent_id: Option<String>,
) -> CommandResult<OrganizerFolder> {
    let _operation = logging::OperationGuard::new("command.update_organizer_folder");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let folder = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .update_organizer_folder(&id, &name, parent_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(folder)
}

#[tauri::command]
pub async fn delete_organizer_folder(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_organizer_folder");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_organizer_folder(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn create_organizer_item(
    state: State<'_, AppState>,
    input: OrganizerItemInput,
) -> CommandResult<OrganizerItem> {
    let _operation = logging::OperationGuard::new("command.create_organizer_item");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let item = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_organizer_item(&input)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(item)
}

#[tauri::command]
pub async fn update_organizer_item(
    state: State<'_, AppState>,
    id: String,
    input: OrganizerItemInput,
) -> CommandResult<OrganizerItem> {
    let _operation = logging::OperationGuard::new("command.update_organizer_item");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let item = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .update_organizer_item(&id, &input)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(item)
}

#[tauri::command]
pub async fn patch_organizer_items(
    state: State<'_, AppState>,
    patch: OrganizerItemsPatch,
) -> CommandResult<OrganizerPatchResult> {
    let _operation = logging::OperationGuard::new("command.patch_organizer_items");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .patch_organizer_items(&patch)
        .map_err(|error| error.to_string())?;
    if !result.updated.is_empty() {
        mark_dirty(state.inner()).await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn organizer_history_links(
    state: State<'_, AppState>,
    history_ids: Vec<String>,
) -> CommandResult<Vec<OrganizerHistoryLink>> {
    let _operation = logging::OperationGuard::new("command.organizer_history_links");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .organizer_history_links(&history_ids)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn delete_organizer_item(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_organizer_item");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_organizer_item(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn replay_history_put(
    state: State<'_, AppState>,
    tab_key: String,
    index: u32,
    entry: ReplaySendHistoryEntry,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.replay_history_put");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .put_replay_history_entry(&tab_key, index, &entry)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(())
}

#[tauri::command]
pub async fn replay_history_import(
    state: State<'_, AppState>,
    tab_key: String,
    entries: Vec<ReplaySendHistoryEntry>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_history_import");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .import_replay_history(&tab_key, &entries)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(result)
}

#[tauri::command]
pub async fn replay_history_read(
    state: State<'_, AppState>,
    tab_key: String,
    index: u32,
) -> CommandResult<Option<ReplaySendHistoryEntry>> {
    let _operation = logging::OperationGuard::new("command.replay_history_read");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .replay_history_entry(&tab_key, index)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn replay_history_list(
    state: State<'_, AppState>,
    tab_key: String,
    include_requests: bool,
) -> CommandResult<Vec<ReplaySendHistoryMeta>> {
    let _operation = logging::OperationGuard::new("command.replay_history_list");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .list_replay_history(&tab_key, include_requests)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn replay_history_counts(
    state: State<'_, AppState>,
    tab_keys: Vec<String>,
) -> CommandResult<std::collections::HashMap<String, u32>> {
    let _operation = logging::OperationGuard::new("command.replay_history_counts");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .replay_history_counts(&tab_keys)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn replay_history_delete(
    state: State<'_, AppState>,
    tab_keys: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_history_delete");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_replay_history(&tab_keys)
        .map_err(|error| error.to_string())?;
    if result > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn replay_history_copy(
    state: State<'_, AppState>,
    from_key: String,
    to_key: String,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_history_copy");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .copy_replay_history(&from_key, &to_key)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(result)
}

#[tauri::command]
pub async fn replay_history_prune(
    state: State<'_, AppState>,
    keep_keys: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_history_prune");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .prune_replay_history(&keep_keys)
        .map_err(|error| error.to_string())?;
    if result > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn replay_history_search(
    state: State<'_, AppState>,
    tab_keys: Vec<String>,
    query: String,
) -> CommandResult<Vec<ReplaySendHistoryMatch>> {
    let _operation = logging::OperationGuard::new("command.replay_history_search");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .search_replay_history(&tab_keys, &query)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn replay_tab_content_put(
    state: State<'_, AppState>,
    tab_key: String,
    content: ReplayTabContent,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_put");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .put_replay_tab_content(&tab_key, &content)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(())
}

#[tauri::command]
pub async fn replay_tab_content_import(
    state: State<'_, AppState>,
    tabs: Vec<ReplayTabContentImport>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_import");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .import_replay_tab_contents(&tabs)
        .map_err(|error| error.to_string())?;
    if result > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn replay_tab_content_read(
    state: State<'_, AppState>,
    tab_key: String,
) -> CommandResult<Option<ReplayTabContent>> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_read");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .replay_tab_content(&tab_key)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn replay_tab_content_delete(
    state: State<'_, AppState>,
    tab_keys: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_delete");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_replay_tab_contents(&tab_keys)
        .map_err(|error| error.to_string())?;
    if result > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn replay_tab_content_copy(
    state: State<'_, AppState>,
    from_key: String,
    to_key: String,
) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_copy");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let copied = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .copy_replay_tab_content(&from_key, &to_key)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(copied)
}

#[tauri::command]
pub async fn replay_tab_content_prune(
    state: State<'_, AppState>,
    keep_keys: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_prune");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let result = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .prune_replay_tab_contents(&keep_keys)
        .map_err(|error| error.to_string())?;
    if result > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(result)
}

#[tauri::command]
pub async fn replay_tab_content_search(
    state: State<'_, AppState>,
    tab_keys: Vec<String>,
    query: String,
) -> CommandResult<Vec<ReplayTabContentMatch>> {
    let _operation = logging::OperationGuard::new("command.replay_tab_content_search");
    let _ = ensure_wns(state.inner()).await?;
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .search_replay_tab_contents(&tab_keys, &query)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn import_organizer(
    state: State<'_, AppState>,
    bundle: OrganizerBundle,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.import_organizer");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let imported = state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .import_organizer(&bundle)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(imported)
}

#[tauri::command]
pub async fn export_organizer_json(state: State<'_, AppState>) -> CommandResult<Option<String>> {
    let _operation = logging::OperationGuard::new("command.export_organizer_json");
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Export organizer JSON")
        .add_filter("JSON", &["json"])
        .set_file_name("witness-organizer.json")
        .save_file()
        .await
    else {
        return Ok(None);
    };
    let bundle = require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .organizer_snapshot()
        .map_err(|error| error.to_string())?;
    let content = serde_json::to_vec_pretty(&bundle).map_err(|error| error.to_string())?;
    tokio::fs::write(file.path(), content)
        .await
        .map_err(|error| error.to_string())?;
    Ok(Some(file.path().display().to_string()))
}

#[tauri::command]
pub async fn import_organizer_json(state: State<'_, AppState>) -> CommandResult<Option<usize>> {
    let _operation = logging::OperationGuard::new("command.import_organizer_json");
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Import organizer JSON")
        .add_filter("JSON", &["json"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let content = tokio::fs::read(file.path())
        .await
        .map_err(|error| error.to_string())?;
    let bundle: OrganizerBundle = serde_json::from_slice(&content)
        .map_err(|error| format!("invalid organizer JSON: {error}"))?;
    let _save_guard = state.project_save_lock.lock().await;
    let imported = state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .import_organizer(&bundle)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(Some(imported))
}

/// Keep in sync with `ANNOUNCEMENTS_URL` in `src/lib/announcements.ts`.
const ANNOUNCEMENTS_URL: &str =
    "https://meridiansecuritylabs.com/witness/public/in-app-announcements";
const MAX_ANNOUNCEMENTS_BYTES: usize = 1024 * 1024;

/// Fetch the in-app announcements document from the Rust side.
///
/// The site does not send CORS headers, so a webview `fetch` is blocked;
/// native requests are not subject to CORS.
#[tauri::command]
pub async fn fetch_announcements() -> CommandResult<String> {
    let _operation = logging::OperationGuard::new("command.fetch_announcements");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(10))
        .user_agent("witness")
        .build()
        .map_err(|error| format!("Announcements could not be loaded: {error}"))?;
    let response = client
        .get(ANNOUNCEMENTS_URL)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .map_err(|error| format!("Announcements could not be loaded: {error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "Announcements could not be loaded ({})",
            status.as_u16()
        ));
    }
    let body = response
        .bytes()
        .await
        .map_err(|error| format!("Announcements could not be loaded: {error}"))?;
    if body.len() > MAX_ANNOUNCEMENTS_BYTES {
        return Err("The announcements document is too large.".into());
    }
    String::from_utf8(body.to_vec())
        .map_err(|_| "The announcements document is not valid text.".to_string())
}

const MAX_SPEC_BYTES: usize = 8 * 1024 * 1024;

#[tauri::command]
pub async fn fetch_spec_document(url: String) -> CommandResult<String> {
    let _operation = logging::OperationGuard::new("command.fetch_spec_document");
    read_spec_document(&url).await
}

async fn read_spec_document(url: &str) -> CommandResult<String> {
    let parsed = parse_spec_url(url)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            match attempt.url().scheme() {
                "http" | "https" => attempt.follow(),
                _ => attempt.error("redirect left http(s)"),
            }
        }))
        .user_agent("witness")
        .build()
        .map_err(|error| format!("Could not fetch the spec: {error}"))?;
    let mut response = client
        .get(parsed)
        .header(
            reqwest::header::ACCEPT,
            "application/json, application/yaml, text/yaml, text/plain, */*",
        )
        .send()
        .await
        .map_err(|error| format!("Could not fetch the spec: {error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("The spec URL returned HTTP {status}."));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_SPEC_BYTES as u64)
    {
        return Err("The spec is larger than 8 MB.".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Could not fetch the spec: {error}"))?
    {
        if body.len() + chunk.len() > MAX_SPEC_BYTES {
            return Err("The spec is larger than 8 MB.".into());
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| "The spec is not valid text.".to_string())
}

fn parse_spec_url(value: &str) -> CommandResult<reqwest::Url> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Enter a spec URL.".into());
    }
    let url =
        reqwest::Url::parse(trimmed).map_err(|_| "Enter a valid http or https URL.".to_string())?;
    match url.scheme() {
        "http" | "https" => {}
        _ => return Err("Only http and https URLs can be imported.".into()),
    }
    if url.host_str().is_none() {
        return Err("Enter a URL that includes a host.".into());
    }
    Ok(url)
}

#[tauri::command]
pub async fn get_identity_groups(state: State<'_, AppState>) -> CommandResult<IdentityBundle> {
    let _operation = logging::OperationGuard::new("command.get_identity_groups");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .identity_snapshot()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn create_identity_group(
    state: State<'_, AppState>,
    input: IdentityGroupInput,
) -> CommandResult<IdentityGroup> {
    let _operation = logging::OperationGuard::new("command.create_identity_group");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let group = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_identity_group(&input)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(group)
}

#[tauri::command]
pub async fn update_identity_group(
    state: State<'_, AppState>,
    id: String,
    input: IdentityGroupInput,
) -> CommandResult<IdentityGroup> {
    let _operation = logging::OperationGuard::new("command.update_identity_group");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let group = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .update_identity_group(&id, &input)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(group)
}

#[tauri::command]
pub async fn delete_identity_group(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_identity_group");
    let _ = ensure_wns(state.inner()).await?;
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_identity_group(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn create_identity(
    state: State<'_, AppState>,
    input: IdentityInput,
) -> CommandResult<Identity> {
    let _operation = logging::OperationGuard::new("command.create_identity");
    let _save_guard = state.project_save_lock.lock().await;
    let identity = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_identity(&input)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(identity)
}

#[tauri::command]
pub async fn update_identity(
    state: State<'_, AppState>,
    id: String,
    input: IdentityInput,
) -> CommandResult<Identity> {
    let _operation = logging::OperationGuard::new("command.update_identity");
    let _save_guard = state.project_save_lock.lock().await;
    let identity = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .update_identity(&id, &input)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(identity)
}

#[tauri::command]
pub async fn delete_identity(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_identity");
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_identity(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn resolve_identity_injection(
    state: State<'_, AppState>,
    identity_id: String,
) -> CommandResult<IdentityInjectionDescriptor> {
    let _operation = logging::OperationGuard::new("command.resolve_identity_injection");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .identity_injection_descriptor(&identity_id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn import_identities(
    state: State<'_, AppState>,
    bundle: IdentityBundle,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.import_identities");
    let _save_guard = state.project_save_lock.lock().await;
    let imported = state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .import_identities(&bundle)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(imported)
}

#[tauri::command]
pub async fn export_identities_json(state: State<'_, AppState>) -> CommandResult<Option<String>> {
    let _operation = logging::OperationGuard::new("command.export_identities_json");
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Export identities JSON")
        .add_filter("JSON", &["json"])
        .set_file_name("witness-identities.json")
        .save_file()
        .await
    else {
        return Ok(None);
    };
    let bundle = require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .identity_snapshot()
        .map_err(|error| error.to_string())?;
    let content = serde_json::to_vec_pretty(&bundle).map_err(|error| error.to_string())?;
    tokio::fs::write(file.path(), content)
        .await
        .map_err(|error| error.to_string())?;
    Ok(Some(file.path().display().to_string()))
}

#[tauri::command]
pub async fn import_identities_json(state: State<'_, AppState>) -> CommandResult<Option<usize>> {
    let _operation = logging::OperationGuard::new("command.import_identities_json");
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Import identities JSON")
        .add_filter("JSON", &["json"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let content = tokio::fs::read(file.path())
        .await
        .map_err(|error| error.to_string())?;
    let bundle: IdentityBundle = serde_json::from_slice(&content)
        .map_err(|error| format!("invalid identities JSON: {error}"))?;
    let _save_guard = state.project_save_lock.lock().await;
    let imported = state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .import_identities(&bundle)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(Some(imported))
}

#[tauri::command]
pub async fn clear_log_entries(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.clear_log_entries");
    state.logs.clear();
    Ok(())
}

#[tauri::command]
pub async fn list_plugins(
    state: State<'_, AppState>,
) -> CommandResult<Vec<crate::plugins::PluginInfo>> {
    Ok(state.plugins.list(state.inner()).await)
}

#[tauri::command]
pub async fn set_plugin_enabled(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> CommandResult<crate::plugins::PluginSettings> {
    let _operation = logging::OperationGuard::new("command.set_plugin_enabled");
    state
        .plugins
        .set_enabled(state.inner(), &id, enabled)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_get_config(
    state: State<'_, AppState>,
) -> CommandResult<crate::plugins::jscout::JscoutConfig> {
    state
        .plugins
        .jscout()
        .get_config(state.inner())
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_set_config(
    state: State<'_, AppState>,
    config: crate::plugins::jscout::JscoutConfig,
) -> CommandResult<crate::plugins::jscout::JscoutConfig> {
    let _operation = logging::OperationGuard::new("command.jscout_set_config");
    state
        .plugins
        .jscout()
        .set_config(state.inner(), config)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_get_status(
    state: State<'_, AppState>,
) -> CommandResult<crate::plugins::jscout::JscoutStatus> {
    state
        .plugins
        .jscout()
        .status(state.inner())
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_list_findings(
    state: State<'_, AppState>,
    filter: crate::database::jscout::JscoutFindingFilter,
) -> CommandResult<crate::database::jscout::JscoutFindingsPage> {
    state
        .plugins
        .jscout()
        .list_findings(state.inner(), filter)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_list_exchanges(
    state: State<'_, AppState>,
    filter: crate::database::jscout::JscoutExchangeFilter,
) -> CommandResult<crate::database::jscout::JscoutExchangesPage> {
    state
        .plugins
        .jscout()
        .list_exchanges(state.inner(), filter)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_start_scan(
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
) -> CommandResult<crate::plugins::jscout::JobSnapshot> {
    let _operation = logging::OperationGuard::new("command.jscout_start_scan");
    state
        .plugins
        .jscout()
        .start_scan(state.inner(), ids)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn jscout_cancel_scan(
    state: State<'_, AppState>,
) -> CommandResult<crate::plugins::jscout::JobSnapshot> {
    let _operation = logging::OperationGuard::new("command.jscout_cancel_scan");
    Ok(state.plugins.jscout().cancel_scan(state.inner()))
}

#[tauri::command]
pub async fn jscout_reset_scans(
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.jscout_reset_scans");
    state
        .plugins
        .jscout()
        .reset_scans(state.inner(), ids)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_list(
    state: State<'_, AppState>,
) -> CommandResult<Vec<crate::database::flows::FlowSummary>> {
    state
        .plugins
        .flows()
        .list(state.inner())
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_get(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Option<crate::database::flows::FlowRecord>> {
    state
        .plugins
        .flows()
        .get(state.inner(), id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_save(
    state: State<'_, AppState>,
    id: String,
    name: String,
    description: String,
    doc: serde_json::Value,
) -> CommandResult<crate::database::flows::FlowSummary> {
    let _operation = logging::OperationGuard::new("command.flows_save");
    state
        .plugins
        .flows()
        .save(state.inner(), id, name, description, doc)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_delete(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.flows_delete");
    state
        .plugins
        .flows()
        .delete(state.inner(), id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_list_runs(
    state: State<'_, AppState>,
    flow_id: String,
) -> CommandResult<Vec<crate::database::flows::FlowRunSummary>> {
    state
        .plugins
        .flows()
        .list_runs(state.inner(), flow_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_get_run(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Option<crate::database::flows::FlowRunRecord>> {
    state
        .plugins
        .flows()
        .get_run(state.inner(), id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn flows_save_run(
    state: State<'_, AppState>,
    id: String,
    flow_id: String,
    started_at: String,
    finished_at: String,
    status: String,
    summary: String,
    doc: serde_json::Value,
) -> CommandResult<crate::database::flows::FlowRunSummary> {
    let _operation = logging::OperationGuard::new("command.flows_save_run");
    state
        .plugins
        .flows()
        .save_run(
            state.inner(),
            id,
            flow_id,
            started_at,
            finished_at,
            status,
            summary,
            doc,
        )
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_delete_runs(
    state: State<'_, AppState>,
    flow_id: String,
    run_id: Option<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.flows_delete_runs");
    state
        .plugins
        .flows()
        .delete_runs(state.inner(), flow_id, run_id)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn flows_check_scope(
    state: State<'_, AppState>,
    hosts: Vec<String>,
) -> CommandResult<Vec<String>> {
    state
        .plugins
        .flows()
        .out_of_scope_hosts(state.inner(), hosts)
        .await
        .map_err(|error| error.to_string())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCallCompletion {
    id: String,
    ok: bool,
    #[serde(default)]
    result: serde_json::Value,
    #[serde(default)]
    error: Option<String>,
}

#[tauri::command]
pub async fn mcp_register_tools(
    state: State<'_, AppState>,
    tools: Vec<crate::mcp::McpToolDefinition>,
    instructions: String,
) -> CommandResult<usize> {
    if tools.len() > 2_000 {
        return Err("too many MCP tools".into());
    }
    let count = tools.len();
    state.mcp.register_catalog(tools, instructions);
    Ok(count)
}

#[tauri::command]
pub async fn mcp_complete_call(
    state: State<'_, AppState>,
    completion: McpCallCompletion,
) -> CommandResult<bool> {
    let outcome = if completion.ok {
        Ok(completion.result)
    } else {
        Err(completion
            .error
            .unwrap_or_else(|| "the tool failed".to_string()))
    };
    Ok(state.mcp.complete_call(&completion.id, outcome))
}

#[tauri::command]
pub async fn get_mcp_status(state: State<'_, AppState>) -> CommandResult<crate::mcp::McpStatus> {
    Ok(state.mcp.status().await)
}

#[tauri::command]
pub async fn regenerate_mcp_token(state: State<'_, AppState>) -> CommandResult<SettingsState> {
    let _operation = logging::OperationGuard::new("command.regenerate_mcp_token");
    let mut settings = state.settings.read().await.clone();
    settings.mcp_token = crate::mcp::generate_token();
    state.mcp.apply(&settings).await?;
    crate::settings::save_global(&settings).map_err(|error| error.to_string())?;
    *state.settings.write().await = settings.clone();
    tracing::info!(module = "mcp", "MCP access token regenerated");
    Ok(settings)
}

#[tauri::command]
pub async fn decoder_transform(
    input: String,
    operation: String,
    padding: bool,
) -> CommandResult<DecodeResult> {
    let _operation = logging::OperationGuard::new("command.decoder_transform");
    if input.len() > MAX_DECODER_INPUT_BYTES {
        return Err("decoder input exceeds 5 MiB".into());
    }
    tokio::task::spawn_blocking(move || {
        crate::decoder::transform(&input, &operation, padding).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn compare_text(
    left: String,
    right: String,
    granularity: String,
) -> CommandResult<DiffResult> {
    let _operation = logging::OperationGuard::new("command.compare_text");
    if left.len() > MAX_COMPARE_INPUT_BYTES || right.len() > MAX_COMPARE_INPUT_BYTES {
        return Err("compare input exceeds 1 MiB".into());
    }
    tokio::task::spawn_blocking(move || crate::comparer::compare(&left, &right, &granularity))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn save_workspace(state: State<'_, AppState>, workspace: String) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.save_workspace");
    const MAX_WORKSPACE_BYTES: usize = 512 * 1024 * 1024;
    let workspace_bytes = workspace.len();
    if workspace.len() > MAX_WORKSPACE_BYTES {
        tracing::error!(
            target: "witness_lib::project",
            operation = "workspace_save",
            phase = "validate",
            bytes = workspace_bytes,
            error = "workspace snapshot is too large to save",
            "workspace save rejected"
        );
        return Err("workspace snapshot is too large to save".into());
    }
    let parsed = match serde_json::from_str::<serde_json::Value>(&workspace) {
        Ok(parsed) => parsed,
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "workspace_save",
                phase = "validate",
                bytes = workspace_bytes,
                error = %error,
                "workspace save rejected because the snapshot is invalid JSON"
            );
            return Err(format!("invalid workspace snapshot: {error}"));
        }
    };
    let _save_guard = state.project_save_lock.lock().await;
    let path = ensure_wns(state.inner()).await.inspect_err(|_error| {
        tracing::error!(
            target: "witness_lib::project",
            operation = "workspace_save",
            phase = "resolve_working_copy",
            error = NO_PROJECT_MSG,
            "workspace save rejected because no project is open"
        );
    })?;
    let target = path.join("workspace.json");
    let temporary = path.join("workspace.json.part");
    if let Ok(existing) = tokio::fs::read(&target).await {
        if let Ok(existing) = serde_json::from_slice::<serde_json::Value>(&existing) {
            if same_workspace_snapshot(&existing, &parsed) {
                return Ok(());
            }
        }
    }
    drop(parsed);
    tracing::info!(
        target: "witness_lib::project",
        operation = "workspace_save",
        phase = "started",
        working_path = %path.display(),
        target = %target.display(),
        temporary = %temporary.display(),
        bytes = workspace_bytes,
        "workspace save started"
    );
    if let Err(error) = tokio::fs::write(&temporary, workspace).await {
        tracing::error!(
            target: "witness_lib::project",
            operation = "workspace_save",
            phase = "write_temporary_snapshot",
            temporary = %temporary.display(),
            error = %error,
            "workspace save failed while writing the temporary snapshot"
        );
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error.to_string());
    }
    let replace_target = target.clone();
    let replace_temp = temporary.clone();
    let replace_result = tokio::task::spawn_blocking(move || {
        crate::export::replace_file(replace_temp, &replace_target)
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Err(error) = replace_result {
        tracing::error!(
            target: "witness_lib::project",
            operation = "workspace_save",
            phase = "install_snapshot",
            target = %target.display(),
            error = %error,
            "workspace save failed while installing the snapshot"
        );
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error.to_string());
    }
    mark_dirty(state.inner()).await;
    tracing::info!(
        target: "witness_lib::project",
        operation = "workspace_save",
        phase = "completed",
        working_path = %path.display(),
        target = %target.display(),
        bytes = workspace_bytes,
        "workspace save completed"
    );
    Ok(())
}

fn same_workspace_snapshot(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    match (left.as_object(), right.as_object()) {
        (Some(left), Some(right)) => left
            .iter()
            .filter(|(key, _)| key.as_str() != "savedAt")
            .eq(right.iter().filter(|(key, _)| key.as_str() != "savedAt")),
        _ => left == right,
    }
}

#[tauri::command]
pub async fn get_workspace(state: State<'_, AppState>) -> CommandResult<Option<String>> {
    let _operation = logging::OperationGuard::new("command.get_workspace");
    let _save_guard = state.project_save_lock.lock().await;
    let Some(path) = state.project.read().await.current_project_path.clone() else {
        return Ok(None);
    };
    let workspace = match tokio::fs::read_to_string(path.join("workspace.json")).await {
        Ok(workspace) => workspace,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if workspace.len() > 512 * 1024 * 1024 {
        return Err("workspace snapshot is too large to load".into());
    }
    Ok(Some(workspace))
}

fn path_is_within(source: &Path, candidate: &Path) -> bool {
    let Some(source) = normalize_path(source) else {
        return false;
    };
    let Some(candidate) = normalize_path(candidate) else {
        return false;
    };
    candidate == source || candidate.starts_with(source)
}

async fn restore_database_after_cleanup_failure(
    state: &AppState,
    path: &Path,
    database_was_open: bool,
    operation_name: &str,
) -> Option<String> {
    if !database_was_open {
        return None;
    }
    let database_path = path.join("witness.sqlite3");
    if !database_path.is_file() {
        let error = format!(
            "project database file is missing at {}",
            database_path.display()
        );
        tracing::error!(
            target: "witness_lib::project",
            operation = operation_name,
            phase = "database_restore_after_cleanup_failure",
            working_path = %path.display(),
            database = %database_path.display(),
            error = %error,
            "project database could not be restored after cleanup failed"
        );
        return Some(error);
    }
    let opened = Database::open(path).and_then(|database| {
        DatabaseReaders::open_connections(path).map(|readers| (database, readers))
    });
    match opened {
        Ok((database, readers)) => {
            *state.database.lock().await = Some(database);
            state.database_reader.install(readers).await;
            tracing::info!(
                target: "witness_lib::project",
                operation = operation_name,
                phase = "database_restored_after_cleanup_failure",
                working_path = %path.display(),
                "project database restored after cleanup failed"
            );
            None
        }
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = operation_name,
                phase = "database_restore_after_cleanup_failure",
                working_path = %path.display(),
                error = %error,
                "project database could not be restored after cleanup failed"
            );
            Some(error.to_string())
        }
    }
}

fn normalize_path(path: &Path) -> Option<PathBuf> {
    let mut normalized = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().ok()?
    };
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            std::path::Component::RootDir => normalized.push(component.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::Normal(value) => normalized.push(value),
        }
    }
    Some(normalized)
}

#[tauri::command]
pub async fn save_project(
    state: State<'_, AppState>,
    destination: Option<String>,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.save_project");
    let (name, destination) = save_project_to(state.inner(), destination).await?;
    if let Err(error) = crate::settings::record_recent_project(&name, &destination) {
        tracing::warn!(%error, "failed to update recent projects");
    }
    Ok(())
}

async fn save_project_to(
    state: &AppState,
    destination: Option<String>,
) -> CommandResult<(String, PathBuf)> {
    let project = state.project.read().await.clone();
    let source = match project.current_project_path.clone() {
        Some(source) => source,
        None => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "save",
                phase = "resolve_working_copy",
                error = NO_PROJECT_MSG,
                "project save rejected because no project is open"
            );
            return Err(NO_PROJECT_MSG.into());
        }
    };
    let raw_destination = destination
        .or_else(|| {
            project
                .archive_path
                .as_ref()
                .map(|path| path.display().to_string())
        })
        .ok_or_else(|| "choose a destination .wns file".to_string())?;
    let raw_destination = raw_destination.trim();
    if raw_destination.is_empty() {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "validate_destination",
            working_path = %source.display(),
            error = "choose a destination .wns file",
            "project save rejected because the destination is empty"
        );
        return Err("choose a destination .wns file".into());
    }
    let mut destination = PathBuf::from(raw_destination);
    if destination.extension().is_none() {
        destination.set_extension(PROJECT_EXTENSION);
    }
    let is_witness = destination
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION));
    if !is_witness {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "validate_destination",
            working_path = %source.display(),
            destination = %destination.display(),
            error = "project files must use the .wns extension",
            "project save rejected because the destination is not an .wns file"
        );
        return Err("project files must use the .wns extension".into());
    }
    if destination.is_dir() {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "validate_destination",
            working_path = %source.display(),
            destination = %destination.display(),
            error = "destination is a directory",
            "project save rejected because the destination is a directory"
        );
        return Err("choose a .wns file path outside the active project working copy".into());
    }
    if destination == source || destination.starts_with(&source) {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "validate_destination",
            working_path = %source.display(),
            destination = %destination.display(),
            error = "destination is inside the active project working copy",
            "project save rejected because the destination is inside the working copy"
        );
        return Err("choose a .wns file path outside the active project working copy".into());
    }
    if path_is_within(&source, &destination) {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "validate_destination",
            working_path = %source.display(),
            destination = %destination.display(),
            error = "destination resolves inside the active project working copy",
            "project save rejected because the destination resolves inside the working copy"
        );
        return Err("choose a .wns file path outside the active project working copy".into());
    }
    let name = project
        .name
        .clone()
        .unwrap_or_else(|| "Witness Project".into());
    tracing::info!(
        target: "witness_lib::project",
        operation = "save",
        phase = "started",
        working_path = %source.display(),
        destination = %destination.display(),
        project_name = %name,
        "project save started"
    );
    if let Some(parent) = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if let Err(error) = tokio::fs::create_dir_all(parent).await {
            tracing::error!(
                target: "witness_lib::project",
                operation = "save",
                phase = "create_destination_parent",
                parent = %parent.display(),
                destination = %destination.display(),
                error = %error,
                "project save failed while creating the destination directory"
            );
            return Err(error.to_string());
        }
    }
    tracing::info!(
        target: "witness_lib::project",
        operation = "save",
        phase = "waiting_for_save_lock",
        working_path = %source.display(),
        destination = %destination.display(),
        "project save waiting for the save lock"
    );
    let _export_guard = state.project_export_lock.lock().await;
    let save_guard = state.project_save_lock.lock().await;
    tracing::info!(
        target: "witness_lib::project",
        operation = "save",
        phase = "save_lock_acquired",
        working_path = %source.display(),
        destination = %destination.display(),
        "project save acquired the save lock"
    );
    let current_project = state.project.read().await.clone();
    if current_project.current_project_path.as_ref() != Some(&source) {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "validate_project_state",
            working_path = %source.display(),
            destination = %destination.display(),
            error = "project changed while save was waiting for the save lock",
            "project save rejected because the working copy changed"
        );
        return Err("project changed while save was waiting; please retry".into());
    }
    let name = current_project
        .name
        .clone()
        .unwrap_or_else(|| "Witness Project".into());
    let saved_generation = current_project.save_generation;
    let database_guard = match checkpoint_for_archive(state).await {
        Ok(guard) => guard,
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "save",
                phase = "checkpoint",
                working_path = %source.display(),
                destination = %destination.display(),
                error = %error,
                "project save failed while checkpointing the database"
            );
            return Err(error.to_string());
        }
    };
    let auto_checkpoint_paused = if let Some(database) = database_guard.as_ref() {
        tracing::info!(
            target: "witness_lib::project",
            operation = "save",
            phase = "checkpoint_completed",
            working_path = %source.display(),
            destination = %destination.display(),
            "project database checkpoint completed"
        );
        if let Err(error) = database.pause_auto_checkpoint() {
            tracing::error!(
                target: "witness_lib::project",
                operation = "save",
                phase = "pause_auto_checkpoint",
                working_path = %source.display(),
                destination = %destination.display(),
                error = %error,
                "project save failed to pause automatic checkpoints"
            );
            return Err(error.to_string());
        }
        true
    } else {
        tracing::warn!(
            target: "witness_lib::project",
            operation = "save",
            phase = "checkpoint_skipped",
            working_path = %source.display(),
            destination = %destination.display(),
            "project save is proceeding without an open database"
        );
        false
    };
    drop(database_guard);
    drop(save_guard);
    let archive_result = export_working_copy(&source, &destination, &name).await;
    if auto_checkpoint_paused {
        if let Some(database) = state.database.lock().await.as_ref() {
            if let Err(error) = database.resume_auto_checkpoint() {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "save",
                    phase = "resume_auto_checkpoint",
                    working_path = %source.display(),
                    error = %error,
                    "project save failed to resume automatic checkpoints"
                );
            }
        }
    }
    if let Err(error) = archive_result {
        tracing::error!(
            target: "witness_lib::project",
            operation = "save",
            phase = "archive_export",
            working_path = %source.display(),
            destination = %destination.display(),
            error = %error,
            "project save failed while exporting the .wns archive"
        );
        return Err(error);
    }
    tracing::info!(
        target: "witness_lib::project",
        operation = "save",
        phase = "archive_installed",
        working_path = %source.display(),
        destination = %destination.display(),
        "project archive installed successfully"
    );
    let clean = {
        let mut project = state.project.write().await;
        project.archive_path = Some(destination.clone());
        if project.temporary {
            project.working_path_owned = true;
        }
        project.temporary = false;
        crate::project::mark_saved(&mut project, &source, Some(&destination), saved_generation)
    };
    if !clean {
        tracing::info!(
            target: "witness_lib::project",
            operation = "save",
            phase = "changed_during_save",
            working_path = %source.display(),
            destination = %destination.display(),
            "project changed while it was saved and stays dirty for the next save"
        );
    }
    state.event_bus.publish(Event::Project(ProjectEvent::Saved {
        path: destination.display().to_string(),
    }));
    tracing::info!(
        target: "witness_lib::project",
        operation = "save",
        phase = "completed",
        working_path = %source.display(),
        destination = %destination.display(),
        "project save completed"
    );
    Ok((project.name.unwrap_or(name), destination))
}

async fn export_working_copy(source: &Path, destination: &Path, name: &str) -> CommandResult<()> {
    let source_for_task = source.to_path_buf();
    let destination_for_task = destination.to_path_buf();
    let project_name_for_task = name.to_string();
    match tokio::task::spawn_blocking(move || {
        crate::export::export_witness_archive(
            &source_for_task,
            &destination_for_task,
            &project_name_for_task,
        )
    })
    .await
    {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "save",
                phase = "archive_task",
                working_path = %source.display(),
                destination = %destination.display(),
                error = %error,
                "project save archive task failed to complete"
            );
            Err(error.to_string())
        }
    }
}

#[tauri::command]
pub async fn tool_import_file(state: State<'_, AppState>, path: String) -> CommandResult<Vec<u8>> {
    let _operation = logging::OperationGuard::new("command.tool_import_file");
    let roots = tool_roots(state.inner()).await;
    let path = tokio::task::spawn_blocking(move || roots.existing_file(&path))
        .await
        .map_err(|error| error.to_string())??;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|error| error.to_string())?;
    if metadata.len() > MAX_IMPORT_FILE_BYTES {
        return Err("request file exceeds 10 MiB".into());
    }
    tokio::fs::read(path)
        .await
        .map_err(|error| error.to_string())
}

async fn tool_roots(state: &AppState) -> crate::tool_files::ToolRoots {
    let archive = state.project.read().await.archive_path.clone();
    crate::tool_files::ToolRoots::for_project(archive.as_deref())
}

#[tauri::command]
pub async fn tool_project_path(
    state: State<'_, AppState>,
    path: String,
    access: String,
) -> CommandResult<String> {
    let _operation = logging::OperationGuard::new("command.tool_project_path");
    let is_project = Path::new(path.trim())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION));
    if !is_project {
        return Err(format!("project paths must end in .{PROJECT_EXTENSION}"));
    }
    let roots = tool_roots(state.inner()).await;
    let resolved = tokio::task::spawn_blocking(move || match access.as_str() {
        "create" => roots.new_path(&path),
        "delete" => roots.existing_file(&path),
        "open" => roots
            .existing_file(&path)
            .or_else(|error| recent_project_path(&path).ok_or(error)),
        _ => Err("access must be open, create, or delete".into()),
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(resolved.display().to_string())
}

fn recent_project_path(path: &str) -> Option<PathBuf> {
    let canonical = Path::new(path.trim()).canonicalize().ok()?;
    crate::settings::load_recent_projects()
        .ok()?
        .iter()
        .filter_map(|project| Path::new(&project.path).canonicalize().ok())
        .any(|candidate| candidate == canonical)
        .then_some(canonical)
}

#[tauri::command]
pub async fn open_in_repeater(
    state: State<'_, AppState>,
    raw: crate::http::base64_bytes::Base64Bytes,
    tls: bool,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.open_in_repeater");
    state.event_bus.publish(Event::Repeater(RepeaterEvent {
        request_id: uuid::Uuid::new_v4().to_string(),
        status: "openTab".into(),
        raw: Some(raw.0),
        tls: Some(tls),
    }));
    Ok(())
}

#[tauri::command]
pub async fn get_app_snapshot(state: State<'_, AppState>) -> CommandResult<AppSnapshot> {
    let _operation = logging::OperationGuard::new("command.get_app_snapshot");
    Ok(state.snapshot().await)
}

async fn reconfigure_interception(
    state: &AppState,
    matcher_changed: bool,
    scope_only_changed: bool,
    enabled: bool,
) -> usize {
    let flush_pending = matcher_changed || (scope_only_changed && !state.scope.is_empty().await);
    if !flush_pending {
        state.interceptions.set_enabled(enabled).await;
        return 0;
    }
    let forwarded = state.interceptions.set_enabled(false).await;
    state.interceptions.set_enabled(enabled).await;
    forwarded
}

#[tauri::command]
pub async fn take_settings_notice() -> CommandResult<Option<String>> {
    Ok(crate::settings::take_load_notice())
}

#[tauri::command]
pub async fn update_settings(
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> CommandResult<SettingsState> {
    let _operation = logging::OperationGuard::new("command.update_settings");
    let previous = state.settings.read().await.clone();
    let mut settings = previous.clone();
    patch.apply(&mut settings);
    if !matches!(settings.theme.as_str(), "dark" | "light") {
        return Err("theme must be dark or light".into());
    }
    if !(10..=24).contains(&settings.font_size) {
        return Err("interface font size must be between 10 and 24 pixels".into());
    }
    if !(9..=24).contains(&settings.message_editor_font_size) {
        return Err("message editor font size must be between 9 and 24 pixels".into());
    }
    if !(20..=75).contains(&settings.layout_split_percent) {
        return Err("history split must be between 20 and 75 percent".into());
    }
    if cfg!(target_os = "macos") {
        if !matches!(settings.shortcut_modifier.as_str(), "command" | "control") {
            return Err("shortcut modifier must be command or control".into());
        }
    } else if settings.shortcut_modifier != "control" {
        return Err("shortcut modifier must be control on this platform".into());
    }
    if settings.proxy_port == 0 || settings.proxy_bind_address.trim().is_empty() {
        return Err("proxy bind address and port are required".into());
    }
    if settings.certificate_directory.trim().is_empty() {
        return Err("certificate directory is required".into());
    }
    if !(100..=1_000_000).contains(&settings.history_limit) {
        return Err("history limit must be between 100 and 1,000,000 entries".into());
    }
    if settings.autosave_interval_seconds == 0 || settings.upstream_timeout_seconds == 0 {
        return Err("autosave and timeout values must be greater than zero".into());
    }
    if settings.ai_base_url.len() > 2_048 {
        return Err("AI Base URL is too long".into());
    }
    if !settings.ai_base_url.trim().is_empty() {
        crate::ai::validate_base_url(&settings.ai_base_url).map_err(|error| error.to_string())?;
    }
    if settings.ai_model_name.len() > 256 {
        return Err("AI model name is too long".into());
    }
    if !(1..=crate::state::AI_REQUEST_TIMEOUT_MAX_SECONDS)
        .contains(&settings.ai_request_timeout_seconds)
    {
        return Err(format!(
            "AI request timeout must be between 1 and {} seconds",
            crate::state::AI_REQUEST_TIMEOUT_MAX_SECONDS
        ));
    }
    if !(1..=crate::state::AI_TURN_STEP_LIMIT_MAX).contains(&settings.ai_turn_step_limit) {
        return Err(format!(
            "AI turn step limit must be between 1 and {}",
            crate::state::AI_TURN_STEP_LIMIT_MAX
        ));
    }
    if settings.ai_api_key_prefix.chars().count() > 3
        || settings.ai_api_key_suffix.chars().count() > 3
    {
        return Err("AI API key display markers cannot exceed three characters".into());
    }
    if !matches!(settings.upstream_proxy.kind.as_str(), "http" | "socks5") {
        return Err("upstream proxy type must be http or socks5".into());
    }
    if settings.upstream_proxy.enabled {
        if settings.upstream_proxy.host.trim().is_empty() {
            return Err("Configure upstream proxy before enabling it".into());
        }
        if settings.upstream_proxy.port == 0 {
            return Err("upstream proxy port must be between 1 and 65535".into());
        }
    }
    if !matches!(
        settings.compression_mode.as_str(),
        "decompressAll" | "decompressText" | "passThrough"
    ) {
        return Err("invalid compression mode".into());
    }
    if !matches!(
        settings.proxy_intercept_mode.as_str(),
        "allRequests" | "allResponses" | "requestsAndResponses" | "none"
    ) {
        return Err("invalid interception mode".into());
    }
    if settings.intercept_content_types.len() > 10
        || settings.intercept_content_types.iter().any(|content_type| {
            !matches!(
                content_type.as_str(),
                "html"
                    | "javascript"
                    | "css"
                    | "json"
                    | "xml"
                    | "images"
                    | "fonts"
                    | "media"
                    | "documents"
                    | "other"
            )
        })
    {
        return Err("invalid interception content-type filter".into());
    }
    validate_interception_rules(&settings.request_interception_rules, "request")?;
    validate_interception_rules(&settings.response_interception_rules, "response")?;
    validate_match_replace_rules(&settings.match_replace_rules)?;
    if settings.mcp_port < 1024 {
        return Err("MCP port must be between 1024 and 65535".into());
    }
    if settings.mcp_enabled && settings.mcp_token.trim().is_empty() {
        settings.mcp_token = crate::mcp::generate_token();
    }
    if settings.mcp_enabled
        && settings.proxy_port == settings.mcp_port
        && matches!(
            settings.proxy_bind_address.trim(),
            "127.0.0.1" | "0.0.0.0" | "localhost"
        )
    {
        return Err("MCP port must differ from the proxy port".into());
    }
    let network_changed = previous.proxy_port != settings.proxy_port
        || previous.proxy_bind_address != settings.proxy_bind_address;
    let certificate_changed = previous.certificate_directory != settings.certificate_directory;
    if state.proxy.read().await.running && (network_changed || certificate_changed) {
        return Err("stop the proxy before applying network or certificate changes".into());
    }
    let mcp_changed = previous.mcp_enabled != settings.mcp_enabled
        || previous.mcp_port != settings.mcp_port
        || previous.mcp_read_only != settings.mcp_read_only
        || previous.mcp_token != settings.mcp_token;
    if mcp_changed {
        state.mcp.apply(&settings).await?;
    }
    if certificate_changed {
        *state.certificate_authority.write().await = None;
        state.proxy.write().await.certificate_status = "missing; generate a CA certificate".into();
    }
    let interception_matcher_changed = previous.proxy_intercept_mode
        != settings.proxy_intercept_mode
        || previous.intercept_content_types != settings.intercept_content_types
        || previous.request_interception_rules != settings.request_interception_rules
        || previous.response_interception_rules != settings.response_interception_rules;
    let scope_only_changed = previous.intercept_in_scope_only != settings.intercept_in_scope_only;
    let forwarded = reconfigure_interception(
        state.inner(),
        interception_matcher_changed,
        scope_only_changed,
        settings.interception_enabled(),
    )
    .await;
    if forwarded > 0 {
        tracing::info!(
            module = "interception",
            forwarded,
            "pending interceptions forwarded because interception was disabled"
        );
    }
    {
        let mut proxy = state.proxy.write().await;
        proxy.port = settings.proxy_port;
        proxy.bind_address = settings.proxy_bind_address.clone();
        proxy.intercepting = settings.interception_enabled();
    }
    state.project.write().await.autosave_interval_seconds =
        settings.autosave_interval_seconds.max(1);
    crate::settings::save_global(&settings).map_err(|error| error.to_string())?;
    if previous.ignore_upstream_certificate_errors != settings.ignore_upstream_certificate_errors {
        *state.upstream_tls_config.write().await = CertificateAuthority::upstream_client_config(
            settings.ignore_upstream_certificate_errors,
        );
        tracing::warn!(
            module = "settings",
            enabled = settings.ignore_upstream_certificate_errors,
            "upstream TLS certificate verification changed"
        );
    }
    *state.settings.write().await = settings.clone();
    tracing::info!(module = "settings", "application settings updated");
    Ok(settings)
}

#[tauri::command]
pub async fn set_ai_api_key(
    state: State<'_, AppState>,
    api_key: String,
) -> CommandResult<AiKeyStatus> {
    let _operation = logging::OperationGuard::new("command.set_ai_api_key");
    if api_key.is_empty() {
        return Err("AI API key cannot be empty".into());
    }
    let origin =
        crate::ai::key_origin(&state.settings.read().await.ai_base_url).ok_or_else(|| {
            "Set a valid AI Base URL before saving the API key. The key is only sent to that host."
                .to_string()
        })?;
    let (prefix, suffix) = crate::ai::mask_key(&api_key);
    begin_ai_credential_operation(state.inner(), AI_CREDENTIAL_OPERATION_SAVE)?;
    let app_state = (*state).clone();
    let operation_prefix = prefix.clone();
    let operation_suffix = suffix.clone();
    tokio::spawn(async move {
        let result: CommandResult<()> = async {
            wait_for_ai_credentials(&app_state).await?;
            let credentials = app_state.ai_credentials.clone();
            tracing::info!(
                module = "credentials",
                "AI credential snapshot save started"
            );
            tokio::task::spawn_blocking(move || {
                let credentials = credentials
                    .lock()
                    .map_err(|_| "AI credential store lock poisoned".to_string())?;
                credentials
                    .as_ref()
                    .ok_or_else(|| "AI credential store is not initialized".to_string())?
                    .save_key(&api_key)
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| format!("AI credential save task failed: {error}"))??;
            tracing::info!(
                module = "credentials",
                "AI credential snapshot save completed"
            );
            save_ai_key_settings(&app_state, operation_prefix, operation_suffix, origin).await
        }
        .await;
        complete_ai_credential_operation(&app_state, result);
    });
    let settings = state.settings.read().await.clone();
    Ok(ai_key_status(state.inner(), &settings))
}

#[tauri::command]
pub async fn delete_ai_api_key(state: State<'_, AppState>) -> CommandResult<AiKeyStatus> {
    let _operation = logging::OperationGuard::new("command.delete_ai_api_key");
    begin_ai_credential_operation(state.inner(), AI_CREDENTIAL_OPERATION_DELETE)?;
    let app_state = (*state).clone();
    tokio::spawn(async move {
        let result: CommandResult<()> = async {
            delete_ai_credentials(&app_state).await?;
            clear_ai_key_settings(&app_state).await
        }
        .await;
        complete_ai_credential_operation(&app_state, result);
    });
    let settings = state.settings.read().await.clone();
    Ok(ai_key_status(state.inner(), &settings))
}

#[tauri::command]
pub async fn get_ai_api_key_status(state: State<'_, AppState>) -> CommandResult<AiKeyStatus> {
    let _operation = logging::OperationGuard::new("command.get_ai_api_key_status");
    let settings = state.settings.read().await.clone();
    Ok(ai_key_status(state.inner(), &settings))
}

#[tauri::command]
pub async fn get_ai_runtime_status(state: State<'_, AppState>) -> CommandResult<AiRuntimeStatus> {
    let _operation = logging::OperationGuard::new("command.get_ai_runtime_status");
    Ok(ai_runtime_status(state.inner()))
}

#[tauri::command]
pub async fn ai_infer(
    state: State<'_, AppState>,
    request: AiInferenceRequest,
) -> CommandResult<AiInferenceResponse> {
    let _operation = logging::OperationGuard::new("command.ai_infer");
    let request_id = request
        .request_id
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let cancellation = CancellationToken::new();
    {
        let mut cancellations = state.ai_inference_cancellations.lock().await;
        if cancellations.contains_key(&request_id) {
            return Err("an AI inference request with this ID is already running".into());
        }
        cancellations.insert(request_id.clone(), cancellation.clone());
    }

    let result = async {
        ensure_ai_credentials_idle(state.inner())?;
        tokio::select! {
            _ = cancellation.cancelled() => Err("AI inference cancelled".to_string()),
            result = wait_for_ai_credentials(state.inner()) => result,
        }?;
        ensure_ai_credentials_idle(state.inner())?;
        let settings = state.settings.read().await.clone();
        if !settings.ai_enabled {
            return Err("AI Controller is disabled in Settings".into());
        }
        let credentials = state.ai_credentials.clone();
        let api_key = tokio::task::spawn_blocking(move || {
            let guard = credentials
                .lock()
                .map_err(|_| "AI credential store lock poisoned".to_string())?;
            guard
                .as_ref()
                .ok_or_else(|| "AI credential store is not initialized".to_string())?
                .key()
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("AI credential read task failed: {error}"))??;
        crate::ai::infer(&settings, request, api_key, cancellation)
            .await
            .map_err(|error| error.to_string())
    }
    .await;

    state
        .ai_inference_cancellations
        .lock()
        .await
        .remove(&request_id);
    result
}

#[tauri::command]
pub async fn cancel_ai_infer(state: State<'_, AppState>, request_id: String) -> CommandResult<()> {
    if let Some(cancellation) = state
        .ai_inference_cancellations
        .lock()
        .await
        .get(&request_id)
        .cloned()
    {
        cancellation.cancel();
    }
    Ok(())
}

#[tauri::command]
pub async fn test_ai_connection(state: State<'_, AppState>) -> CommandResult<AiConnectionResult> {
    let _operation = logging::OperationGuard::new("command.test_ai_connection");
    ensure_ai_credentials_idle(state.inner())?;
    wait_for_ai_credentials(state.inner()).await?;
    ensure_ai_credentials_idle(state.inner())?;
    let settings = state.settings.read().await.clone();
    let credentials = state.ai_credentials.clone();
    let api_key = tokio::task::spawn_blocking(move || {
        let guard = credentials
            .lock()
            .map_err(|_| "AI credential store lock poisoned".to_string())?;
        guard
            .as_ref()
            .ok_or_else(|| "AI credential store is not initialized".to_string())?
            .key()
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("AI credential read task failed: {error}"))??;
    crate::ai::test_connection(&settings, api_key)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn pick_project_file() -> CommandResult<Option<String>> {
    let _operation = logging::OperationGuard::new("command.pick_project_file");
    Ok(rfd::AsyncFileDialog::new()
        .set_title("Open a Witness project")
        .add_filter("Witness project", &[PROJECT_EXTENSION])
        .pick_file()
        .await
        .map(|file| file.path().display().to_string()))
}

#[tauri::command]
pub async fn pick_project_save_path() -> CommandResult<Option<String>> {
    let _operation = logging::OperationGuard::new("command.pick_project_save_path");
    let directory = crate::tool_files::witness_folder()
        .ok_or_else(|| "home directory is unavailable".to_string())?;
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(|error| error.to_string())?;
    Ok(rfd::AsyncFileDialog::new()
        .set_directory(directory)
        .set_title("Save Witness project")
        .add_filter("Witness project", &[PROJECT_EXTENSION])
        .set_file_name(format!("witness-project.{PROJECT_EXTENSION}"))
        .save_file()
        .await
        .map(|file| file.path().display().to_string()))
}

#[tauri::command]
pub async fn set_proxy_environment(
    state: State<'_, AppState>,
    enabled: bool,
    variables: Vec<crate::environment::EnvironmentVariable>,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.set_proxy_environment");
    if enabled {
        crate::environment::check(&variables)?;
    }
    *state.proxy_environment.write().await = crate::state::ProxyEnvironment { enabled, variables };
    Ok(())
}

#[tauri::command]
pub async fn generate_ca_certificate(state: State<'_, AppState>) -> CommandResult<CertificateInfo> {
    let _operation = logging::OperationGuard::new("command.generate_ca_certificate");
    let directory = state.settings.read().await.certificate_directory.clone();
    let certificate_path = PathBuf::from(&directory).join("witness-ca.pem");
    let generated = !certificate_path.exists();
    let authority =
        CertificateAuthority::load_or_create(&directory).map_err(|error| error.to_string())?;
    *state.certificate_authority.write().await = Some(authority);
    let status = "present; install witness-ca.pem in your browser".to_string();
    state.proxy.write().await.certificate_status = status.clone();
    state
        .event_bus
        .publish(Event::Proxy(ProxyEvent::TlsStatus { status }));
    Ok(CertificateInfo {
        certificate_path: certificate_path.display().to_string(),
        generated,
    })
}

#[tauri::command]
pub async fn start_proxy(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.start_proxy");
    let _lifecycle = state.proxy_lifecycle.lock().await;
    let mut guard = state.proxy_task.lock().await;
    if guard.is_some() || state.proxy.read().await.running {
        return Err("proxy is already running".into());
    }
    let cancellation = CancellationToken::new();
    let task_cancellation = cancellation.clone();
    let app_state = (*state).clone();
    let cleanup_state = app_state.clone();
    let handle = tauri::async_runtime::spawn(async move {
        if let Err(error) = ProxyEngine::run(app_state.clone(), task_cancellation).await {
            app_state
                .event_bus
                .publish(Event::Proxy(crate::event_bus::ProxyEvent::Error {
                    message: error.to_string(),
                }));
            app_state.proxy.write().await.running = false;
        }
        *cleanup_state.proxy_task.lock().await = None;
    });
    *guard = Some(ProxyTask {
        cancellation,
        handle,
    });
    Ok(())
}

#[tauri::command]
pub async fn stop_proxy(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.stop_proxy");
    let _lifecycle = state.proxy_lifecycle.lock().await;
    let restore_interception = state.settings.read().await.interception_enabled();
    state.interceptions.set_enabled(false).await;
    let task = state.proxy_task.lock().await.take();
    if let Some(task) = task {
        task.cancellation.cancel();
        task.handle.abort();
        let _ = task.handle.await;
    }

    let publish_stopped = {
        let mut proxy = state.proxy.write().await;
        let publish_stopped = proxy.running;
        proxy.running = false;
        proxy.connection_count = 0;
        publish_stopped
    };
    if publish_stopped {
        state.event_bus.publish(Event::Proxy(ProxyEvent::Stopped));
    }
    state.interceptions.set_enabled(restore_interception).await;
    Ok(())
}

async fn activate_project(
    state: &AppState,
    info: ProjectInfo,
    temporary: bool,
    created: bool,
) -> CommandResult<()> {
    activate_project_with(state, info, temporary, created, true).await
}

async fn activate_project_with(
    state: &AppState,
    info: ProjectInfo,
    temporary: bool,
    created: bool,
    discard_on_failure: bool,
) -> CommandResult<()> {
    let _export_guard = state.project_export_lock.lock().await;
    let _save_guard = state.project_save_lock.lock().await;
    let path = info.path.clone();
    let name = info.name.clone();
    let owned_path = info.owned_path;
    let activation = tokio::task::spawn_blocking(
        move || -> CommandResult<(Database, Vec<Database>, ScopeSnapshot)> {
            let database = Database::open(&path).map_err(|error| error.to_string())?;
            if owned_path {
                database
                    .rebase_body_paths_to_project()
                    .map_err(|error| error.to_string())?;
            }
            if !database
                .integrity_check()
                .map_err(|error| error.to_string())?
            {
                return Err("project database failed its integrity check".into());
            }
            database
                .register_project(&name)
                .map_err(|error| error.to_string())?;
            let scope = database.load_scope().map_err(|error| error.to_string())?;
            let readers =
                DatabaseReaders::open_connections(&path).map_err(|error| error.to_string())?;
            Ok((database, readers, scope))
        },
    )
    .await
    .unwrap_or_else(|error| Err(error.to_string()));
    let (database, readers, scope) = match activation {
        Ok(value) => value,
        Err(error) => {
            if info.owned_path && discard_on_failure {
                let cleanup = tokio::fs::remove_dir_all(&info.path).await;
                ProjectManager::release_working_copy_lock(&info.path);
                if let Err(cleanup_error) = cleanup {
                    if cleanup_error.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(
                            target: "witness_lib::project",
                            operation = "working_copy_cleanup",
                            phase = "activation_failure",
                            working_path = %info.path.display(),
                            error = %cleanup_error,
                            "failed to remove the materialized project after activation failed"
                        );
                    }
                }
            }
            return Err(error);
        }
    };
    let has_current_project = state.project.read().await.current_project_path.is_some()
        || state.database.lock().await.is_some();
    if has_current_project {
        if let Err(error) = close_project_locked(state).await {
            if info.owned_path && discard_on_failure {
                let cleanup = tokio::fs::remove_dir_all(&info.path).await;
                ProjectManager::release_working_copy_lock(&info.path);
                if let Err(cleanup_error) = cleanup {
                    if cleanup_error.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(
                            target: "witness_lib::project",
                            operation = "working_copy_cleanup",
                            phase = "activation_close_failure",
                            working_path = %info.path.display(),
                            error = %cleanup_error,
                            "failed to remove the replacement project after the current project could not close"
                        );
                    }
                }
            }
            return Err(error);
        }
    }
    let display = info.display_path.display().to_string();
    *state.database.lock().await = Some(database);
    state.database_reader.install(readers).await;
    state.scope.replace(scope).await;
    {
        let mut project = state.project.write().await;
        project.current_project_path = Some(info.path.clone());
        project.archive_path = info.archive_path.clone();
        project.name = Some(info.name.clone());
        project.temporary = temporary;
        project.dirty = false;
        project.working_path_owned = info.owned_path;
    }
    state.project_generation.fetch_add(1, Ordering::AcqRel);
    if temporary || info.owned_path {
        state
            .temporary_project_cleanup
            .replace(Some(info.path.clone()));
    }
    if !temporary {
        if let Err(error) = crate::settings::record_recent_project(&info.name, &info.display_path) {
            tracing::warn!(%error, "failed to update recent projects");
        }
    }
    start_history_recorder(state.clone());
    start_autosave(state.clone()).await;
    let event = if created {
        ProjectEvent::Created { path: display }
    } else {
        ProjectEvent::Opened { path: display }
    };
    state.event_bus.publish(Event::Project(event));
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveredProject {
    pub path: String,
    pub temporary: bool,
    pub saved: bool,
}

#[tauri::command]
pub async fn list_recoverable_projects() -> CommandResult<Vec<RecoverableCopy>> {
    let _operation = logging::OperationGuard::new("command.list_recoverable_projects");
    tokio::task::spawn_blocking(ProjectManager::list_recoverable_working_copies)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn recover_project(
    state: State<'_, AppState>,
    id: String,
    destination: Option<String>,
) -> CommandResult<RecoveredProject> {
    let _operation = logging::OperationGuard::new("command.recover_project");
    let destination = destination
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty())
        .map(|path| {
            let mut path = PathBuf::from(path);
            if path.extension().is_none() {
                path.set_extension(PROJECT_EXTENSION);
            }
            path
        });
    let recovery = tokio::task::spawn_blocking(move || {
        ProjectManager::claim_recoverable_copy(&id, destination.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let working = recovery.info.path.clone();
    let archive = recovery.info.archive_path.clone();
    let name = recovery.info.name.clone();
    let display_path = recovery.info.display_path.display().to_string();
    let temporary = recovery.temporary;
    if let Err(error) =
        activate_project_with(state.inner(), recovery.info, temporary, false, false).await
    {
        ProjectManager::relinquish_working_copy(&working);
        return Err(error);
    }
    state.project.write().await.mark_dirty();
    let saved = match archive {
        Some(archive) => save_recovered_project(state.inner(), &working, &archive, &name).await,
        None => false,
    };
    tracing::info!(
        target: "witness_lib::project",
        operation = "working_copy_recovery",
        phase = "completed",
        working_path = %working.display(),
        display_path = %display_path,
        temporary,
        saved,
        "recovered an abandoned working copy"
    );
    Ok(RecoveredProject {
        path: display_path,
        temporary,
        saved,
    })
}

async fn save_recovered_project(
    state: &AppState,
    working: &std::path::Path,
    archive: &std::path::Path,
    name: &str,
) -> bool {
    let _save_guard = state.project_save_lock.lock().await;
    let generation = {
        let project = state.project.read().await;
        if project.current_project_path.as_deref() != Some(working) {
            return false;
        }
        project.save_generation
    };
    let database_guard = state.database.lock().await;
    let checkpoint = match database_guard.as_ref() {
        Some(database) => database.checkpoint().map_err(|error| error.to_string()),
        None => Ok(()),
    };
    let result = match checkpoint {
        Ok(()) => export_recovered_project(working, archive, name).await,
        Err(error) => Err(error),
    };
    drop(database_guard);
    match result {
        Ok(()) => {
            {
                let mut project = state.project.write().await;
                if project.save_generation == generation
                    && project.current_project_path.as_deref() == Some(working)
                {
                    project.dirty = false;
                    ProjectManager::mark_working_copy_clean(working, archive);
                }
            }
            if let Err(error) = crate::settings::record_recent_project(name, archive) {
                tracing::warn!(%error, "failed to update recent projects");
            }
            state.event_bus.publish(Event::Project(ProjectEvent::Saved {
                path: archive.display().to_string(),
            }));
            true
        }
        Err(message) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "working_copy_recovery",
                phase = "save",
                working_path = %working.display(),
                archive_path = %archive.display(),
                error = %message,
                "could not save the recovered project; autosave keeps trying"
            );
            state
                .event_bus
                .publish(Event::Project(ProjectEvent::SaveFailed { message }));
            false
        }
    }
}

async fn export_recovered_project(
    working: &std::path::Path,
    archive: &std::path::Path,
    name: &str,
) -> Result<(), String> {
    if let Some(parent) = archive
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| error.to_string())?;
    }
    let source = working.to_path_buf();
    let destination = archive.to_path_buf();
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || {
        crate::export::export_witness_archive(&source, &destination, &name)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn discard_recoverable_project(id: String) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.discard_recoverable_project");
    tokio::task::spawn_blocking(move || ProjectManager::discard_recoverable_copy(&id))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// How long a restarted instance waits for the previous one to exit and release
/// the temporary session it is reopening.
const UPDATE_RESUME_CLAIM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn update_resume_path() -> CommandResult<PathBuf> {
    update_resume::record_path()
        .ok_or_else(|| "application data directory is unavailable".to_string())
}

/// Records the open project so it reopens after the update restarts the app. The
/// frontend saves a saved project before calling this. A temporary session stays
/// in its working copy, which is flushed here so the restart keeps all of it.
#[tauri::command]
pub async fn prepare_update_restart(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.prepare_update_restart");
    let path = update_resume_path()?;
    let project = state.project.read().await.clone();
    let Some(resume) = ProjectManager::update_resume_for(&project) else {
        return update_resume::clear(&path).map_err(|error| error.to_string());
    };
    if matches!(resume, UpdateResume::Temporary { .. }) {
        drop(
            checkpoint_for_archive(state.inner())
                .await
                .map_err(|error| error.to_string())?,
        );
    }
    update_resume::write(&path, &resume, std::time::SystemTime::now()).map_err(|error| {
        format!("could not record the project to reopen after the update: {error}")
    })?;
    tracing::info!(
        target: "witness_lib::project",
        operation = "update_resume",
        phase = "recorded",
        resume = ?resume,
        "recorded the project to reopen after the update"
    );
    Ok(())
}

/// Forgets the project recorded by `prepare_update_restart`, after an update
/// failed to install and the app keeps running.
#[tauri::command]
pub async fn cancel_update_restart() -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.cancel_update_restart");
    update_resume::clear(&update_resume_path()?).map_err(|error| error.to_string())
}

/// Takes the project to reopen after an update restart, once it can be opened.
/// Returns `None` when there is nothing to reopen. A temporary session that does
/// not become available stays in the launcher's list of unsaved work.
#[tauri::command]
pub async fn take_update_resume() -> CommandResult<Option<UpdateResume>> {
    let _operation = logging::OperationGuard::new("command.take_update_resume");
    let path = update_resume_path()?;
    tokio::task::spawn_blocking(move || {
        let resume =
            update_resume::take(&path, std::time::SystemTime::now(), update_resume::MAX_AGE)?;
        let available = match &resume {
            UpdateResume::Temporary { working_copy_id } => {
                ProjectManager::wait_until_claimable(working_copy_id, UPDATE_RESUME_CLAIM_TIMEOUT)
            }
            UpdateResume::Project { path } => ProjectManager::is_project(path),
        };
        if !available {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "update_resume",
                phase = "unavailable",
                resume = ?resume,
                "the project open before the update could not be reopened"
            );
            return None;
        }
        Some(resume)
    })
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_recent_projects() -> CommandResult<Vec<RecentProject>> {
    let _operation = logging::OperationGuard::new("command.get_recent_projects");
    let mut projects =
        crate::settings::load_recent_projects().map_err(|error| error.to_string())?;
    projects.retain(|project| ProjectManager::is_project(&PathBuf::from(&project.path)));
    Ok(projects)
}

#[tauri::command]
pub async fn create_project(
    state: State<'_, AppState>,
    name: String,
    path: String,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.create_project");
    let info = ProjectManager::create_project(&name, &PathBuf::from(&path))
        .await
        .map_err(|error| error.to_string())?;
    activate_project(state.inner(), info, false, true).await?;
    tracing::info!(project = %path, "project created");
    Ok(())
}

#[tauri::command]
pub async fn open_project(state: State<'_, AppState>, path: String) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.open_project");
    let cancellation = CancellationToken::new();
    let info = ProjectManager::load(&PathBuf::from(&path), &cancellation)
        .await
        .map_err(|error| error.to_string())?;
    activate_project(state.inner(), info, false, false).await?;
    tracing::info!(project = %path, "project opened");
    Ok(())
}

/// Opens a new temporary session seeded with the guided tour's demo data. The
/// data is written before activation because activation loads scope into memory.
async fn open_demo_project(state: &AppState, seed: DemoSeed) -> CommandResult<PathBuf> {
    crate::demo::validate(&seed).map_err(|error| error.to_string())?;
    let info = ProjectManager::create_temporary_project()
        .await
        .map_err(|error| error.to_string())?;
    let working = info.path.clone();
    let seeded = {
        let working = working.clone();
        tokio::task::spawn_blocking(move || crate::demo::seed_working_copy(&working, &seed))
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result.map_err(|error| error.to_string()))
    };
    if let Err(error) = seeded {
        ProjectManager::discard_unfinished_working_copy(&working).await;
        return Err(error);
    }
    activate_project(state, info, true, true).await?;
    Ok(working)
}

#[tauri::command]
pub async fn create_demo_project(state: State<'_, AppState>, seed: DemoSeed) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.create_demo_project");
    let working = open_demo_project(state.inner(), seed).await?;
    tracing::info!(project = %working.display(), "demo project created");
    Ok(())
}

#[tauri::command]
pub async fn create_temporary_project(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.create_temporary_project");
    let info = ProjectManager::create_temporary_project()
        .await
        .map_err(|error| error.to_string())?;
    let path = info.path.display().to_string();
    activate_project(state.inner(), info, true, true).await?;
    tracing::info!(project = %path, "temporary project created");
    Ok(())
}

#[tauri::command]
pub async fn save_temporary_project(
    state: State<'_, AppState>,
    name: String,
    path: String,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.save_temporary_project");
    let _export_guard = state.project_export_lock.lock().await;
    let _save_guard = state.project_save_lock.lock().await;
    let project = state.project.read().await.clone();
    if !project.temporary {
        tracing::error!(
            target: "witness_lib::project",
            operation = "temporary_save",
            phase = "validate_project",
            error = "the current project is not a temporary session",
            "temporary project save rejected for a permanent project"
        );
        return Err("the current project is not a temporary session".into());
    }
    let source = match project.current_project_path {
        Some(source) => source,
        None => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "temporary_save",
                phase = "resolve_working_copy",
                error = "no temporary project is open",
                "temporary project save rejected because the working copy is missing"
            );
            return Err("no temporary project is open".into());
        }
    };
    if let Some(cancellation) = state.project_autosave_cancellation.lock().await.take() {
        cancellation.cancel();
        tracing::info!(
            target: "witness_lib::project",
            operation = "temporary_save",
            phase = "autosave_cancelled",
            working_path = %source.display(),
            "temporary project save cancelled the active autosave loop"
        );
    }
    let name = name.trim().to_string();
    let destination = PathBuf::from(path.trim());
    tracing::info!(
        target: "witness_lib::project",
        operation = "temporary_save",
        phase = "started",
        working_path = %source.display(),
        destination = %destination.display(),
        project_name = %name,
        "temporary project save started"
    );
    let result = async {
        if name.is_empty() {
            return Err("project name is required".into());
        }
        if !destination
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION))
        {
            return Err("project files must use the .wns extension".into());
        }
        if destination.is_dir() || path_is_within(&source, &destination) {
            return Err("choose a .wns file path outside the temporary session".into());
        }
        if let Some(parent) = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| error.to_string())?;
        }
        ProjectManager::rename_materialized_project(&source, &name)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(database) = state.database.lock().await.as_ref() {
            database
                .register_project(&name)
                .map_err(|error| error.to_string())?;
        }
        let saved_generation = state.project.read().await.save_generation;
        let database_guard = checkpoint_for_archive(state.inner())
            .await
            .map_err(|error| error.to_string())?;
        let source_for_task = source.clone();
        let destination_for_task = destination.clone();
        let project_name_for_task = name.clone();
        tokio::task::spawn_blocking(move || {
            crate::export::export_witness_archive(
                &source_for_task,
                &destination_for_task,
                &project_name_for_task,
            )
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        drop(database_guard);
        {
            let mut project = state.project.write().await;
            project.archive_path = Some(destination.clone());
            project.name = Some(name.clone());
            project.temporary = false;
            project.working_path_owned = true;
            crate::project::mark_saved(&mut project, &source, Some(&destination), saved_generation);
        }
        if let Err(error) = crate::settings::record_recent_project(&name, &destination) {
            tracing::warn!(%error, "failed to update recent projects");
        }
        start_autosave((*state).clone()).await;
        state.event_bus.publish(Event::Project(ProjectEvent::Saved {
            path: destination.display().to_string(),
        }));
        tracing::info!(project = %destination.display(), "temporary project saved");
        Ok(())
    }
    .await;
    match &result {
        Ok(()) => tracing::info!(
            target: "witness_lib::project",
            operation = "temporary_save",
            phase = "completed",
            working_path = %source.display(),
            destination = %destination.display(),
            "temporary project save completed"
        ),
        Err(error) => tracing::error!(
            target: "witness_lib::project",
            operation = "temporary_save",
            phase = "failed",
            working_path = %source.display(),
            destination = %destination.display(),
            error = %error,
            "temporary project save failed"
        ),
    }
    if result.is_err() {
        start_autosave((*state).clone()).await;
    }
    result
}

async fn close_project_locked(state: &AppState) -> CommandResult<()> {
    tracing::info!(
        target: "witness_lib::project",
        operation = "close",
        phase = "started",
        "project close started"
    );
    let autosave_was_active =
        if let Some(cancellation) = state.project_autosave_cancellation.lock().await.take() {
            cancellation.cancel();
            tracing::info!(
                target: "witness_lib::project",
                operation = "close",
                phase = "autosave_cancelled",
                "project autosave cancellation requested"
            );
            true
        } else {
            tracing::info!(
                target: "witness_lib::project",
                operation = "close",
                phase = "autosave_not_running",
                "project close found no active autosave loop"
            );
            false
        };
    let project = state.project.read().await.clone();
    let path = project.current_project_path.clone();
    tracing::info!(
        target: "witness_lib::project",
        operation = "close",
        phase = "state_loaded",
        working_path = ?project.current_project_path,
        archive_path = ?project.archive_path,
        temporary = project.temporary,
        working_path_owned = project.working_path_owned,
        dirty = project.dirty,
        "project close loaded current project state"
    );
    if path.is_none() && project.archive_path.is_none() && state.database.lock().await.is_none() {
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "no_project",
            "project close is a no-op because no project is open"
        );
        return Ok(());
    }
    let archive_up_to_date = !project.dirty
        && project
            .archive_path
            .as_ref()
            .is_some_and(|archive| archive.is_file());
    let exports_archive = !project.temporary && !archive_up_to_date;
    let checkpoint = if exports_archive {
        checkpoint_for_archive(state).await
    } else {
        let guard = state.database.lock().await;
        match guard.as_ref().map_or(Ok(()), Database::checkpoint) {
            Err(error @ crate::error::WitnessError::CheckpointIncomplete { .. }) => {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "close",
                    phase = "checkpoint_incomplete",
                    working_path = ?path,
                    error = %error,
                    "project close continues without a full checkpoint because it packages nothing"
                );
                Ok(guard)
            }
            result => result.map(|()| guard),
        }
    };
    let mut database_guard = match checkpoint {
        Ok(guard) => guard,
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "close",
                phase = "checkpoint",
                working_path = ?path,
                archive_path = ?project.archive_path,
                error = %error,
                "project close failed while checkpointing the database"
            );
            if autosave_was_active {
                start_autosave((*state).clone()).await;
            }
            return Err(error.to_string());
        }
    };
    if database_guard.is_some() {
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "checkpoint_completed",
            working_path = ?path,
            "project database checkpoint completed before close"
        );
    } else {
        tracing::warn!(
            target: "witness_lib::project",
            operation = "close",
            phase = "checkpoint_skipped",
            working_path = ?path,
            "project close is proceeding without an open database"
        );
    }

    if (project.temporary || project.working_path_owned) && path.is_none() {
        tracing::error!(
            target: "witness_lib::project",
            operation = "close",
            phase = "working_copy_cleanup",
            error = "working copy path is missing",
            "project close cannot safely clean up the owned working copy"
        );
        drop(database_guard);
        if autosave_was_active {
            start_autosave((*state).clone()).await;
        }
        return Err(
            "project close could not clean up the working copy because its path is missing".into(),
        );
    }

    if !project.temporary && archive_up_to_date {
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "archive_export_skipped",
            working_path = ?path,
            archive_path = ?project.archive_path,
            "project close skipped packaging because the archive is up to date"
        );
    } else if !project.temporary {
        let source = match path.as_ref() {
            Some(source) => source,
            None => {
                drop(database_guard);
                if autosave_was_active {
                    start_autosave((*state).clone()).await;
                }
                return Err(
                    "project close could not export the archive because the working path is missing"
                        .into(),
                );
            }
        };
        let destination = match project.archive_path.as_ref() {
            Some(destination) => destination,
            None => {
                drop(database_guard);
                if autosave_was_active {
                    start_autosave((*state).clone()).await;
                }
                return Err(
                    "project close could not export the archive because its destination is missing"
                        .into(),
                );
            }
        };
        let source_for_task = source.clone();
        let destination_for_task = destination.clone();
        let project_name = project
            .name
            .clone()
            .unwrap_or_else(|| "Witness Project".into());
        let export_result = match tokio::task::spawn_blocking(move || {
            crate::export::export_witness_archive(
                &source_for_task,
                &destination_for_task,
                &project_name,
            )
        })
        .await
        {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = export_result {
            tracing::error!(
                target: "witness_lib::project",
                operation = "close",
                phase = "archive_export",
                working_path = %source.display(),
                archive_path = %destination.display(),
                error = %error,
                "project close failed while exporting the persistent archive"
            );
            drop(database_guard);
            if autosave_was_active {
                start_autosave((*state).clone()).await;
            }
            return Err(error);
        }
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "archive_export_completed",
            working_path = %source.display(),
            archive_path = %destination.display(),
            "project close exported the persistent archive before cleanup"
        );
    }

    let database_was_open = database_guard.is_some();
    state.database_reader.close().await;
    *database_guard = None;
    drop(database_guard);
    tracing::info!(
        target: "witness_lib::project",
        operation = "close",
        phase = "database_released",
        working_path = ?path,
        "project database released"
    );
    if project.temporary || project.working_path_owned {
        let path = path.as_ref().expect("owned project path validated above");
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "working_copy_cleanup_started",
            working_path = %path.display(),
            "project close started working-copy cleanup"
        );
        if let Err(error) = ProjectManager::delete_materialized_project(path).await {
            tracing::error!(
                target: "witness_lib::project",
                operation = "close",
                phase = "working_copy_cleanup",
                working_path = %path.display(),
                error = %error,
                "project close could not remove the materialized working copy"
            );
            let cleanup_message = error.to_string();
            if let Some(restore_error) =
                restore_database_after_cleanup_failure(state, path, database_was_open, "close")
                    .await
            {
                if autosave_was_active {
                    start_autosave((*state).clone()).await;
                }
                return Err(format!(
                    "{cleanup_message}; unable to restore the project database: {restore_error}"
                ));
            }
            if autosave_was_active {
                start_autosave((*state).clone()).await;
            }
            return Err(cleanup_message);
        }
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "working_copy_removed",
            working_path = %path.display(),
            "project close removed the materialized working copy"
        );
        state.temporary_project_cleanup.take();
    } else {
        tracing::info!(
            target: "witness_lib::project",
            operation = "close",
            phase = "working_copy_cleanup_skipped",
            working_path = ?path,
            "project close found no owned working copy to remove"
        );
    }
    state.scope.replace(Default::default()).await;
    *state.project.write().await = crate::state::ProjectState::default();
    state
        .event_bus
        .publish(Event::Project(ProjectEvent::Closed));
    tracing::info!(
        target: "witness_lib::project",
        operation = "close",
        phase = "completed",
        working_path = ?path,
        archive_path = ?project.archive_path,
        "project close completed"
    );
    Ok(())
}

#[tauri::command]
pub async fn close_project(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.close_project");
    if let Some(cancellation) = state.project_autosave_cancellation.lock().await.as_ref() {
        cancellation.cancel();
    }
    let _export_guard = state.project_export_lock.lock().await;
    let _save_guard = state.project_save_lock.lock().await;
    let result = close_project_locked(state.inner()).await;
    if result.is_ok() {
        state.project_generation.fetch_add(1, Ordering::AcqRel);
    }
    result
}

#[tauri::command]
pub async fn delete_project(state: State<'_, AppState>, path: String) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.delete_project");
    let path = PathBuf::from(path);
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION))
    {
        return Err("project deletion requires an .wns project file".into());
    }
    let _export_guard = state.project_export_lock.lock().await;
    let _save_guard = state.project_save_lock.lock().await;
    let current = state.project.read().await.clone();
    let is_current = current.archive_path.as_ref() == Some(&path);
    if is_current {
        let autosave_was_active =
            if let Some(cancellation) = state.project_autosave_cancellation.lock().await.take() {
                cancellation.cancel();
                true
            } else {
                false
            };
        let working_path = current
            .working_path_owned
            .then(|| current.current_project_path.clone())
            .flatten()
            .filter(|working| working != &path);
        let database_was_open;
        {
            let mut database = match checkpoint_for_archive(state.inner()).await {
                Ok(database) => database,
                Err(error) => {
                    if autosave_was_active {
                        start_autosave((*state).clone()).await;
                    }
                    return Err(error.to_string());
                }
            };
            database_was_open = database.is_some();
            state.database_reader.close().await;
            *database = None;
        }
        let delete_result = ProjectManager::delete_project(&path).await;
        if let Err(error) = delete_result {
            let delete_message = error.to_string();
            if let Some(working_path) = working_path.as_ref() {
                if let Some(restore_error) = restore_database_after_cleanup_failure(
                    state.inner(),
                    working_path,
                    database_was_open,
                    "delete",
                )
                .await
                {
                    if autosave_was_active {
                        start_autosave((*state).clone()).await;
                    }
                    return Err(format!(
                        "{delete_message}; unable to restore the project database: {restore_error}"
                    ));
                }
            }
            if autosave_was_active {
                start_autosave((*state).clone()).await;
            }
            return Err(delete_message);
        }
        if let Some(working_path) = working_path.as_ref() {
            if let Err(error) = ProjectManager::delete_materialized_project(working_path).await {
                tracing::error!(
                    target: "witness_lib::project",
                    operation = "delete",
                    phase = "working_copy_cleanup",
                    working_path = %working_path.display(),
                    error = %error,
                    "project deletion could not remove the materialized working copy"
                );
                let cleanup_message = error.to_string();
                if let Some(restore_error) = restore_database_after_cleanup_failure(
                    state.inner(),
                    working_path,
                    database_was_open,
                    "delete",
                )
                .await
                {
                    if autosave_was_active {
                        start_autosave((*state).clone()).await;
                    }
                    return Err(format!(
                        "{cleanup_message}; unable to restore the project database: {restore_error}"
                    ));
                }
                if autosave_was_active {
                    start_autosave((*state).clone()).await;
                }
                return Err(cleanup_message);
            }
        }
        state.temporary_project_cleanup.take();
        state.scope.replace(Default::default()).await;
        *state.project.write().await = crate::state::ProjectState::default();
        state.project_generation.fetch_add(1, Ordering::AcqRel);
    } else {
        ProjectManager::delete_project(&path)
            .await
            .map_err(|error| error.to_string())?;
    }
    state
        .event_bus
        .publish(Event::Project(ProjectEvent::Deleted {
            path: path.display().to_string(),
        }));
    Ok(())
}

async fn run_history_query(
    state: State<'_, AppState>,
    filter: HistoryFilter,
    offset: usize,
    limit: usize,
    channel: Option<String>,
) -> CommandResult<HistoryPage> {
    let cancellation = CancellationToken::new();
    if let Some(previous) = state.history_query_cancellation.lock().await.insert(
        channel.unwrap_or_else(|| "history".into()),
        cancellation.clone(),
    ) {
        previous.cancel();
    }
    if cancellation.is_cancelled() {
        return Err("history query cancelled".into());
    }
    let project_path = state
        .project
        .read()
        .await
        .current_project_path
        .clone()
        .ok_or_else(|| "open or create a project to view history".to_string())?;
    let response = state
        .task_queue
        .enqueue(
            Task::QueryHistory {
                project_path,
                filter,
                offset,
                limit,
            },
            cancellation.clone(),
        )
        .await
        .map_err(|error| error.to_string())?
        .await
        .map_err(|_| "history worker stopped".to_string())?
        .map_err(|error| error.to_string())?;
    if cancellation.is_cancelled() {
        Err("history query cancelled".into())
    } else {
        match response {
            TaskResult::HistoryPage(page) => Ok(page),
            _ => Err("history worker returned an unexpected result".into()),
        }
    }
}

async fn read_history_database<T, F>(state: State<'_, AppState>, job: F) -> CommandResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Database) -> crate::error::Result<T> + Send + 'static,
{
    let project_path = state
        .project
        .read()
        .await
        .current_project_path
        .clone()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?;
    tokio::task::spawn_blocking(move || {
        let database = Database::open_read(project_path).map_err(|error| error.to_string())?;
        job(&database).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn query_history(
    state: State<'_, AppState>,
    filter: Option<HistoryFilter>,
    offset: usize,
    limit: usize,
    channel: Option<String>,
) -> CommandResult<Vec<HistoryEntry>> {
    let _operation = logging::OperationGuard::new("command.query_history");
    Ok(
        run_history_query(state, filter.unwrap_or_default(), offset, limit, channel)
            .await?
            .entries,
    )
}

#[tauri::command]
pub async fn query_history_page(
    state: State<'_, AppState>,
    filter: Option<HistoryFilter>,
    offset: usize,
    limit: usize,
    channel: Option<String>,
) -> CommandResult<HistoryPage> {
    let _operation = logging::OperationGuard::new("command.query_history_page");
    run_history_query(state, filter.unwrap_or_default(), offset, limit, channel).await
}

#[tauri::command]
pub async fn summarize_history(
    state: State<'_, AppState>,
    filter: Option<HistoryFilter>,
) -> CommandResult<HistorySummary> {
    let _operation = logging::OperationGuard::new("command.summarize_history");
    read_database(state.inner(), move |database| {
        database.summarize_history(&filter.unwrap_or_default())
    })
    .await
}

#[tauri::command]
pub async fn list_history_endpoints(
    state: State<'_, AppState>,
    filter: Option<HistoryFilter>,
    limit: Option<usize>,
) -> CommandResult<HistoryEndpointPage> {
    let _operation = logging::OperationGuard::new("command.list_history_endpoints");
    let limit = limit.unwrap_or(100);
    read_database(state.inner(), move |database| {
        database.list_history_endpoints(&filter.unwrap_or_default(), limit)
    })
    .await
}

#[tauri::command]
pub async fn history_neighbors(
    state: State<'_, AppState>,
    id: String,
    before: Option<usize>,
    after: Option<usize>,
    same_host: Option<bool>,
) -> CommandResult<Option<HistoryNeighbors>> {
    let _operation = logging::OperationGuard::new("command.history_neighbors");
    read_database(state.inner(), move |database| {
        database.history_neighbors(
            &id,
            before.unwrap_or(5),
            after.unwrap_or(5),
            same_host.unwrap_or(false),
        )
    })
    .await
}

#[tauri::command]
pub async fn delete_history_entries(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> CommandResult<HistoryDeleteResult> {
    let _operation = logging::OperationGuard::new("command.delete_history_entries");
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .delete_exchanges(&ids)
        .map_err(|error| error.to_string())?;
    if let Some(id) = deleted.deleted.first().cloned() {
        mark_dirty(state.inner()).await;
        state
            .event_bus
            .publish(Event::History(crate::event_bus::HistoryEvent::Deleted {
                id,
            }));
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn tool_export_history(
    state: State<'_, AppState>,
    filter: Option<HistoryFilter>,
    ids: Vec<String>,
    export_format: String,
    path: String,
    limit: Option<usize>,
) -> CommandResult<HistoryExportResult> {
    let _operation = logging::OperationGuard::new("command.tool_export_history");
    let roots = tool_roots(state.inner()).await;
    let destination = tokio::task::spawn_blocking(move || roots.new_path(&path))
        .await
        .map_err(|error| error.to_string())??;
    let limit = limit.unwrap_or(200);
    read_history_database(state, move |database| {
        database.export_history(
            &filter.unwrap_or_default(),
            &ids,
            &export_format,
            &destination,
            limit,
        )
    })
    .await
}

#[tauri::command]
pub async fn get_history_detail(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Option<HistoryDetail>> {
    let _operation = logging::OperationGuard::new("command.get_history_detail");
    read_database(state.inner(), move |database| database.get_detail(&id)).await
}

#[tauri::command]
pub async fn delete_history_entry(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_history_entry");
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .delete_exchange(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
        state
            .event_bus
            .publish(Event::History(crate::event_bus::HistoryEvent::Deleted {
                id,
            }));
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn clear_history(state: State<'_, AppState>) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.clear_history");
    let _save_guard = state.project_save_lock.lock().await;
    state
        .database
        .lock()
        .await
        .as_mut()
        .ok_or_else(|| NO_PROJECT_MSG.to_string())?
        .clear_history()
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    state
        .event_bus
        .publish(Event::History(crate::event_bus::HistoryEvent::Cleared));
    Ok(())
}

#[tauri::command]
pub async fn list_slices(state: State<'_, AppState>) -> CommandResult<Vec<SliceRecord>> {
    let _operation = logging::OperationGuard::new("command.list_slices");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .list_slices()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn create_slice(
    state: State<'_, AppState>,
    name: String,
    clauses: Vec<SliceClause>,
) -> CommandResult<SliceRecord> {
    let _operation = logging::OperationGuard::new("command.create_slice");
    let _save_guard = state.project_save_lock.lock().await;
    let slice = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_slice(&name, clauses)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(slice)
}

#[tauri::command]
pub async fn set_slice_paused(
    state: State<'_, AppState>,
    id: String,
    paused: bool,
) -> CommandResult<SliceRecord> {
    let _operation = logging::OperationGuard::new("command.set_slice_paused");
    let _save_guard = state.project_save_lock.lock().await;
    let slice = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .set_slice_paused(&id, paused)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(slice)
}

#[tauri::command]
pub async fn rename_slice(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> CommandResult<SliceRecord> {
    let _operation = logging::OperationGuard::new("command.rename_slice");
    let _save_guard = state.project_save_lock.lock().await;
    let slice = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .rename_slice(&id, &name)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(slice)
}

#[tauri::command]
pub async fn duplicate_slice(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> CommandResult<SliceRecord> {
    let _operation = logging::OperationGuard::new("command.duplicate_slice");
    let _save_guard = state.project_save_lock.lock().await;
    let slice = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .duplicate_slice(&id, &name)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(slice)
}

#[tauri::command]
pub async fn delete_slice(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_slice");
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_slice(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn list_forge_chats(state: State<'_, AppState>) -> CommandResult<Vec<ForgeChatSummary>> {
    let _operation = logging::OperationGuard::new("command.list_forge_chats");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .list_forge_chats()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn load_forge_chat(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Option<ForgeChatRecord>> {
    let _operation = logging::OperationGuard::new("command.load_forge_chat");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .forge_chat(&id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn save_forge_chat(
    state: State<'_, AppState>,
    chat: ForgeChatInput,
) -> CommandResult<ForgeChatSummary> {
    let _operation = logging::OperationGuard::new("command.save_forge_chat");
    let _save_guard = state.project_save_lock.lock().await;
    let summary = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .save_forge_chat(&chat)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(summary)
}

#[tauri::command]
pub async fn delete_forge_chat(state: State<'_, AppState>, id: String) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_forge_chat");
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_forge_chat(&id)
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn import_forge_chats(
    state: State<'_, AppState>,
    chats: Vec<ForgeChatInput>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.import_forge_chats");
    let _save_guard = state.project_save_lock.lock().await;
    let added = require_db(state.inner())
        .await?
        .as_mut()
        .expect(NO_PROJECT_MSG)
        .import_forge_chats(&chats)
        .map_err(|error| error.to_string())?;
    if added > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(added)
}

#[tauri::command]
pub async fn list_artifacts(state: State<'_, AppState>) -> CommandResult<ArtifactLibrary> {
    let _operation = logging::OperationGuard::new("command.list_artifacts");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .list_artifacts()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn read_artifact(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.read_artifact");
    require_reader(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .read_artifact(&id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn create_artifact(
    state: State<'_, AppState>,
    name: String,
    folder_id: Option<String>,
    tags: Vec<String>,
    body: String,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.create_artifact");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_artifact(
            &name,
            folder_id.as_deref(),
            &tags,
            &body,
            &actor,
            lock_chat_id.as_deref(),
        )
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn replace_artifact_body(
    state: State<'_, AppState>,
    id: String,
    body: String,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.replace_artifact_body");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .replace_artifact_body(&id, &body, &actor, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn patch_artifact_body(
    state: State<'_, AppState>,
    id: String,
    find: String,
    replace: String,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.patch_artifact_body");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .patch_artifact_body(&id, &find, &replace, &actor, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn rename_artifact(
    state: State<'_, AppState>,
    id: String,
    name: String,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.rename_artifact");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .rename_artifact(&id, &name, &actor, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn move_artifact(
    state: State<'_, AppState>,
    id: String,
    folder_id: Option<String>,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.move_artifact");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .move_artifact(&id, folder_id.as_deref(), &actor, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn set_artifact_tags(
    state: State<'_, AppState>,
    id: String,
    tags: Vec<String>,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.set_artifact_tags");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .set_artifact_tags(&id, &tags, &actor, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn duplicate_artifact(
    state: State<'_, AppState>,
    id: String,
    name: Option<String>,
    actor: ArtifactActor,
    lock_chat_id: Option<String>,
) -> CommandResult<ArtifactDocument> {
    let _operation = logging::OperationGuard::new("command.duplicate_artifact");
    let _save_guard = state.project_save_lock.lock().await;
    let document = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .duplicate_artifact(&id, name.as_deref(), &actor, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(document)
}

#[tauri::command]
pub async fn delete_artifact(
    state: State<'_, AppState>,
    id: String,
    lock_chat_id: Option<String>,
) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.delete_artifact");
    let _save_guard = state.project_save_lock.lock().await;
    let deleted = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_artifact(&id, lock_chat_id.as_deref())
        .map_err(|error| error.to_string())?;
    if deleted {
        mark_dirty(state.inner()).await;
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn create_artifact_folder(
    state: State<'_, AppState>,
    name: String,
    parent_id: Option<String>,
    actor: ArtifactActor,
) -> CommandResult<ArtifactFolderRecord> {
    let _operation = logging::OperationGuard::new("command.create_artifact_folder");
    let _save_guard = state.project_save_lock.lock().await;
    let folder = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_artifact_folder(&name, parent_id.as_deref(), &actor)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(folder)
}

#[tauri::command]
pub async fn rename_artifact_folder(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> CommandResult<ArtifactFolderRecord> {
    let _operation = logging::OperationGuard::new("command.rename_artifact_folder");
    let _save_guard = state.project_save_lock.lock().await;
    let folder = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .rename_artifact_folder(&id, &name)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(folder)
}

#[tauri::command]
pub async fn move_artifact_folder(
    state: State<'_, AppState>,
    id: String,
    parent_id: Option<String>,
) -> CommandResult<ArtifactFolderRecord> {
    let _operation = logging::OperationGuard::new("command.move_artifact_folder");
    let _save_guard = state.project_save_lock.lock().await;
    let folder = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .move_artifact_folder(&id, parent_id.as_deref())
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(folder)
}

#[tauri::command]
pub async fn delete_artifact_folder(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Vec<String>> {
    let _operation = logging::OperationGuard::new("command.delete_artifact_folder");
    let _save_guard = state.project_save_lock.lock().await;
    let removed = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .delete_artifact_folder(&id)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(removed)
}

#[tauri::command]
pub async fn release_artifact_locks(
    state: State<'_, AppState>,
    chat_id: String,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.release_artifact_locks");
    if let Some(database) = require_db(state.inner()).await?.as_ref() {
        database.release_artifact_locks(&chat_id);
    }
    Ok(())
}

#[tauri::command]
pub async fn create_fuzz_scan(
    state: State<'_, AppState>,
    id: String,
    source_tab_id: i64,
    name: String,
    started_at: String,
) -> CommandResult<FuzzScanRecord> {
    let _operation = logging::OperationGuard::new("command.create_fuzz_scan");
    let _save_guard = state.project_save_lock.lock().await;
    let record = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .create_fuzz_scan(&id, source_tab_id, &name, &started_at)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(record)
}

#[tauri::command]
pub async fn complete_fuzz_scan(
    state: State<'_, AppState>,
    id: String,
    completed_at: String,
) -> CommandResult<FuzzScanRecord> {
    let _operation = logging::OperationGuard::new("command.complete_fuzz_scan");
    let _save_guard = state.project_save_lock.lock().await;
    let record = require_db(state.inner())
        .await?
        .as_ref()
        .expect(NO_PROJECT_MSG)
        .complete_fuzz_scan(&id, &completed_at)
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(record)
}

async fn with_fuzz_results<T, F>(state: &AppState, write: bool, operation: F) -> CommandResult<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Database) -> crate::error::Result<T> + Send + 'static,
{
    let value = run_fuzz_results(state, write, operation).await?;
    if write {
        mark_dirty(state).await;
    }
    Ok(value)
}

async fn run_fuzz_results<T, F>(state: &AppState, write: bool, operation: F) -> CommandResult<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Database) -> crate::error::Result<T> + Send + 'static,
{
    let _save_guard = if write {
        Some(state.project_save_lock.lock().await)
    } else {
        None
    };
    let reader = if write {
        None
    } else {
        Some(require_reader(state).await?)
    };
    let database = state.database.clone();
    let value = tokio::task::spawn_blocking(move || {
        let mut guard = match reader {
            Some(reader) => reader,
            None => database.blocking_lock_owned(),
        };
        let db = guard.as_mut().ok_or_else(|| NO_PROJECT_MSG.to_string())?;
        operation(db).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(value)
}

#[tauri::command]
pub async fn append_fuzz_results(
    state: State<'_, AppState>,
    scan_id: String,
    results: Vec<FuzzResultInput>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.append_fuzz_results");
    with_fuzz_results(state.inner(), true, move |db| {
        db.append_fuzz_results(&scan_id, &results)
    })
    .await
}

#[tauri::command]
pub async fn list_fuzz_results(
    state: State<'_, AppState>,
    scan_id: String,
) -> CommandResult<Vec<FuzzResultRow>> {
    let _operation = logging::OperationGuard::new("command.list_fuzz_results");
    with_fuzz_results(state.inner(), false, move |db| {
        db.list_fuzz_results(&scan_id)
    })
    .await
}

#[tauri::command]
pub async fn count_fuzz_results(
    state: State<'_, AppState>,
    scan_ids: Vec<String>,
) -> CommandResult<std::collections::HashMap<String, i64>> {
    let _operation = logging::OperationGuard::new("command.count_fuzz_results");
    with_fuzz_results(state.inner(), false, move |db| {
        db.count_fuzz_results(&scan_ids)
    })
    .await
}

#[tauri::command]
pub async fn get_fuzz_result_bodies(
    state: State<'_, AppState>,
    scan_id: String,
    ids: Vec<String>,
) -> CommandResult<Vec<FuzzResultBodies>> {
    let _operation = logging::OperationGuard::new("command.get_fuzz_result_bodies");
    with_fuzz_results(state.inner(), false, move |db| {
        db.fuzz_result_bodies(&scan_id, &ids)
    })
    .await
}

#[tauri::command]
pub async fn delete_fuzz_results(
    state: State<'_, AppState>,
    scan_id: String,
    ids: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.delete_fuzz_results");
    with_fuzz_results(state.inner(), true, move |db| {
        db.delete_fuzz_results(&scan_id, &ids)
    })
    .await
}

#[tauri::command]
pub async fn delete_fuzz_scans(
    state: State<'_, AppState>,
    scan_ids: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.delete_fuzz_scans");
    with_fuzz_results(state.inner(), true, move |db| {
        db.delete_fuzz_scans(&scan_ids)
    })
    .await
}

#[tauri::command]
pub async fn retain_fuzz_scans(
    state: State<'_, AppState>,
    scan_ids: Vec<String>,
) -> CommandResult<usize> {
    let _operation = logging::OperationGuard::new("command.retain_fuzz_scans");
    let removed = run_fuzz_results(state.inner(), true, move |db| {
        db.retain_fuzz_scans(&scan_ids)
    })
    .await?;
    if removed > 0 {
        mark_dirty(state.inner()).await;
    }
    Ok(removed)
}

#[tauri::command]
pub async fn resolve_interception(
    state: State<'_, AppState>,
    id: String,
    action: String,
    raw: Option<crate::http::base64_bytes::Base64Bytes>,
) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.resolve_interception");
    let resolution = match action.as_str() {
        "forward" => InterceptionResolution::Forward,
        "drop" => InterceptionResolution::Drop,
        "modify" => InterceptionResolution::Modify(
            raw.ok_or_else(|| "modified interception requires raw HTTP bytes".to_string())?
                .0,
        ),
        _ => return Err(format!("unknown interception action: {action}")),
    };
    Ok(state.interceptions.resolve(&id, resolution).await)
}

#[tauri::command]
pub async fn get_scope(state: State<'_, AppState>) -> CommandResult<ScopeSnapshot> {
    let _operation = logging::OperationGuard::new("command.get_scope");
    Ok(state.scope.snapshot().await)
}

#[tauri::command]
pub async fn add_scope_entry(
    state: State<'_, AppState>,
    pattern: String,
    is_regex: bool,
    include_subdomains: bool,
    is_in_scope: bool,
) -> CommandResult<ScopeEntry> {
    let _operation = logging::OperationGuard::new("command.add_scope_entry");
    let _save_guard = state.project_save_lock.lock().await;
    validate_scope(&pattern, is_regex).map_err(|error| error.to_string())?;
    let entry = state
        .database
        .lock()
        .await
        .as_ref()
        .ok_or_else(|| "open a project before changing scope".to_string())?
        .add_scope(&pattern, is_regex, include_subdomains, is_in_scope)
        .map_err(|error| error.to_string())?;
    state
        .scope
        .add(entry.clone(), &state.event_bus)
        .await
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(entry)
}

#[tauri::command]
pub async fn remove_scope_entry(state: State<'_, AppState>, id: i64) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.remove_scope_entry");
    let _save_guard = state.project_save_lock.lock().await;
    let removed = state
        .database
        .lock()
        .await
        .as_ref()
        .ok_or_else(|| "open a project before changing scope".to_string())?
        .remove_scope(id)
        .map_err(|error| error.to_string())?;
    if removed {
        state.scope.remove(id, &state.event_bus).await;
        mark_dirty(state.inner()).await;
        tracing::info!(scope_id = id, "scope entry removed");
    }
    Ok(removed)
}

#[tauri::command]
pub async fn update_scope_entry(
    state: State<'_, AppState>,
    id: i64,
    pattern: String,
    is_regex: bool,
    include_subdomains: bool,
    is_in_scope: bool,
) -> CommandResult<ScopeEntry> {
    let _operation = logging::OperationGuard::new("command.update_scope_entry");
    let _save_guard = state.project_save_lock.lock().await;
    let pattern = pattern.trim().to_string();
    validate_scope(&pattern, is_regex).map_err(|error| error.to_string())?;
    let entry = state
        .database
        .lock()
        .await
        .as_ref()
        .ok_or_else(|| "open a project before changing scope".to_string())?
        .update_scope(id, &pattern, is_regex, include_subdomains, is_in_scope)
        .map_err(|error| error.to_string())?;
    state
        .scope
        .update(entry.clone(), &state.event_bus)
        .await
        .map_err(|error| error.to_string())?;
    mark_dirty(state.inner()).await;
    Ok(entry)
}

#[tauri::command]
pub async fn import_scope_entries(
    state: State<'_, AppState>,
    entries: Vec<String>,
) -> CommandResult<ScopeSnapshot> {
    let _operation = logging::OperationGuard::new("command.import_scope_entries");
    let _save_guard = state.project_save_lock.lock().await;
    let mut changed = false;
    for pattern in entries
        .into_iter()
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
    {
        validate_scope(&pattern, false).map_err(|error| error.to_string())?;
        let entry = state
            .database
            .lock()
            .await
            .as_ref()
            .ok_or_else(|| "open a project before changing scope".to_string())?
            .add_scope(&pattern, false, true, true)
            .map_err(|error| error.to_string())?;
        let snapshot = state.scope.snapshot().await;
        if !snapshot
            .entries
            .iter()
            .any(|existing| existing.id == entry.id)
        {
            state
                .scope
                .add(entry, &state.event_bus)
                .await
                .map_err(|error| error.to_string())?;
            changed = true;
        }
    }
    if changed {
        mark_dirty(state.inner()).await;
    }
    Ok(state.scope.snapshot().await)
}

#[tauri::command]
pub async fn send_repeater_request(
    state: State<'_, AppState>,
    request_id: String,
    raw: crate::http::base64_bytes::Base64Bytes,
    tls: bool,
    injection: Option<IdentityInjectionDescriptor>,
) -> CommandResult<RepeaterResponse> {
    let _operation = logging::OperationGuard::new("command.send_repeater_request");
    let raw = raw.0;
    if raw.len() > crate::http::MAX_MESSAGE_SIZE {
        return Err("repeater request exceeds 100 MiB".into());
    }
    let cancellation = CancellationToken::new();
    let operation_id = Uuid::new_v4().to_string();
    if let Some(previous) = state.repeater_cancellations.lock().await.insert(
        request_id.clone(),
        crate::state::RepeaterCancellation {
            operation_id: operation_id.clone(),
            token: cancellation.clone(),
        },
    ) {
        previous.token.cancel();
    }
    let upstream_proxy = state.upstream_proxy().await;
    let upstream_timeout = state.upstream_timeout().await;
    let compression_mode = state.settings.read().await.compression_mode.clone();
    let tls_config = state.upstream_tls_config.read().await.clone();
    let result = match state
        .task_queue
        .enqueue(
            Task::SendRepeater {
                request_id: request_id.clone(),
                raw,
                tls,
                injection,
                upstream_proxy,
                compression_mode,
                timeout: upstream_timeout,
                tls_config,
            },
            cancellation,
        )
        .await
    {
        Ok(response) => match response.await {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(_) => Err("repeater worker stopped".to_string()),
        },
        Err(error) => Err(error.to_string()),
    };
    let mut cancellations = state.repeater_cancellations.lock().await;
    if cancellations
        .get(&request_id)
        .is_some_and(|entry| entry.operation_id == operation_id)
    {
        cancellations.remove(&request_id);
    }
    drop(cancellations);
    match result? {
        TaskResult::RepeaterResponse(response) => Ok(response),
        _ => Err("repeater worker returned an unexpected result".into()),
    }
}

#[tauri::command]
pub async fn cancel_repeater_request(
    state: State<'_, AppState>,
    request_id: String,
) -> CommandResult<bool> {
    let _operation = logging::OperationGuard::new("command.cancel_repeater_request");
    let cancellation = state
        .repeater_cancellations
        .lock()
        .await
        .remove(&request_id);
    if let Some(cancellation) = cancellation {
        cancellation.token.cancel();
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn export_ca_certificate(
    state: State<'_, AppState>,
    destination: String,
) -> CommandResult<()> {
    let _operation = logging::OperationGuard::new("command.export_ca_certificate");
    let configured = state.certificate_authority.read().await.clone();
    let directory = state.settings.read().await.certificate_directory.clone();
    configured
        .map(Ok)
        .unwrap_or_else(|| CertificateAuthority::load_or_create(directory))
        .and_then(|authority| authority.export_certificate(&PathBuf::from(destination)))
        .map_err(|error| error.to_string())
}

pub fn forward_events_to_ui(state: AppState, app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut receiver = state.event_bus.subscribe(None);
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    if matches!(&event, Event::Forward(_)) {
                        continue;
                    }
                    if let Err(error) = app.emit("witness-event", &event) {
                        if !matches!(event, Event::Log(_)) {
                            tracing::warn!(%error, "failed to emit event to UI");
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let republished = state
                        .interceptions
                        .republish_pending(&state.event_bus)
                        .await;
                    tracing::warn!(
                        skipped,
                        republished,
                        "UI event relay lagged; pending interceptions republished"
                    );
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use crate::{
        event_bus::EventCategory, project::DEMO_MARKER, proxy::match_replace::MAX_REGEX_LEN,
    };

    /// Opens a new temporary session as the current project and returns its working copy.
    async fn open_temporary_project(state: &AppState) -> PathBuf {
        let info = ProjectManager::create_temporary_project()
            .await
            .expect("create temporary session");
        let working = info.path.clone();
        activate_project(state, info, true, true)
            .await
            .expect("activate temporary session");
        working
    }

    /// Creates a project saved at `root/assessment.wns` and opens it.
    async fn open_saved_project(root: &Path) -> (AppState, PathBuf) {
        let archive = root.join("assessment.wns");
        let info = ProjectManager::create_project("Assessment", &archive)
            .await
            .expect("create saved project");
        let state = AppState::new();
        // Activated as temporary so the test does not add it to the user's recent projects.
        activate_project(&state, info, true, false)
            .await
            .expect("activate saved project");
        state.project.write().await.temporary = false;
        (state, archive)
    }

    async fn add_folder(state: &AppState, name: &str) {
        require_db(state)
            .await
            .expect("a project is open")
            .as_ref()
            .expect("database is open")
            .create_organizer_folder(name, None)
            .expect("create organizer folder");
        mark_dirty(state).await;
    }

    async fn archived_folder_names(archive: &Path) -> Vec<String> {
        let opened = ProjectManager::load(archive, &CancellationToken::new())
            .await
            .expect("open saved archive");
        let names = Database::open(&opened.path)
            .expect("open archived database")
            .organizer_summary()
            .expect("read archived organizer")
            .folders
            .into_iter()
            .map(|folder| folder.name)
            .collect();
        ProjectManager::delete_materialized_project(&opened.path)
            .await
            .expect("remove the reopened archive");
        names
    }

    async fn close(state: &AppState) {
        close_project_locked(state).await.expect("close project");
    }

    mod settings_patch {
        use super::*;

        fn patch(json: serde_json::Value) -> SettingsPatch {
            serde_json::from_value(json).expect("valid settings patch")
        }

        #[test]
        fn changes_only_the_fields_present_in_the_patch() {
            let mut settings = SettingsState::default();

            patch(serde_json::json!({ "theme": "light" })).apply(&mut settings);

            assert_eq!(settings.theme, "light");
            assert_eq!(settings.font_size, SettingsState::default().font_size);
        }

        #[test]
        fn ignores_credential_fields_the_interface_cannot_set() {
            let mut settings = SettingsState::default();

            patch(serde_json::json!({
                "mcpToken": "wns-injected-token",
                "aiApiKeyConfigured": true,
                "aiApiKeyOrigin": "https://other.example.com"
            }))
            .apply(&mut settings);

            assert_eq!(settings.mcp_token, "");
            assert!(!settings.ai_api_key_configured);
            assert_eq!(settings.ai_api_key_origin, "");
        }

        #[test]
        fn an_empty_rule_list_clears_the_existing_rules() {
            let mut settings = SettingsState {
                match_replace_rules: vec![MatchReplaceRule {
                    id: "strip-user-agent".into(),
                    match_str: "User-Agent".into(),
                    ..MatchReplaceRule::default()
                }],
                ..SettingsState::default()
            };

            patch(serde_json::json!({ "matchReplaceRules": [] })).apply(&mut settings);

            assert!(settings.match_replace_rules.is_empty());
        }
    }

    mod validate_interception_rules {
        use super::*;

        fn rule(match_type: &str, relationship: &str, condition: &str) -> InterceptionRule {
            InterceptionRule {
                id: "rule-1".into(),
                enabled: true,
                operator: "and".into(),
                match_type: match_type.into(),
                relationship: relationship.into(),
                condition: condition.into(),
            }
        }

        #[test]
        fn accepts_well_formed_rules() {
            let rules = [
                rule("domain", "contains", "example.com"),
                rule("url", "matches", r"^https://api\.example\.com/v\d+/"),
                rule("httpMethod", "doesNotMatch", "^(GET|HEAD)$"),
                rule("inScope", "isInScope", ""),
            ];

            assert_eq!(validate_interception_rules(&rules, "request"), Ok(()));
        }

        #[test]
        fn rejects_malformed_rules() {
            let cases = [
                (
                    "blank id",
                    InterceptionRule {
                        id: " ".into(),
                        ..rule("domain", "contains", "example.com")
                    },
                ),
                (
                    "id longer than 128 characters",
                    InterceptionRule {
                        id: "r".repeat(129),
                        ..rule("domain", "contains", "example.com")
                    },
                ),
                (
                    "unknown operator",
                    InterceptionRule {
                        operator: "xor".into(),
                        ..rule("domain", "contains", "example.com")
                    },
                ),
                (
                    "unknown match type",
                    rule("hostname", "contains", "example.com"),
                ),
                (
                    "scope rule with a text relationship",
                    rule("inScope", "contains", "example.com"),
                ),
                (
                    "text rule with a scope relationship",
                    rule("domain", "isInScope", "example.com"),
                ),
                ("empty condition", rule("domain", "contains", " ")),
                (
                    "condition longer than 512 characters",
                    rule("body", "contains", &"a".repeat(513)),
                ),
                (
                    "invalid regular expression",
                    rule("url", "matches", "(unclosed"),
                ),
            ];

            for (name, rule) in cases {
                assert!(
                    validate_interception_rules(&[rule], "request").is_err(),
                    "{name}"
                );
            }
        }

        #[test]
        fn accepts_a_condition_of_exactly_512_characters() {
            let rules = [rule("body", "contains", &"a".repeat(512))];

            assert_eq!(validate_interception_rules(&rules, "request"), Ok(()));
        }

        #[test]
        fn compiles_the_condition_only_for_regular_expression_relationships() {
            let rules = [rule("url", "contains", "(unclosed")];

            assert_eq!(validate_interception_rules(&rules, "request"), Ok(()));
        }

        #[test]
        fn limits_a_list_to_100_rules() {
            let at_limit = vec![rule("domain", "contains", "example.com"); 100];
            let past_limit = vec![rule("domain", "contains", "example.com"); 101];

            assert_eq!(validate_interception_rules(&at_limit, "request"), Ok(()));
            assert!(validate_interception_rules(&past_limit, "request").is_err());
        }
    }

    mod validate_match_replace_rules {
        use super::*;

        fn rule(rule_type: &str, match_str: &str, replace: &str) -> MatchReplaceRule {
            MatchReplaceRule {
                id: "rule-1".into(),
                enabled: true,
                location: String::new(),
                rule_type: rule_type.into(),
                match_str: match_str.into(),
                replace: replace.into(),
                is_regex: false,
            }
        }

        fn regex_rule(pattern: &str) -> MatchReplaceRule {
            MatchReplaceRule {
                is_regex: true,
                ..rule("requestHeader", pattern, "")
            }
        }

        #[test]
        fn accepts_well_formed_rules() {
            let rules = [
                rule(
                    "requestHeader",
                    "User-Agent: curl/8.0",
                    "User-Agent: witness",
                ),
                regex_rule(r"^Cookie: session=\w+$"),
                rule("responseBody", "\"admin\":false", "\"admin\":true"),
            ];

            assert_eq!(validate_match_replace_rules(&rules), Ok(()));
        }

        #[test]
        fn accepts_a_legacy_rule_that_names_only_a_location() {
            let legacy = MatchReplaceRule {
                location: "response".into(),
                ..rule("", "\"admin\":false", "\"admin\":true")
            };

            assert_eq!(validate_match_replace_rules(&[legacy]), Ok(()));
        }

        #[test]
        fn rejects_malformed_rules() {
            let cases = [
                (
                    "blank id",
                    MatchReplaceRule {
                        id: " ".into(),
                        ..rule("requestHeader", "Accept", "")
                    },
                ),
                ("unknown type", rule("requestCookie", "session", "")),
                ("empty match", rule("requestHeader", "", "Accept: */*")),
                (
                    "match longer than 2048 characters",
                    rule("requestBody", &"a".repeat(2049), ""),
                ),
                (
                    "replacement longer than 4096 characters",
                    rule("requestBody", "token", &"a".repeat(4097)),
                ),
                (
                    "regular expression past the length limit",
                    regex_rule(&"a".repeat(MAX_REGEX_LEN + 1)),
                ),
                ("invalid regular expression", regex_rule("[unclosed")),
            ];

            for (name, rule) in cases {
                assert!(validate_match_replace_rules(&[rule]).is_err(), "{name}");
            }
        }

        #[test]
        fn accepts_values_at_each_length_limit() {
            let rules = [
                rule("requestBody", &"a".repeat(2048), &"b".repeat(4096)),
                regex_rule(&"a".repeat(MAX_REGEX_LEN)),
            ];

            assert_eq!(validate_match_replace_rules(&rules), Ok(()));
        }

        #[test]
        fn limits_the_list_to_100_rules() {
            let at_limit = vec![rule("requestHeader", "Accept", ""); 100];
            let past_limit = vec![rule("requestHeader", "Accept", ""); 101];

            assert_eq!(validate_match_replace_rules(&at_limit), Ok(()));
            assert!(validate_match_replace_rules(&past_limit).is_err());
        }
    }

    mod same_workspace_snapshot {
        use super::*;

        const FIRST_SAVE: &str = "2026-03-02T09:00:00Z";
        const LATER_SAVE: &str = "2026-03-02T09:05:00Z";

        fn snapshot(saved_at: &str, active_view: &str) -> serde_json::Value {
            serde_json::json!({ "version": 1, "savedAt": saved_at, "activeView": active_view })
        }

        #[test]
        fn ignores_the_saved_at_timestamp() {
            let saved = snapshot(FIRST_SAVE, "replay");
            let resaved = snapshot(LATER_SAVE, "replay");

            assert!(same_workspace_snapshot(&saved, &resaved));
        }

        #[test]
        fn detects_a_change_to_any_other_field() {
            let saved = snapshot(FIRST_SAVE, "replay");
            let changed = snapshot(FIRST_SAVE, "history");

            assert!(!same_workspace_snapshot(&saved, &changed));
        }
    }

    mod path_is_within {
        use super::*;

        #[test]
        fn resolves_parent_components_before_comparing() {
            let project = Path::new("/projects/assessment");
            let cases = [
                (
                    "a nested file",
                    "/projects/assessment/exports/copy.wns",
                    true,
                ),
                ("the folder itself", "/projects/assessment", true),
                (
                    "a sibling sharing the name prefix",
                    "/projects/assessment-copy.wns",
                    false,
                ),
                (
                    "a path that climbs out",
                    "/projects/assessment/../copy.wns",
                    false,
                ),
                (
                    "a path that climbs back in",
                    "/projects/other/../assessment/copy.wns",
                    true,
                ),
            ];

            for (name, candidate, expected) in cases {
                assert_eq!(
                    path_is_within(project, Path::new(candidate)),
                    expected,
                    "{name}"
                );
            }
        }
    }

    mod database_helpers {
        use super::*;

        #[tokio::test]
        async fn report_that_no_project_is_open() {
            let state = AppState::new();
            let no_project = Some(NO_PROJECT_MSG.to_string());

            assert_eq!(require_db(&state).await.err(), no_project);
            assert_eq!(require_reader(&state).await.err(), no_project);
            assert_eq!(ensure_wns(&state).await.err(), no_project);
            assert_eq!(
                read_database(&state, |database| database.organizer_summary())
                    .await
                    .err(),
                no_project
            );
        }

        #[tokio::test]
        async fn readers_see_changes_committed_by_the_writer() {
            let state = AppState::new();
            open_temporary_project(&state).await;
            add_folder(&state, "Findings").await;

            let summary = read_database(&state, |database| database.organizer_summary())
                .await
                .expect("read organizer");

            assert_eq!(summary.folders.len(), 1);
            close(&state).await;
        }
    }

    mod activate_project {
        use super::*;

        fn unreadable_working_copy(root: &Path) -> ProjectInfo {
            let working = root.join("working");
            std::fs::create_dir(&working).expect("create working copy");
            std::fs::write(working.join("witness.sqlite3"), b"not a SQLite database")
                .expect("write corrupt database");
            ProjectInfo {
                name: "Assessment".into(),
                path: working.clone(),
                display_path: working,
                archive_path: None,
                owned_path: true,
            }
        }

        #[tokio::test]
        async fn makes_the_new_session_the_current_project() {
            let state = AppState::new();

            let working = open_temporary_project(&state).await;

            let project = state.project.read().await.clone();
            assert_eq!(project.current_project_path, Some(working));
            assert!(project.temporary);
            close(&state).await;
        }

        #[tokio::test]
        async fn announces_a_created_project() {
            let state = AppState::new();
            let mut events = state.event_bus.subscribe(Some(EventCategory::Project));

            let working = open_temporary_project(&state).await;

            assert!(matches!(
                events.recv().await,
                Ok(Event::Project(ProjectEvent::Created { path })) if path == working.display().to_string()
            ));
            close(&state).await;
        }

        #[tokio::test]
        async fn closes_the_previous_temporary_project_and_removes_its_working_copy() {
            let state = AppState::new();
            let previous = open_temporary_project(&state).await;

            let current = open_temporary_project(&state).await;

            assert!(!previous.exists());
            assert_eq!(
                state.project.read().await.current_project_path,
                Some(current)
            );
            close(&state).await;
        }

        #[tokio::test]
        async fn discards_a_working_copy_whose_database_cannot_be_opened() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let info = unreadable_working_copy(root.path());
            let working = info.path.clone();
            let state = AppState::new();

            let result = activate_project(&state, info, true, false).await;

            assert!(result.is_err());
            assert!(!working.exists());
        }

        #[tokio::test]
        async fn keeps_the_current_project_open_when_the_replacement_cannot_be_opened() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let state = AppState::new();
            let current = open_temporary_project(&state).await;

            let _ =
                activate_project(&state, unreadable_working_copy(root.path()), true, false).await;

            assert_eq!(
                state.project.read().await.current_project_path,
                Some(current)
            );
            assert!(require_db(&state).await.is_ok());
            close(&state).await;
        }
    }

    mod open_demo_project {
        use super::*;

        fn seed_with_scope(pattern: &str) -> DemoSeed {
            serde_json::from_value(serde_json::json!({
                "scope": [{
                    "pattern": pattern,
                    "isRegex": false,
                    "includeSubdomains": true,
                    "isInScope": true
                }],
                "slices": [],
                "exchanges": [],
                "jscout": []
            }))
            .expect("deserialize demo seed")
        }

        #[tokio::test]
        async fn opens_the_demo_as_a_temporary_project() {
            let state = AppState::new();

            let working = open_demo_project(&state, seed_with_scope("example.com"))
                .await
                .expect("open demo project");

            let project = state.project.read().await.clone();
            assert_eq!(project.current_project_path, Some(working));
            assert!(project.temporary);
            close(&state).await;
        }

        #[tokio::test]
        async fn loads_the_seeded_scope_into_memory() {
            let state = AppState::new();

            open_demo_project(&state, seed_with_scope("example.com"))
                .await
                .expect("open demo project");

            let patterns: Vec<String> = state
                .scope
                .snapshot()
                .await
                .entries
                .into_iter()
                .map(|entry| entry.pattern)
                .collect();
            assert_eq!(patterns, ["example.com"]);
            close(&state).await;
        }

        #[tokio::test]
        async fn marks_the_working_copy_as_a_demo_session() {
            let state = AppState::new();

            let working = open_demo_project(&state, seed_with_scope("example.com"))
                .await
                .expect("open demo project");

            assert!(working.join(DEMO_MARKER).is_file());
            close(&state).await;
        }

        #[tokio::test]
        async fn keeps_the_current_project_when_the_seed_is_invalid() {
            let state = AppState::new();
            let current = open_temporary_project(&state).await;
            let oversized_pattern = "a".repeat(crate::scope::MAX_PATTERN_LEN + 1);

            let result = open_demo_project(&state, seed_with_scope(&oversized_pattern)).await;

            assert!(result.is_err());
            assert_eq!(
                state.project.read().await.current_project_path,
                Some(current)
            );
            close(&state).await;
        }
    }

    mod close_project_locked {
        use super::*;

        #[tokio::test]
        async fn succeeds_when_no_project_is_open() {
            let state = AppState::new();

            assert_eq!(close_project_locked(&state).await, Ok(()));
        }

        #[tokio::test]
        async fn leaves_no_project_open() {
            let state = AppState::new();
            open_temporary_project(&state).await;

            close(&state).await;

            assert_eq!(state.project.read().await.current_project_path, None);
            assert_eq!(
                require_reader(&state).await.err(),
                Some(NO_PROJECT_MSG.to_string())
            );
        }

        #[tokio::test]
        async fn removes_the_working_copy_of_a_temporary_project() {
            let state = AppState::new();
            let working = open_temporary_project(&state).await;

            close(&state).await;

            assert!(!working.exists());
        }

        #[tokio::test]
        async fn announces_that_the_project_closed() {
            let state = AppState::new();
            open_temporary_project(&state).await;
            let mut events = state.event_bus.subscribe(Some(EventCategory::Project));

            close(&state).await;

            assert!(matches!(
                events.recv().await,
                Ok(Event::Project(ProjectEvent::Closed))
            ));
        }

        #[tokio::test]
        async fn writes_unsaved_changes_of_a_saved_project_to_its_archive() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let (state, archive) = open_saved_project(root.path()).await;
            add_folder(&state, "Findings").await;

            close(&state).await;

            assert_eq!(archived_folder_names(&archive).await, ["Findings"]);
        }
    }

    mod save_project_to {
        use super::*;

        #[tokio::test]
        async fn reports_that_no_project_is_open() {
            let state = AppState::new();

            let result = save_project_to(&state, Some("/projects/assessment.wns".into())).await;

            assert_eq!(result.err(), Some(NO_PROJECT_MSG.to_string()));
        }

        #[tokio::test]
        async fn requires_a_destination_for_a_project_that_was_never_saved() {
            let state = AppState::new();
            open_temporary_project(&state).await;

            let result = save_project_to(&state, None).await;

            assert!(result.is_err());
            close(&state).await;
        }

        #[tokio::test]
        async fn rejects_unusable_destinations() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let folder_named_like_a_project = root.path().join("folder.wns");
            std::fs::create_dir(&folder_named_like_a_project).expect("create folder");
            let state = AppState::new();
            let working = open_temporary_project(&state).await;
            let climbs_back_into_working_copy = working
                .parent()
                .expect("working copy has a parent")
                .join("elsewhere")
                .join("..")
                .join(working.file_name().expect("working copy has a name"))
                .join("copy.wns");
            let cases = [
                ("blank", "  ".to_string()),
                (
                    "another extension",
                    root.path().join("assessment.zip").display().to_string(),
                ),
                (
                    "a directory",
                    folder_named_like_a_project.display().to_string(),
                ),
                (
                    "inside the working copy",
                    working.join("copy.wns").display().to_string(),
                ),
                (
                    "resolving inside the working copy",
                    climbs_back_into_working_copy.display().to_string(),
                ),
            ];

            for (name, destination) in cases {
                assert!(
                    save_project_to(&state, Some(destination)).await.is_err(),
                    "{name}"
                );
            }
            close(&state).await;
        }

        #[tokio::test]
        async fn adds_the_project_extension_when_it_is_missing() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let state = AppState::new();
            open_temporary_project(&state).await;

            let (_, saved_to) = save_project_to(
                &state,
                Some(root.path().join("assessment").display().to_string()),
            )
            .await
            .expect("save project");

            assert_eq!(saved_to, root.path().join("assessment.wns"));
            assert!(saved_to.is_file());
            close(&state).await;
        }

        #[tokio::test]
        async fn writes_an_archive_that_reopens_with_the_project_data() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let destination = root.path().join("assessment.wns");
            let state = AppState::new();
            open_temporary_project(&state).await;
            add_folder(&state, "Findings").await;

            save_project_to(&state, Some(destination.display().to_string()))
                .await
                .expect("save project");

            assert_eq!(archived_folder_names(&destination).await, ["Findings"]);
            close(&state).await;
        }

        #[tokio::test]
        async fn turns_a_temporary_session_into_a_clean_saved_project() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let destination = root.path().join("assessment.wns");
            let state = AppState::new();
            open_temporary_project(&state).await;
            add_folder(&state, "Findings").await;

            save_project_to(&state, Some(destination.display().to_string()))
                .await
                .expect("save project");

            let project = state.project.read().await.clone();
            assert!(!project.dirty);
            assert!(!project.temporary);
            assert_eq!(project.archive_path, Some(destination));
            close(&state).await;
        }

        #[tokio::test]
        async fn saves_to_the_project_archive_when_no_destination_is_given() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let (state, archive) = open_saved_project(root.path()).await;
            add_folder(&state, "Findings").await;

            save_project_to(&state, None).await.expect("save project");

            assert_eq!(archived_folder_names(&archive).await, ["Findings"]);
            close(&state).await;
        }

        #[tokio::test]
        async fn announces_the_saved_path() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let (state, archive) = open_saved_project(root.path()).await;
            let mut events = state.event_bus.subscribe(Some(EventCategory::Project));

            save_project_to(&state, None).await.expect("save project");

            assert!(matches!(
                events.recv().await,
                Ok(Event::Project(ProjectEvent::Saved { path })) if path == archive.display().to_string()
            ));
            close(&state).await;
        }
    }

    mod reconfigure_interception {
        use super::*;

        async fn hold_request(
            state: &AppState,
        ) -> tokio::task::JoinHandle<crate::error::Result<InterceptionResolution>> {
            state.interceptions.set_enabled(true).await;
            let mut events = state.event_bus.subscribe(Some(EventCategory::Interception));
            let interceptions = state.interceptions.clone();
            let bus = state.event_bus.clone();
            let held = tokio::spawn(async move {
                interceptions
                    .intercept_request(
                        b"GET /account HTTP/1.1\r\nHost: example.com\r\n\r\n".to_vec(),
                        "https://example.com/account".into(),
                        &bus,
                    )
                    .await
            });
            events.recv().await.expect("the request is held for review");
            held
        }

        async fn add_scope_entry(state: &AppState) {
            let entry = ScopeEntry {
                id: 1,
                pattern: "example.com".into(),
                is_regex: false,
                include_subdomains: true,
                is_in_scope: true,
            };
            state
                .scope
                .add(entry, &state.event_bus)
                .await
                .expect("add scope entry");
        }

        #[tokio::test]
        async fn forwards_held_requests_when_the_matcher_changes() {
            let state = AppState::new();
            let held = hold_request(&state).await;

            reconfigure_interception(&state, true, false, true).await;

            assert!(matches!(
                held.await.unwrap(),
                Ok(InterceptionResolution::Forward)
            ));
        }

        #[tokio::test]
        async fn forwards_held_requests_when_in_scope_only_changes_with_a_scope_defined() {
            let state = AppState::new();
            add_scope_entry(&state).await;
            let held = hold_request(&state).await;

            reconfigure_interception(&state, false, true, true).await;

            assert!(matches!(
                held.await.unwrap(),
                Ok(InterceptionResolution::Forward)
            ));
        }

        #[tokio::test]
        async fn keeps_held_requests_when_in_scope_only_changes_with_an_empty_scope() {
            let state = AppState::new();
            let held = hold_request(&state).await;

            reconfigure_interception(&state, false, true, true).await;

            assert_eq!(state.interceptions.pending_count().await, 1);
            held.abort();
        }
    }

    mod ai_credentials {
        use super::*;

        fn key_status(state: &AppState) -> AiKeyStatus {
            ai_key_status(state, &SettingsState::default())
        }

        #[tokio::test]
        async fn status_reports_the_operation_in_progress() {
            let state = AppState::new();

            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_SAVE).unwrap();

            assert_eq!(key_status(&state).operation.as_deref(), Some("save"));
        }

        #[tokio::test]
        async fn refuses_to_start_a_second_operation_while_one_is_running() {
            let state = AppState::new();
            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_SAVE).unwrap();

            let second = begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_DELETE);

            assert!(second.is_err());
        }

        #[tokio::test]
        async fn allows_a_new_operation_once_the_previous_one_completes() {
            let state = AppState::new();
            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_SAVE).unwrap();
            complete_ai_credential_operation(&state, Ok(()));

            let next = begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_DELETE);

            assert_eq!(next, Ok(()));
        }

        #[tokio::test]
        async fn status_reports_why_the_last_operation_failed() {
            let state = AppState::new();
            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_SAVE).unwrap();

            complete_ai_credential_operation(&state, Err("snapshot is read-only".into()));

            assert_eq!(
                key_status(&state).error.as_deref(),
                Some("snapshot is read-only")
            );
        }

        #[tokio::test]
        async fn starting_an_operation_clears_the_previous_failure() {
            let state = AppState::new();
            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_SAVE).unwrap();
            complete_ai_credential_operation(&state, Err("snapshot is read-only".into()));

            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_SAVE).unwrap();

            assert_eq!(key_status(&state).error, None);
        }

        #[tokio::test]
        async fn refuses_to_use_the_key_while_an_operation_is_running() {
            let state = AppState::new();
            begin_ai_credential_operation(&state, AI_CREDENTIAL_OPERATION_DELETE).unwrap();

            assert!(ensure_ai_credentials_idle(&state).is_err());
        }

        #[tokio::test]
        async fn runtime_status_follows_store_initialization() {
            let cases = [
                ("not yet signalled", None, true, false),
                (
                    "initialization failed",
                    Some(Err("keychain locked".to_string())),
                    false,
                    true,
                ),
                ("signalled without a store", Some(Ok(())), false, true),
            ];

            for (name, signal, initializing, has_error) in cases {
                let state = AppState::new();
                state.ai_credentials_ready.send_replace(signal);

                let status = ai_runtime_status(&state);

                assert!(!status.ready, "{name}");
                assert_eq!(status.initializing, initializing, "{name}");
                assert_eq!(status.error.is_some(), has_error, "{name}");
            }
        }

        #[tokio::test]
        async fn waiting_reports_a_store_that_failed_to_initialize() {
            let state = AppState::new();
            state
                .ai_credentials_ready
                .send_replace(Some(Err("keychain locked".into())));

            assert!(wait_for_ai_credentials(&state).await.is_err());
        }

        #[tokio::test]
        async fn waiting_resumes_when_initialization_finishes() {
            let state = AppState::new();
            let waiting = tokio::spawn({
                let state = state.clone();
                async move { wait_for_ai_credentials(&state).await }
            });

            state.ai_credentials_ready.send_replace(Some(Ok(())));

            assert_eq!(waiting.await.unwrap(), Ok(()));
        }

        #[tokio::test]
        async fn deleting_before_the_store_opens_removes_the_saved_snapshot() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let snapshot = root.path().join("ai-credentials.stronghold");
            std::fs::write(&snapshot, b"encrypted snapshot").expect("write snapshot");
            let state = AppState::new();
            *state.ai_credentials_paths.lock().unwrap() =
                Some((snapshot.clone(), root.path().join("ai-credentials.salt")));

            delete_ai_credentials(&state)
                .await
                .expect("delete credentials");

            assert!(!snapshot.exists());
        }

        #[tokio::test]
        async fn deleting_succeeds_when_no_snapshot_was_saved() {
            let root = tempfile::tempdir().expect("create temporary directory");
            let state = AppState::new();
            *state.ai_credentials_paths.lock().unwrap() = Some((
                root.path().join("ai-credentials.stronghold"),
                root.path().join("ai-credentials.salt"),
            ));

            assert_eq!(delete_ai_credentials(&state).await, Ok(()));
        }
    }

    mod fetch_spec_document {
        use super::*;

        /// Answers a single HTTP request on a loopback port with `response`.
        async fn serve_once(response: Vec<u8>) -> String {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind loopback");
            let address = listener.local_addr().expect("listener address");
            tokio::spawn(async move {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut request = Vec::new();
                let mut chunk = [0_u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&chunk[..read]),
                    }
                }
                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            });
            format!("http://{address}/openapi.json")
        }

        fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
            let mut bytes = format!("HTTP/1.1 {status}\r\n{headers}\r\n").into_bytes();
            bytes.extend_from_slice(body);
            bytes
        }

        #[tokio::test]
        async fn returns_the_document_text() {
            let document = r#"{"openapi":"3.1.0","info":{"title":"Example API","version":"1.0"}}"#;
            let url = serve_once(response(
                "200 OK",
                &format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\n",
                    document.len()
                ),
                document.as_bytes(),
            ))
            .await;

            let text = fetch_spec_document(url).await;

            assert_eq!(text, Ok(document.to_string()));
        }

        #[tokio::test]
        async fn rejects_urls_that_are_not_http() {
            let cases = [
                ("empty", ""),
                ("not a URL", "openapi.json"),
                ("local file", "file:///etc/passwd"),
                ("ftp", "ftp://example.com/openapi.yaml"),
            ];

            for (name, url) in cases {
                assert!(fetch_spec_document(url.into()).await.is_err(), "{name}");
            }
        }

        #[tokio::test]
        async fn rejects_an_unsuccessful_status() {
            let url = serve_once(response("404 Not Found", "Content-Length: 0\r\n", b"")).await;

            assert!(fetch_spec_document(url).await.is_err());
        }

        #[tokio::test]
        async fn rejects_a_declared_length_over_the_limit() {
            let headers = format!("Content-Length: {}\r\n", MAX_SPEC_BYTES + 1);
            let url = serve_once(response("200 OK", &headers, b"")).await;

            assert!(fetch_spec_document(url).await.is_err());
        }

        #[tokio::test]
        async fn rejects_an_undeclared_body_that_grows_past_the_limit() {
            let body = vec![b' '; MAX_SPEC_BYTES + 1];
            let url = serve_once(response("200 OK", "Connection: close\r\n", &body)).await;

            assert!(fetch_spec_document(url).await.is_err());
        }

        #[tokio::test]
        async fn rejects_a_body_that_is_not_utf8_text() {
            let url = serve_once(response("200 OK", "Content-Length: 2\r\n", &[0xff, 0xfe])).await;

            assert!(fetch_spec_document(url).await.is_err());
        }

        #[tokio::test]
        async fn refuses_to_follow_a_redirect_out_of_http() {
            let url = serve_once(response(
                "302 Found",
                "Location: file:///etc/passwd\r\nContent-Length: 0\r\n",
                b"",
            ))
            .await;

            assert!(fetch_spec_document(url).await.is_err());
        }
    }

    mod input_limits {
        use super::*;

        #[tokio::test]
        async fn compare_text_accepts_inputs_up_to_one_mebibyte_each() {
            let cases = [
                (
                    "both at the limit",
                    MAX_COMPARE_INPUT_BYTES,
                    MAX_COMPARE_INPUT_BYTES,
                    true,
                ),
                ("left past the limit", MAX_COMPARE_INPUT_BYTES + 1, 1, false),
                (
                    "right past the limit",
                    1,
                    MAX_COMPARE_INPUT_BYTES + 1,
                    false,
                ),
            ];

            for (name, left, right, accepted) in cases {
                let result = compare_text("a".repeat(left), "a".repeat(right), "line".into()).await;

                assert_eq!(result.is_ok(), accepted, "{name}");
            }
        }

        #[tokio::test]
        async fn decoder_transform_rejects_input_past_five_mebibytes() {
            let input = "a".repeat(MAX_DECODER_INPUT_BYTES + 1);

            let result = decoder_transform(input, "base64Encode".into(), true).await;

            assert!(result.is_err());
        }
    }
}
