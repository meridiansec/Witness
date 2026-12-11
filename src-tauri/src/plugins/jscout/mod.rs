pub mod scanner;

use std::{
    collections::VecDeque,
    sync::{atomic::Ordering, Arc, Mutex as StdMutex, MutexGuard},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use self::scanner::{Finding, ScanInput, ScanTargets};
use super::{invalid, BoxFuture, Plugin};
use crate::{
    database::{
        jscout::{
            JscoutCounts, JscoutExchangeFilter, JscoutExchangeMeta, JscoutExchangesPage,
            JscoutFindingFilter, JscoutFindingsPage, NewFinding, ScanOutcome,
        },
        Database,
    },
    error::{Result, WitnessError},
    event_bus::{Event, HistoryEvent, PluginEvent, ProjectEvent},
    http::{decompress_response, parse_response},
    state::AppState,
};

pub const ID: &str = "jscout";

const EMIT_INTERVAL: Duration = Duration::from_millis(400);
const TRAFFIC_WINDOW: Duration = Duration::from_secs(60);
const MIN_RATE_SPAN: Duration = Duration::from_secs(4);
const JOB_BATCH: u32 = 50;
const LIVE_SWEEP_INTERVAL: Duration = Duration::from_secs(10);
const LIVE_SWEEP_BATCH: u32 = 20;
const MAX_JOB_IDS: usize = 5_000;
const DECOMPRESSED_LIMIT_FACTOR: u64 = 4;
const BINARY_SNIFF_BYTES: usize = 8_192;
const MAX_NOTE_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanWhen {
    Live,
    Smart,
    #[default]
    OnDemand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SmartConfig {
    pub interval_seconds: u32,
    pub batch_size: u32,
    pub pause_above_requests_per_minute: u32,
    pub pause_above_memory_mb: u32,
}

impl Default for SmartConfig {
    fn default() -> Self {
        Self {
            interval_seconds: 10,
            batch_size: 5,
            pause_above_requests_per_minute: 120,
            pause_above_memory_mb: 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JscoutConfig {
    pub scan_for: ScanTargets,
    pub scan_when: ScanWhen,
    pub smart: SmartConfig,
    pub max_body_kb: u32,
}

impl Default for JscoutConfig {
    fn default() -> Self {
        Self {
            scan_for: ScanTargets::default(),
            scan_when: ScanWhen::default(),
            smart: SmartConfig::default(),
            max_body_kb: 5_120,
        }
    }
}

impl JscoutConfig {
    pub fn from_value(value: Value) -> Result<Self> {
        let config = if value.is_null() {
            Self::default()
        } else {
            serde_json::from_value::<Self>(value)
                .map_err(|error| invalid(format!("invalid JScout configuration: {error}")))?
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.scan_for.any() {
            return Err(invalid("select at least one thing for JScout to scan for"));
        }
        let ranges: [(&str, u32, u32, u32); 5] = [
            (
                "smart interval (seconds)",
                self.smart.interval_seconds,
                2,
                3_600,
            ),
            ("smart batch size", self.smart.batch_size, 1, 100),
            (
                "requests-per-minute threshold",
                self.smart.pause_above_requests_per_minute,
                1,
                100_000,
            ),
            (
                "memory threshold (MB)",
                self.smart.pause_above_memory_mb,
                128,
                65_536,
            ),
            ("maximum body size (KB)", self.max_body_kb, 64, 102_400),
        ];
        for (name, value, min, max) in ranges {
            if !(min..=max).contains(&value) {
                return Err(invalid(format!(
                    "{name} must be between {min} and {max} (got {value})"
                )));
            }
        }
        Ok(())
    }

    fn max_body_bytes(&self) -> u64 {
        u64::from(self.max_body_kb) * 1024
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub running: bool,
    pub cancelled: bool,
    pub total: u64,
    pub processed: u64,
    pub scanned: u64,
    pub skipped: u64,
    pub errors: u64,
    pub findings: u64,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSnapshot {
    pub paused: bool,
    pub reason: Option<String>,
    pub requests_per_minute: u32,
    pub memory_mb: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JscoutStatus {
    pub enabled: bool,
    pub project_open: bool,
    pub mode: ScanWhen,
    pub counts: JscoutCounts,
    pub job: JobSnapshot,
    pub monitor: MonitorSnapshot,
    pub scope_has_rules: bool,
}

#[derive(Default)]
struct JobSlot {
    snapshot: JobSnapshot,
    cancel: Option<CancellationToken>,
}

#[derive(Default)]
struct MonitorState {
    samples: VecDeque<(Instant, u64)>,
    snapshot: MonitorSnapshot,
}

struct Runtime {
    scan_lock: Mutex<()>,
    job: StdMutex<JobSlot>,
    monitor: StdMutex<MonitorState>,
    last_emit: StdMutex<Option<Instant>>,
    last_sweep: StdMutex<Option<Instant>>,
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
pub struct JScoutPlugin {
    runtime: Arc<Runtime>,
}

impl Default for JScoutPlugin {
    fn default() -> Self {
        Self::new()
    }
}

enum JobSource {
    Unscanned,
    Ids(Vec<String>),
}

enum ItemOutcome {
    Recorded {
        outcome: ScanOutcome,
        findings: usize,
    },
    Gone,
}

struct Analysis {
    outcome: ScanOutcome,
    note: String,
    findings: Vec<NewFinding>,
}

impl Analysis {
    fn skipped(note: impl Into<String>) -> Self {
        Self {
            outcome: ScanOutcome::Skipped,
            note: note.into(),
            findings: Vec::new(),
        }
    }

    fn failed(note: impl Into<String>) -> Self {
        Self {
            outcome: ScanOutcome::Error,
            note: note.into(),
            findings: Vec::new(),
        }
    }
}

impl JScoutPlugin {
    pub fn new() -> Self {
        Self {
            runtime: Arc::new(Runtime {
                scan_lock: Mutex::new(()),
                job: StdMutex::new(JobSlot::default()),
                monitor: StdMutex::new(MonitorState::default()),
                last_emit: StdMutex::new(None),
                last_sweep: StdMutex::new(None),
            }),
        }
    }

    pub async fn get_config(&self, state: &AppState) -> Result<JscoutConfig> {
        JscoutConfig::from_value(state.plugins.config_value(state, ID).await?)
    }

    pub async fn set_config(&self, state: &AppState, config: JscoutConfig) -> Result<JscoutConfig> {
        let value = serde_json::to_value(&config)
            .map_err(|error| invalid(format!("cannot encode configuration: {error}")))?;
        let saved = state.plugins.save_config(state, ID, value).await?;
        let saved = JscoutConfig::from_value(saved)?;
        *lock(&self.runtime.last_sweep) = None;
        self.emit(state, "configChanged", Value::Null);
        Ok(saved)
    }

    pub async fn status(&self, state: &AppState) -> Result<JscoutStatus> {
        let enabled = state.settings.read().await.plugins.is_enabled(ID);
        let mode = self.get_config(state).await?.scan_when;
        let project_open = state.database.lock().await.is_some();
        let scope_has_rules = state
            .scope
            .snapshot()
            .await
            .entries
            .iter()
            .any(|entry| entry.is_in_scope);
        let counts = if project_open {
            let hosts = scope_hosts(state).await?;
            match with_db(state, move |db| db.jscout_counts(hosts.as_deref())).await {
                Ok(counts) => counts,
                Err(WitnessError::Project(_)) => JscoutCounts::default(),
                Err(error) => return Err(error),
            }
        } else {
            JscoutCounts::default()
        };
        let mut job = self.job_snapshot();
        job.total = job.total.max(job.processed);
        let monitor = lock(&self.runtime.monitor).snapshot.clone();
        Ok(JscoutStatus {
            enabled,
            project_open,
            mode,
            counts,
            job,
            monitor,
            scope_has_rules,
        })
    }

    pub async fn list_findings(
        &self,
        state: &AppState,
        filter: JscoutFindingFilter,
    ) -> Result<JscoutFindingsPage> {
        let hosts = scope_hosts(state).await?;
        with_db(state, move |db| {
            db.jscout_list_findings(hosts.as_deref(), &filter)
        })
        .await
    }

    pub async fn list_exchanges(
        &self,
        state: &AppState,
        filter: JscoutExchangeFilter,
    ) -> Result<JscoutExchangesPage> {
        let hosts = scope_hosts(state).await?;
        with_db(state, move |db| {
            db.jscout_list_exchanges(hosts.as_deref(), &filter)
        })
        .await
    }

    pub async fn start_scan(
        &self,
        state: &AppState,
        ids: Option<Vec<String>>,
    ) -> Result<JobSnapshot> {
        if !state.settings.read().await.plugins.is_enabled(ID) {
            return Err(invalid("JScout is not enabled"));
        }
        if state.database.lock().await.is_none() {
            return Err(WitnessError::Project("no project is open".into()));
        }
        if let Some(ids) = &ids {
            if ids.len() > MAX_JOB_IDS {
                return Err(invalid(format!(
                    "too many exchanges selected (limit {MAX_JOB_IDS})"
                )));
            }
        }
        let config = self.get_config(state).await?;
        let (source, total) = match ids {
            Some(ids) => {
                let total = ids.len() as u64;
                (JobSource::Ids(ids), total)
            }
            None => {
                let hosts = scope_hosts(state).await?;
                let counts = with_db(state, move |db| db.jscout_counts(hosts.as_deref())).await?;
                (JobSource::Unscanned, counts.unscanned)
            }
        };

        let token = CancellationToken::new();
        let started = {
            let mut slot = lock(&self.runtime.job);
            if slot.snapshot.running {
                return Err(invalid("a JScout scan is already running"));
            }
            slot.snapshot = JobSnapshot {
                running: true,
                total,
                started_at: Some(chrono::Utc::now().to_rfc3339()),
                ..JobSnapshot::default()
            };
            slot.cancel = Some(token.clone());
            slot.snapshot.clone()
        };
        self.emit_snapshot(state, "started", true);

        let plugin = self.clone();
        let task_state = state.clone();
        tauri::async_runtime::spawn(async move {
            let worker = {
                let plugin = plugin.clone();
                let state = task_state.clone();
                let token = token.clone();
                tauri::async_runtime::spawn(async move {
                    plugin.run_job(&state, &config, source, &token).await;
                })
            };
            let _ = worker.await;
            plugin.finish_job(&task_state, &token);
        });
        Ok(started)
    }

    pub fn cancel_scan(&self, state: &AppState) -> JobSnapshot {
        let snapshot = {
            let mut slot = lock(&self.runtime.job);
            if let Some(token) = &slot.cancel {
                token.cancel();
                slot.snapshot.cancelled = true;
            }
            slot.snapshot.clone()
        };
        self.emit_snapshot(state, "progress", true);
        snapshot
    }

    pub async fn reset_scans(&self, state: &AppState, ids: Option<Vec<String>>) -> Result<usize> {
        if self.job_running() {
            return Err(invalid("cancel the running JScout scan first"));
        }
        let removed = with_db_write(state, move |db| db.jscout_reset(ids.as_deref())).await?;
        state.project.write().await.mark_dirty();
        self.emit(state, "changed", Value::Null);
        Ok(removed)
    }

    fn job_snapshot(&self) -> JobSnapshot {
        lock(&self.runtime.job).snapshot.clone()
    }

    fn job_running(&self) -> bool {
        lock(&self.runtime.job).snapshot.running
    }

    fn cancel_job(&self) {
        if let Some(token) = &lock(&self.runtime.job).cancel {
            token.cancel();
        }
    }

    fn emit(&self, state: &AppState, name: &str, data: Value) {
        state.event_bus.publish(Event::Plugin(PluginEvent {
            plugin_id: ID.to_string(),
            name: name.to_string(),
            data,
        }));
    }

    fn emit_snapshot(&self, state: &AppState, name: &str, force: bool) {
        {
            let mut last = lock(&self.runtime.last_emit);
            let due = force || last.is_none_or(|at| at.elapsed() >= EMIT_INTERVAL);
            if !due {
                return;
            }
            *last = Some(Instant::now());
        }
        let job = self.job_snapshot();
        self.emit(
            state,
            name,
            serde_json::to_value(&job).unwrap_or(Value::Null),
        );
    }

    fn finish_job(&self, state: &AppState, token: &CancellationToken) {
        {
            let mut slot = lock(&self.runtime.job);
            slot.snapshot.running = false;
            slot.snapshot.cancelled = token.is_cancelled();
            slot.snapshot.finished_at = Some(chrono::Utc::now().to_rfc3339());
            slot.cancel = None;
        }
        self.emit_snapshot(state, "finished", true);
    }

    async fn run_job(
        &self,
        state: &AppState,
        config: &JscoutConfig,
        source: JobSource,
        token: &CancellationToken,
    ) {
        match source {
            JobSource::Unscanned => {
                let mut cursor = 0_i64;
                while !token.is_cancelled() {
                    let batch = match scope_hosts(state).await {
                        Ok(hosts) => {
                            with_db(state, move |db| {
                                db.jscout_candidates(hosts.as_deref(), cursor, JOB_BATCH)
                            })
                            .await
                        }
                        Err(error) => Err(error),
                    };
                    let batch = match batch {
                        Ok(batch) => batch,
                        Err(error) => {
                            tracing::warn!(target: "witness_lib::jscout", %error, "JScout job stopped");
                            break;
                        }
                    };
                    if batch.is_empty() {
                        break;
                    }
                    for candidate in batch {
                        if token.is_cancelled() {
                            break;
                        }
                        cursor = cursor.max(candidate.rowid);
                        self.run_item(state, config, &candidate.id).await;
                    }
                }
            }
            JobSource::Ids(ids) => {
                for chunk in ids.chunks(JOB_BATCH as usize) {
                    if token.is_cancelled() {
                        break;
                    }
                    let chunk = chunk.to_vec();
                    let batch = match scope_hosts(state).await {
                        Ok(hosts) => {
                            with_db(state, move |db| {
                                db.jscout_candidates_by_ids(&chunk, hosts.as_deref(), false)
                            })
                            .await
                        }
                        Err(error) => Err(error),
                    };
                    let batch = match batch {
                        Ok(batch) => batch,
                        Err(error) => {
                            tracing::warn!(target: "witness_lib::jscout", %error, "JScout job stopped");
                            break;
                        }
                    };
                    for candidate in batch {
                        if token.is_cancelled() {
                            break;
                        }
                        self.run_item(state, config, &candidate.id).await;
                    }
                }
            }
        }
    }

    async fn run_item(&self, state: &AppState, config: &JscoutConfig, request_id: &str) {
        let result = self.scan_one(state, config, request_id).await;
        {
            let mut slot = lock(&self.runtime.job);
            let job = &mut slot.snapshot;
            job.processed += 1;
            match &result {
                Ok(ItemOutcome::Recorded { outcome, findings }) => match outcome {
                    ScanOutcome::Scanned => {
                        job.scanned += 1;
                        job.findings += *findings as u64;
                    }
                    ScanOutcome::Skipped => job.skipped += 1,
                    ScanOutcome::Error => job.errors += 1,
                },
                Ok(ItemOutcome::Gone) => {}
                Err(_) => job.errors += 1,
            }
        }
        if let Err(error) = &result {
            tracing::warn!(
                target: "witness_lib::jscout",
                %error,
                request_id,
                "JScout could not process an exchange"
            );
        }
        self.emit_snapshot(state, "progress", false);
    }

    async fn scan_one(
        &self,
        state: &AppState,
        config: &JscoutConfig,
        request_id: &str,
    ) -> Result<ItemOutcome> {
        match self.scan_inner(state, config, request_id).await {
            Ok(outcome) => Ok(outcome),
            Err(error @ WitnessError::Project(_)) => Err(error),
            Err(error) => {
                let note = clip_note(&error.to_string());
                let summary = config.scan_for.summary();
                let id = request_id.to_string();
                let stored = with_db_write(state, move |db| {
                    db.jscout_record_scan(&id, ScanOutcome::Error, &note, &summary, &[])
                })
                .await;
                match stored {
                    Ok(true) => Ok(ItemOutcome::Recorded {
                        outcome: ScanOutcome::Error,
                        findings: 0,
                    }),
                    Ok(false) => Ok(ItemOutcome::Gone),
                    Err(_) => Err(error),
                }
            }
        }
    }

    async fn scan_inner(
        &self,
        state: &AppState,
        config: &JscoutConfig,
        request_id: &str,
    ) -> Result<ItemOutcome> {
        let generation = state.project_generation.load(Ordering::Acquire);
        let _turn = self.runtime.scan_lock.lock().await;

        let id = request_id.to_string();
        let Some(meta) = with_db(state, move |db| db.jscout_load_meta(&id)).await? else {
            return Ok(ItemOutcome::Gone);
        };

        let targets = config.scan_for;
        let max_bytes = config.max_body_bytes();
        let analysis = tokio::task::spawn_blocking(move || analyze(&meta, &targets, max_bytes))
            .await
            .map_err(|error| invalid(format!("JScout scan task failed: {error}")))?;

        if state.project_generation.load(Ordering::Acquire) != generation {
            return Ok(ItemOutcome::Gone);
        }

        let Analysis {
            outcome,
            note,
            findings,
        } = analysis;
        let finding_count = findings.len();
        let summary = config.scan_for.summary();
        let id = request_id.to_string();
        let stored = with_db_write(state, move |db| {
            db.jscout_record_scan(&id, outcome, &note, &summary, &findings)
        })
        .await?;
        if !stored {
            return Ok(ItemOutcome::Gone);
        }
        state.project.write().await.mark_dirty();
        Ok(ItemOutcome::Recorded {
            outcome,
            findings: finding_count,
        })
    }

    async fn scan_live(&self, state: &AppState, config: &JscoutConfig, request_id: &str) {
        let ids = vec![request_id.to_string()];
        let candidates = match with_db(state, move |db| {
            db.jscout_candidates_by_ids(&ids, None, true)
        })
        .await
        {
            Ok(candidates) => candidates,
            Err(_) => return,
        };
        for candidate in candidates {
            if !state.scope.is_in_scope(&candidate.host).await {
                continue;
            }
            match self.scan_one(state, config, &candidate.id).await {
                Ok(_) => self.emit_snapshot(state, "changed", false),
                Err(error) => {
                    tracing::warn!(target: "witness_lib::jscout", %error, "live scan failed");
                }
            }
        }
    }

    async fn sweep(
        &self,
        state: &AppState,
        config: &JscoutConfig,
        limit: u32,
        respect_monitor: bool,
    ) {
        let batch = match scope_hosts(state).await {
            Ok(hosts) => {
                with_db(state, move |db| {
                    db.jscout_candidates(hosts.as_deref(), 0, limit)
                })
                .await
            }
            Err(error) => Err(error),
        };
        let batch = match batch {
            Ok(batch) if !batch.is_empty() => batch,
            Ok(_) => return,
            Err(error) => {
                tracing::debug!(target: "witness_lib::jscout", %error, "sweep skipped");
                return;
            }
        };
        let mut recorded = 0_u32;
        for candidate in batch {
            if self.job_running() || (respect_monitor && self.should_pause(state, config)) {
                break;
            }
            match self.scan_one(state, config, &candidate.id).await {
                Ok(ItemOutcome::Recorded { .. }) => recorded += 1,
                Ok(ItemOutcome::Gone) => {}
                Err(error) => {
                    tracing::warn!(target: "witness_lib::jscout", %error, "background scan failed");
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
        if recorded > 0 {
            self.emit(state, "changed", json!({ "scanned": recorded }));
        }
    }

    fn sample_monitor(&self, state: &AppState, config: &JscoutConfig) -> bool {
        let now = Instant::now();
        let processed = state.traffic_stats.snapshot().requests_processed;
        let memory_mb = state
            .memory_usage_bytes()
            .map(|bytes| bytes / (1024 * 1024));
        let (paused, changed) = {
            let mut monitor = lock(&self.runtime.monitor);
            monitor.samples.push_back((now, processed));
            while let Some(&(at, _)) = monitor.samples.front() {
                if now.duration_since(at) > TRAFFIC_WINDOW {
                    monitor.samples.pop_front();
                } else {
                    break;
                }
            }
            let requests_per_minute = requests_per_minute(&monitor.samples);
            let reason = if config.scan_when == ScanWhen::Smart {
                pause_reason(requests_per_minute, memory_mb, &config.smart)
            } else {
                None
            };
            let next = MonitorSnapshot {
                paused: reason.is_some(),
                reason: reason.map(str::to_string),
                requests_per_minute,
                memory_mb,
            };
            let changed =
                next.paused != monitor.snapshot.paused || next.reason != monitor.snapshot.reason;
            monitor.snapshot = next;
            (reason.is_some(), changed)
        };
        if changed {
            let snapshot = lock(&self.runtime.monitor).snapshot.clone();
            self.emit(
                state,
                "monitor",
                serde_json::to_value(snapshot).unwrap_or(Value::Null),
            );
        }
        paused
    }

    fn should_pause(&self, state: &AppState, config: &JscoutConfig) -> bool {
        let requests_per_minute = lock(&self.runtime.monitor).snapshot.requests_per_minute;
        let memory_mb = state
            .memory_usage_bytes()
            .map(|bytes| bytes / (1024 * 1024));
        pause_reason(requests_per_minute, memory_mb, &config.smart).is_some()
    }

    fn sweep_due(&self, every: Duration) -> bool {
        let mut last = lock(&self.runtime.last_sweep);
        if last.is_some_and(|at| at.elapsed() < every) {
            return false;
        }
        *last = Some(Instant::now());
        true
    }
}

impl Plugin for JScoutPlugin {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "JScout"
    }

    fn description(&self) -> &'static str {
        "Mines in-scope JavaScript, HTML and JSON responses for endpoints, parameters, \
         secrets, keys, forms and file upload features."
    }

    fn default_config(&self) -> Value {
        serde_json::to_value(JscoutConfig::default()).unwrap_or(Value::Null)
    }

    fn normalize_config(&self, config: Value) -> Result<Value> {
        let config = JscoutConfig::from_value(config)?;
        serde_json::to_value(config)
            .map_err(|error| invalid(format!("cannot encode configuration: {error}")))
    }

    fn on_disabled<'a>(&'a self, state: &'a AppState) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.cancel_job();
            {
                let mut monitor = lock(&self.runtime.monitor);
                monitor.samples.clear();
                monitor.snapshot = MonitorSnapshot::default();
            }
            self.emit(state, "changed", Value::Null);
        })
    }

    fn on_event<'a>(
        &'a self,
        state: &'a AppState,
        config: &'a Value,
        event: &'a Event,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            match event {
                Event::Project(ProjectEvent::Saved { .. } | ProjectEvent::SaveFailed { .. }) => {}
                Event::Project(_) => self.cancel_job(),
                Event::History(HistoryEvent::NewEntry { id }) => {
                    let Ok(config) = JscoutConfig::from_value(config.clone()) else {
                        return;
                    };
                    if config.scan_when == ScanWhen::Live {
                        self.scan_live(state, &config, id).await;
                    }
                }
                _ => {}
            }
        })
    }

    fn on_tick<'a>(&'a self, state: &'a AppState, config: &'a Value) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Ok(config) = JscoutConfig::from_value(config.clone()) else {
                return;
            };
            let paused = self.sample_monitor(state, &config);
            if self.job_running() {
                return;
            }
            match config.scan_when {
                ScanWhen::OnDemand => {}
                ScanWhen::Live => {
                    if self.sweep_due(LIVE_SWEEP_INTERVAL) {
                        self.sweep(state, &config, LIVE_SWEEP_BATCH, false).await;
                    }
                }
                ScanWhen::Smart => {
                    if !paused
                        && self.sweep_due(Duration::from_secs(u64::from(
                            config.smart.interval_seconds,
                        )))
                    {
                        self.sweep(state, &config, config.smart.batch_size, true)
                            .await;
                    }
                }
            }
        })
    }
}

fn no_project() -> WitnessError {
    WitnessError::Project("no project is open".into())
}

fn clip_note(note: &str) -> String {
    note.chars().take(MAX_NOTE_CHARS).collect()
}

async fn with_db<T, F>(state: &AppState, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Database) -> Result<T> + Send + 'static,
{
    let guard = state.database_reader.acquire().await;
    tokio::task::spawn_blocking(move || {
        let database = guard.as_ref().ok_or_else(no_project)?;
        work(database)
    })
    .await
    .map_err(|error| invalid(format!("JScout database task failed: {error}")))?
}

async fn with_db_write<T, F>(state: &AppState, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Database) -> Result<T> + Send + 'static,
{
    let _save_guard = state.project_save_lock.lock().await;
    let database = state.database.clone();
    tokio::task::spawn_blocking(move || {
        let mut guard = database.blocking_lock();
        let database = guard.as_mut().ok_or_else(no_project)?;
        work(database)
    })
    .await
    .map_err(|error| invalid(format!("JScout database task failed: {error}")))?
}

async fn scope_hosts(state: &AppState) -> Result<Option<Vec<String>>> {
    if state.scope.is_empty().await {
        return Ok(None);
    }
    let hosts = match with_db(state, |db| db.jscout_distinct_hosts()).await {
        Ok(hosts) => hosts,
        Err(WitnessError::Project(_)) => return Ok(Some(Vec::new())),
        Err(error) => return Err(error),
    };
    let mut allowed = Vec::with_capacity(hosts.len());
    for host in hosts {
        if state.scope.is_in_scope(&host).await {
            allowed.push(host);
        }
    }
    Ok(Some(allowed))
}

fn requests_per_minute(samples: &VecDeque<(Instant, u64)>) -> u32 {
    let (Some(&(first_at, first)), Some(&(last_at, last))) = (samples.front(), samples.back())
    else {
        return 0;
    };
    let span = last_at.duration_since(first_at);
    if span < MIN_RATE_SPAN {
        return 0;
    }
    let rate = last.saturating_sub(first) as f64 * 60.0 / span.as_secs_f64();
    rate.round().min(f64::from(u32::MAX)) as u32
}

fn pause_reason(
    requests_per_minute: u32,
    memory_mb: Option<u64>,
    smart: &SmartConfig,
) -> Option<&'static str> {
    if requests_per_minute > smart.pause_above_requests_per_minute {
        Some("traffic")
    } else if memory_mb.is_some_and(|used| used > u64::from(smart.pause_above_memory_mb)) {
        Some("memory")
    } else {
        None
    }
}

fn looks_binary(body: &[u8]) -> bool {
    body.iter().take(BINARY_SNIFF_BYTES).any(|byte| *byte == 0)
}

fn decode_body(headers: &[u8], body: Vec<u8>) -> Vec<u8> {
    let mut raw = Vec::with_capacity(headers.len() + body.len());
    raw.extend_from_slice(headers);
    raw.extend_from_slice(&body);
    match parse_response(&raw) {
        Ok(Some((response, _))) => match decompress_response(response) {
            Ok(response) => response.into_body(),
            Err(_) => body,
        },
        _ => body,
    }
}

fn to_new_finding(finding: Finding) -> NewFinding {
    NewFinding {
        kind: finding.kind.as_str().to_string(),
        label: finding.label,
        value: finding.value,
        context: finding.context,
        line: finding.line,
        severity: finding.severity.as_str().to_string(),
    }
}

fn analyze(meta: &JscoutExchangeMeta, targets: &ScanTargets, max_bytes: u64) -> Analysis {
    let limit_kb = max_bytes / 1024;
    if u64::try_from(meta.size).unwrap_or(0) > max_bytes {
        return Analysis::skipped(format!("response is larger than the {limit_kb} KB limit"));
    }
    match std::fs::metadata(&meta.body_path) {
        Ok(file) if file.len() > max_bytes => {
            return Analysis::skipped(format!("response is larger than the {limit_kb} KB limit"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Analysis::skipped("response body file is missing");
        }
        Err(error) => return Analysis::failed(format!("cannot read response body: {error}")),
    }
    let stored = match std::fs::read(&meta.body_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Analysis::skipped("response body file is missing");
        }
        Err(error) => return Analysis::failed(format!("cannot read response body: {error}")),
    };

    let body = decode_body(&meta.headers, stored);
    if body.len() as u64 > max_bytes.saturating_mul(DECOMPRESSED_LIMIT_FACTOR) {
        return Analysis::skipped("decoded response is too large to scan");
    }
    if looks_binary(&body) {
        return Analysis::skipped("binary content");
    }

    let text = String::from_utf8_lossy(&body);
    let headers = String::from_utf8_lossy(&meta.headers);
    let report = scanner::scan(
        &ScanInput {
            path: &meta.path,
            mime_type: &meta.mime_type,
            response_headers: &headers,
            body: &text,
        },
        targets,
    );
    Analysis {
        outcome: ScanOutcome::Scanned,
        note: if report.truncated {
            "some findings were dropped (per-type limit reached)".to_string()
        } else {
            String::new()
        },
        findings: report.findings.into_iter().map(to_new_finding).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod jscout_config {
        use super::*;

        fn with_field(path: &[&str], value: u32) -> Value {
            let mut config = json!({});
            let mut target = &mut config;
            for segment in &path[..path.len() - 1] {
                target = &mut target[*segment];
            }
            target[path[path.len() - 1]] = json!(value);
            config
        }

        const LIMITS: [(&[&str], u32, u32); 5] = [
            (&["smart", "intervalSeconds"], 2, 3_600),
            (&["smart", "batchSize"], 1, 100),
            (&["smart", "pauseAboveRequestsPerMinute"], 1, 100_000),
            (&["smart", "pauseAboveMemoryMb"], 128, 65_536),
            (&["maxBodyKb"], 64, 102_400),
        ];

        #[test]
        fn uses_the_defaults_when_no_configuration_is_stored() {
            assert_eq!(
                JscoutConfig::from_value(Value::Null).ok(),
                Some(JscoutConfig::default())
            );
        }

        #[test]
        fn fills_omitted_fields_from_the_defaults() {
            let config = JscoutConfig::from_value(json!({
                "scanWhen": "smart",
                "smart": { "batchSize": 20 }
            }))
            .expect("valid configuration");

            assert_eq!(
                config.smart,
                SmartConfig {
                    batch_size: 20,
                    ..SmartConfig::default()
                }
            );
        }

        #[test]
        fn rejects_a_configuration_with_nothing_selected_to_scan() {
            let nothing = ScanTargets {
                endpoints: false,
                secrets: false,
                keys: false,
                forms: false,
                file_uploads: false,
                source_maps: false,
                risky_sinks: false,
            };

            let result = JscoutConfig::from_value(json!({ "scanFor": nothing }));

            assert!(result.is_err());
        }

        #[test]
        fn accepts_each_limit_at_its_bounds() {
            for (path, min, max) in LIMITS {
                for value in [min, max] {
                    let result = JscoutConfig::from_value(with_field(path, value));

                    assert!(result.is_ok(), "{} = {value}", path.join("."));
                }
            }
        }

        #[test]
        fn rejects_each_limit_one_past_its_bounds() {
            for (path, min, max) in LIMITS {
                for value in [min - 1, max + 1] {
                    let result = JscoutConfig::from_value(with_field(path, value));

                    assert!(result.is_err(), "{} = {value}", path.join("."));
                }
            }
        }

        #[test]
        fn rejects_an_unknown_scan_mode() {
            assert!(JscoutConfig::from_value(json!({ "scanWhen": "hourly" })).is_err());
        }
    }

    mod analyze {
        use std::io::Write;

        use flate2::{write::GzEncoder, Compression};
        use tempfile::TempDir;

        use super::*;

        const SCRIPT: &str = r#"export const loadOrders = () => fetch("/api/v2/orders");"#;
        const LIMIT: u64 = 64 * 1024;

        fn stored_exchange(dir: &TempDir, headers: &str, body: &[u8]) -> JscoutExchangeMeta {
            let body_path = dir.path().join("response.body");
            std::fs::write(&body_path, body).expect("write response body");
            JscoutExchangeMeta {
                path: "/assets/app.js".into(),
                mime_type: "application/javascript".into(),
                headers: headers.as_bytes().to_vec(),
                body_path,
                size: i64::try_from(body.len()).expect("body size fits in i64"),
            }
        }

        fn plain_headers(body: &[u8]) -> String {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
        }

        fn gzip(body: &[u8]) -> Vec<u8> {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(body).expect("compress body");
            encoder.finish().expect("finish gzip stream")
        }

        fn endpoint_values(analysis: &Analysis) -> Vec<&str> {
            analysis
                .findings
                .iter()
                .filter(|finding| finding.kind == "endpoint")
                .map(|finding| finding.value.as_str())
                .collect()
        }

        #[test]
        fn records_findings_from_a_plain_response() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let body = SCRIPT.as_bytes();
            let exchange = stored_exchange(&dir, &plain_headers(body), body);

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(analysis.outcome, ScanOutcome::Scanned);
            assert_eq!(endpoint_values(&analysis), ["/api/v2/orders"]);
        }

        #[test]
        fn decompresses_a_gzip_response_before_scanning() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let body = gzip(SCRIPT.as_bytes());
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let exchange = stored_exchange(&dir, &headers, &body);

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(endpoint_values(&analysis), ["/api/v2/orders"]);
        }

        #[test]
        fn scans_the_stored_bytes_when_the_headers_do_not_describe_them() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let headers = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            let exchange = stored_exchange(&dir, headers, SCRIPT.as_bytes());

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(endpoint_values(&analysis), ["/api/v2/orders"]);
        }

        #[test]
        fn limits_scanning_to_responses_within_the_size_limit() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let body = SCRIPT.as_bytes();
            let exchange = stored_exchange(&dir, &plain_headers(body), body);
            let exact = body.len() as u64;

            assert_eq!(
                analyze(&exchange, &ScanTargets::default(), exact).outcome,
                ScanOutcome::Scanned
            );
            assert_eq!(
                analyze(&exchange, &ScanTargets::default(), exact - 1).outcome,
                ScanOutcome::Skipped
            );
        }

        #[test]
        fn checks_the_stored_file_size_as_well_as_the_recorded_size() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let body = vec![b' '; LIMIT as usize + 1];
            let exchange = JscoutExchangeMeta {
                size: 0,
                ..stored_exchange(&dir, &plain_headers(&body), &body)
            };

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(analysis.outcome, ScanOutcome::Skipped);
        }

        #[test]
        fn skips_a_compressed_response_that_expands_far_past_the_limit() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let expanded = SCRIPT.repeat(LIMIT as usize);
            let body = gzip(expanded.as_bytes());
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let exchange = stored_exchange(&dir, &headers, &body);
            assert!(
                (body.len() as u64) < LIMIT,
                "only the decoded body may exceed the limit"
            );

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(analysis.outcome, ScanOutcome::Skipped);
        }

        #[test]
        fn skips_binary_content() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            // The header of a WebAssembly module, which starts with a NUL byte.
            let body = b"\0asm\x01\0\0\0";
            let exchange = stored_exchange(&dir, &plain_headers(body), body);

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(analysis.outcome, ScanOutcome::Skipped);
        }

        #[test]
        fn skips_an_exchange_whose_body_file_is_missing() {
            let dir = tempfile::tempdir().expect("create temporary directory");
            let exchange = JscoutExchangeMeta {
                body_path: dir.path().join("deleted.body"),
                ..stored_exchange(&dir, "HTTP/1.1 200 OK\r\n\r\n", SCRIPT.as_bytes())
            };

            let analysis = analyze(&exchange, &ScanTargets::default(), LIMIT);

            assert_eq!(analysis.outcome, ScanOutcome::Skipped);
        }
    }

    mod pause_reason {
        use super::*;

        #[test]
        fn pauses_only_when_traffic_exceeds_the_threshold() {
            let smart = SmartConfig::default();
            let threshold = smart.pause_above_requests_per_minute;

            assert_eq!(pause_reason(threshold, None, &smart), None);
            assert_eq!(pause_reason(threshold + 1, None, &smart), Some("traffic"));
        }

        #[test]
        fn pauses_only_when_memory_use_exceeds_the_threshold() {
            let smart = SmartConfig::default();
            let threshold = u64::from(smart.pause_above_memory_mb);

            assert_eq!(pause_reason(0, Some(threshold), &smart), None);
            assert_eq!(pause_reason(0, Some(threshold + 1), &smart), Some("memory"));
        }
    }

    mod start_scan {
        use super::*;
        use crate::test_support::temp_database;

        async fn enable(state: &AppState) {
            state
                .settings
                .write()
                .await
                .plugins
                .enabled
                .insert(ID.into(), true);
        }

        #[tokio::test]
        async fn refuses_to_start_while_jscout_is_disabled() {
            let state = AppState::new();
            let (_dir, database) = temp_database();
            *state.database.lock().await = Some(database);

            let result = state.plugins.jscout().start_scan(&state, None).await;

            assert!(result.is_err());
        }

        #[tokio::test]
        async fn refuses_to_start_without_an_open_project() {
            let state = AppState::new();
            enable(&state).await;

            let result = state.plugins.jscout().start_scan(&state, None).await;

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[tokio::test]
        async fn refuses_a_selection_larger_than_the_job_limit() {
            let state = AppState::new();
            enable(&state).await;
            let (_dir, database) = temp_database();
            *state.database.lock().await = Some(database);
            let ids = (0..=MAX_JOB_IDS)
                .map(|index| format!("exchange-{index}"))
                .collect();

            let result = state.plugins.jscout().start_scan(&state, Some(ids)).await;

            assert!(result.is_err());
        }
    }
}
