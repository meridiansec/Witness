use std::{
    fs,
    path::{Path, PathBuf},
};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::{Result, WitnessError},
    history::HistoryEntry,
    scope::{ScopeEntry, ScopeSnapshot},
};

pub mod artifacts;
pub mod flows;
pub mod forge_chats;
pub mod fuzz_results;
pub mod history_query;
pub mod jscout;
pub mod readers;
pub mod replay_history;
pub mod replay_tabs;
pub mod slices;

pub use history_query::{
    HistoryCount, HistoryDeleteResult, HistoryEndpoint, HistoryEndpointPage, HistoryExportResult,
    HistoryNeighbors, HistoryPage, HistorySummary,
};
pub use readers::{DatabaseReaders, ReaderGuard};

const DATABASE_NAME: &str = "witness.sqlite3";
const CURRENT_SCHEMA_VERSION: i64 = REPLAY_TAB_CONTENT_SCHEMA_VERSION;
const FORGE_CHATS_SCHEMA_VERSION: i64 = 13;
const REPLAY_TAB_CONTENT_SCHEMA_VERSION: i64 = 15;

const MIGRATION_1: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hosts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host TEXT NOT NULL UNIQUE,
    ip TEXT
);
CREATE TABLE IF NOT EXISTS requests (
    id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    method TEXT NOT NULL,
    host TEXT NOT NULL,
    path TEXT NOT NULL,
    ip TEXT,
    timestamp TEXT NOT NULL,
    headers BLOB NOT NULL,
    body_path TEXT NOT NULL,
    scoped INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS responses (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL UNIQUE REFERENCES requests(id) ON DELETE CASCADE,
    status INTEGER NOT NULL,
    mime_type TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    size INTEGER NOT NULL,
    headers BLOB NOT NULL,
    body_path TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS scope (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pattern TEXT NOT NULL UNIQUE,
    is_regex INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS notes (
    id TEXT PRIMARY KEY,
    request_id TEXT REFERENCES requests(id) ON DELETE CASCADE,
    content TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_requests_host ON requests(host);
CREATE INDEX IF NOT EXISTS idx_requests_url ON requests(url);
CREATE INDEX IF NOT EXISTS idx_requests_timestamp ON requests(timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_requests_method ON requests(method);
CREATE INDEX IF NOT EXISTS idx_responses_status ON responses(status);
"#;

const MIGRATION_2: &str = r#"
CREATE TABLE IF NOT EXISTS organizer_folders (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    parent_id TEXT REFERENCES organizer_folders(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS organizer_items (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    folder_id TEXT REFERENCES organizer_folders(id) ON DELETE SET NULL,
    request BLOB NOT NULL,
    response BLOB NOT NULL,
    tls INTEGER NOT NULL DEFAULT 1,
    source TEXT NOT NULL,
    method TEXT NOT NULL,
    host TEXT NOT NULL,
    path TEXT NOT NULL,
    status INTEGER,
    notes TEXT NOT NULL DEFAULT '',
    tags TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_organizer_folders_parent ON organizer_folders(parent_id);
CREATE INDEX IF NOT EXISTS idx_organizer_items_folder ON organizer_items(folder_id);
CREATE INDEX IF NOT EXISTS idx_organizer_items_updated ON organizer_items(updated_at DESC);
"#;

const MIGRATION_3: &str = r#"
CREATE TABLE scope_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pattern TEXT NOT NULL,
    is_regex INTEGER NOT NULL DEFAULT 0,
    include_subdomains INTEGER NOT NULL DEFAULT 0,
    is_in_scope INTEGER NOT NULL DEFAULT 1,
    UNIQUE(pattern, is_regex, include_subdomains, is_in_scope)
);
INSERT INTO scope_new (id, pattern, is_regex, include_subdomains, is_in_scope)
SELECT id, pattern, is_regex, 1, 1 FROM scope;
DROP TABLE scope;
ALTER TABLE scope_new RENAME TO scope;
DELETE FROM settings WHERE key='scope_enabled';
"#;

const MIGRATION_4: &str = r#"
CREATE TABLE IF NOT EXISTS identity_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    injection_type TEXT NOT NULL CHECK(injection_type IN ('cookie', 'header', 'queryParameter')),
    injection_key TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS identities (
    id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL REFERENCES identity_groups(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    color TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    auth_value TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_identities_group ON identities(group_id);
CREATE INDEX IF NOT EXISTS idx_identity_groups_name ON identity_groups(name COLLATE NOCASE);
"#;

const MIGRATION_5: &str = r#"
ALTER TABLE organizer_items ADD COLUMN stage_id TEXT;
CREATE INDEX IF NOT EXISTS idx_organizer_items_stage ON organizer_items(stage_id);
"#;

const MIGRATION_6: &str = r#"
CREATE TABLE IF NOT EXISTS fuzz_scans (
    id TEXT PRIMARY KEY,
    source_tab_id INTEGER NOT NULL,
    name TEXT NOT NULL CHECK(length(trim(name)) > 0),
    started_at TEXT NOT NULL,
    completed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_fuzz_scans_source_tab ON fuzz_scans(source_tab_id);
CREATE INDEX IF NOT EXISTS idx_fuzz_scans_started ON fuzz_scans(started_at DESC);
"#;

const MIGRATION_7: &str = r#"
CREATE TABLE IF NOT EXISTS jscout_scans (
    request_id TEXT PRIMARY KEY REFERENCES requests(id) ON DELETE CASCADE,
    scanned_at TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome IN ('scanned', 'skipped', 'error')),
    note TEXT NOT NULL DEFAULT '',
    targets TEXT NOT NULL DEFAULT '',
    finding_count INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_jscout_scans_outcome ON jscout_scans(outcome);
CREATE TABLE IF NOT EXISTS jscout_findings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id TEXT NOT NULL REFERENCES jscout_scans(request_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    label TEXT NOT NULL DEFAULT '',
    value TEXT NOT NULL,
    context TEXT NOT NULL DEFAULT '',
    line INTEGER NOT NULL DEFAULT 0,
    severity TEXT NOT NULL DEFAULT 'info',
    found_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_jscout_findings_request ON jscout_findings(request_id);
CREATE INDEX IF NOT EXISTS idx_jscout_findings_kind ON jscout_findings(kind);
"#;

const MIGRATION_8: &str = r#"
CREATE TABLE IF NOT EXISTS flows (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK(length(trim(name)) > 0),
    description TEXT NOT NULL DEFAULT '',
    step_count INTEGER NOT NULL DEFAULT 0,
    doc TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS flow_runs (
    id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    doc TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_flow_runs_flow ON flow_runs(flow_id, started_at DESC);
"#;

const MIGRATION_9: &str = r#"
CREATE TABLE IF NOT EXISTS slices (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0, 1)),
    clauses TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS request_slice_tags (
    request_id TEXT NOT NULL REFERENCES requests(id) ON DELETE CASCADE,
    slice_id TEXT NOT NULL REFERENCES slices(id) ON DELETE CASCADE,
    PRIMARY KEY (request_id, slice_id)
);
CREATE INDEX IF NOT EXISTS idx_request_slice_tags_slice ON request_slice_tags(slice_id);
"#;

const REPLAY_SEND_HISTORY_SCHEMA_VERSION: i64 = 12;

const MIGRATION_REPLAY_SEND_HISTORY: &str = r#"
CREATE TABLE IF NOT EXISTS replay_send_history (
    tab_key TEXT NOT NULL,
    idx INTEGER NOT NULL,
    request BLOB NOT NULL,
    response BLOB NOT NULL,
    identity_responses TEXT NOT NULL DEFAULT '[]',
    active_identity_response_id TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (tab_key, idx)
);
"#;

const MIGRATION_11: &str = r#"
ALTER TABLE organizer_items ADD COLUMN history_id TEXT;
CREATE INDEX IF NOT EXISTS idx_organizer_items_history ON organizer_items(history_id);
"#;

const FUZZ_RESULTS_VERSION: i64 = 14;
const MIGRATION_FUZZ_RESULTS: &str = r#"
CREATE TABLE IF NOT EXISTS fuzz_results (
    scan_id TEXT NOT NULL,
    id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    position INTEGER,
    payload_index INTEGER,
    payload TEXT NOT NULL,
    payloads TEXT NOT NULL,
    modified_ranges TEXT NOT NULL,
    status INTEGER,
    length INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    error TEXT NOT NULL,
    request BLOB NOT NULL,
    response BLOB NOT NULL,
    PRIMARY KEY (scan_id, id)
);
CREATE INDEX IF NOT EXISTS idx_fuzz_results_scan_sequence ON fuzz_results(scan_id, sequence);
"#;

const MIGRATION_10: &str = r#"
CREATE TABLE IF NOT EXISTS artifact_folders (
    id TEXT PRIMARY KEY,
    parent_id TEXT REFERENCES artifact_folders(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL,
    created_by_kind TEXT NOT NULL CHECK(created_by_kind IN ('user', 'chat')),
    created_by_chat_id TEXT
);
CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES artifact_folders(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    body TEXT NOT NULL,
    tags TEXT NOT NULL,
    created_at TEXT NOT NULL,
    created_by_kind TEXT NOT NULL CHECK(created_by_kind IN ('user', 'chat')),
    created_by_chat_id TEXT,
    updated_at TEXT NOT NULL,
    updated_by_kind TEXT NOT NULL CHECK(updated_by_kind IN ('user', 'chat')),
    updated_by_chat_id TEXT
);
CREATE INDEX IF NOT EXISTS idx_artifacts_folder ON artifacts(folder_id);
CREATE INDEX IF NOT EXISTS idx_artifact_folders_parent ON artifact_folders(parent_id);
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerFolder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerItem {
    pub id: String,
    pub title: String,
    pub folder_id: Option<String>,
    #[serde(default)]
    pub stage_id: Option<String>,
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
    pub tls: bool,
    pub source: String,
    pub method: String,
    pub host: String,
    pub path: String,
    pub status: Option<u16>,
    pub notes: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub history_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerItemInput {
    pub title: String,
    pub folder_id: Option<String>,
    #[serde(default)]
    pub stage_id: Option<String>,
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(default, with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
    #[serde(default = "default_true")]
    pub tls: bool,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub history_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerItemsPatch {
    pub ids: Vec<String>,
    #[serde(default)]
    pub set_folder: bool,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub set_stage: bool,
    #[serde(default)]
    pub stage_id: Option<String>,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub notes_mode: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerItemMetadata {
    pub id: String,
    pub title: String,
    pub folder_id: Option<String>,
    pub stage_id: Option<String>,
    pub tags: Vec<String>,
    pub notes: String,
    pub history_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerPatchResult {
    pub updated: Vec<OrganizerItemMetadata>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerHistoryLink {
    pub history_id: String,
    pub item_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerBundle {
    pub version: u8,
    #[serde(default)]
    pub folders: Vec<OrganizerFolder>,
    #[serde(default)]
    pub items: Vec<OrganizerItem>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum IdentityInjectionType {
    Cookie,
    Header,
    QueryParameter,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityGroup {
    pub id: String,
    pub name: String,
    pub description: String,
    pub injection_type: IdentityInjectionType,
    pub injection_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityGroupInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub injection_type: IdentityInjectionType,
    pub injection_key: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: String,
    pub group_id: String,
    pub name: String,
    pub color: String,
    pub notes: String,
    pub auth_value: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Identity")
            .field("id", &self.id)
            .field("group_id", &self.group_id)
            .field("name", &self.name)
            .field("color", &self.color)
            .field("notes", &self.notes)
            .field("auth_value", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityInput {
    pub group_id: String,
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub auth_value: String,
}

impl std::fmt::Debug for IdentityInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IdentityInput")
            .field("group_id", &self.group_id)
            .field("name", &self.name)
            .field("color", &self.color)
            .field("notes", &self.notes)
            .field("auth_value", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityBundle {
    pub version: u8,
    #[serde(default)]
    pub groups: Vec<IdentityGroup>,
    #[serde(default)]
    pub identities: Vec<Identity>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityInjectionDescriptor {
    pub injection_type: IdentityInjectionType,
    pub injection_key: String,
    pub auth_value: String,
}

impl std::fmt::Debug for IdentityInjectionDescriptor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IdentityInjectionDescriptor")
            .field("injection_type", &self.injection_type)
            .field("injection_key", &self.injection_key)
            .field("auth_value", &"[REDACTED]")
            .finish()
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestMeta {
    pub id: String,
    pub url: String,
    pub method: String,
    pub host: String,
    pub path: String,
    pub ip: Option<String>,
    pub timestamp: String,
    pub headers: Vec<u8>,
    pub body_path: PathBuf,
    pub scoped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseMeta {
    pub id: String,
    pub request_id: String,
    pub status: u16,
    pub mime_type: String,
    pub duration_ms: u64,
    pub size: usize,
    pub headers: Vec<u8>,
    pub body_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FuzzScanRecord {
    pub id: String,
    pub source_tab_id: i64,
    pub name: String,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct HistoryFilter {
    pub method: Option<String>,
    pub methods: Vec<String>,
    pub host: Option<String>,
    pub exact_host: bool,
    pub path: Option<String>,
    pub path_prefix: Option<String>,
    pub path_exact: Option<String>,
    pub extensions: Vec<String>,
    pub exclude_extensions: Vec<String>,
    pub status_min: Option<u16>,
    pub status_max: Option<u16>,
    pub statuses: Vec<u16>,
    pub mime_type: Option<String>,
    pub min_length: Option<i64>,
    pub max_length: Option<i64>,
    pub min_duration: Option<i64>,
    pub max_duration: Option<i64>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub search: Option<String>,
    pub search_in: Vec<String>,
    pub in_scope_only: bool,
    pub sort_by: Option<String>,
    pub sort_descending: bool,
    pub slice: Option<String>,
    pub slices: Vec<String>,
    pub slice_mode: Option<String>,
    pub host_mode: Option<String>,
    pub header: Option<HistoryHeaderFilter>,
    pub substring: Option<HistorySubstringFilter>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryHeaderFilter {
    pub name: String,
    pub value: Option<String>,
    pub side: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistorySubstringFilter {
    pub value: String,
    pub side: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDetail {
    pub entry: HistoryEntry,
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub enum BodyKind {
    Request,
    Response,
}

pub struct BodyStore {
    project_path: PathBuf,
}

impl BodyStore {
    pub fn new(project_path: impl Into<PathBuf>) -> Result<Self> {
        let project_path = project_path.into();
        fs::create_dir_all(project_path.join("bodies/requests"))?;
        fs::create_dir_all(project_path.join("bodies/responses"))?;
        Ok(Self { project_path })
    }

    pub fn path(&self, kind: BodyKind, id: &str) -> PathBuf {
        let directory = match kind {
            BodyKind::Request => "requests",
            BodyKind::Response => "responses",
        };
        self.project_path
            .join("bodies")
            .join(directory)
            .join(format!("{id}.bin"))
    }

    pub fn write_body(&self, kind: BodyKind, id: &str, bytes: &[u8]) -> Result<PathBuf> {
        let path = self.path(kind, id);
        fs::write(&path, bytes)?;
        Ok(path)
    }

    pub fn read_body(&self, kind: BodyKind, id: &str) -> Result<Vec<u8>> {
        Ok(fs::read(self.path(kind, id))?)
    }

    pub fn delete_body(&self, kind: BodyKind, id: &str) -> Result<()> {
        let path = self.path(kind, id);
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

pub struct Database {
    pub(in crate::database) connection: Connection,
    pub(in crate::database) project_path: PathBuf,
    pub(in crate::database) bodies: BodyStore,
}

impl Database {
    pub fn open(project_path: impl Into<PathBuf>) -> Result<Self> {
        let project_path = project_path.into();
        fs::create_dir_all(&project_path)?;
        let connection = Connection::open(project_path.join(DATABASE_NAME))?;
        connection.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;",
        )?;
        let mut database = Self {
            connection,
            bodies: BodyStore::new(&project_path)?,
            project_path,
        };
        database.run_migrations()?;
        database.clear_artifact_locks();
        Ok(database)
    }

    pub fn open_read(project_path: impl Into<PathBuf>) -> Result<Self> {
        let project_path = project_path.into();
        let connection = Connection::open_with_flags(
            project_path.join(DATABASE_NAME),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        connection.execute_batch("PRAGMA query_only=ON;")?;
        Ok(Self {
            connection,
            bodies: BodyStore::new(&project_path)?,
            project_path,
        })
    }

    pub fn open_reader(project_path: impl Into<PathBuf>) -> Result<Self> {
        let project_path = project_path.into();
        let connection = Connection::open_with_flags(
            project_path.join(DATABASE_NAME),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA query_only=ON;")?;
        Ok(Self {
            connection,
            bodies: BodyStore::new(&project_path)?,
            project_path,
        })
    }

    fn run_migrations(&mut self) -> Result<()> {
        let version: i64 = self
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > CURRENT_SCHEMA_VERSION {
            return Err(WitnessError::Project(format!(
                "This project was created by a newer version of Witness (schema {version}); update Witness to open it."
            )));
        }
        if version < 1 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_1)?;
            transaction.pragma_update(None, "user_version", 1)?;
            transaction.commit()?;
        }
        if version < 2 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_2)?;
            transaction.pragma_update(None, "user_version", 2)?;
            transaction.commit()?;
        }
        if version < 3 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_3)?;
            transaction.pragma_update(None, "user_version", 3)?;
            transaction.commit()?;
        }
        if version < 4 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_4)?;
            transaction.pragma_update(None, "user_version", 4)?;
            transaction.commit()?;
        }
        if version < 5 {
            let organizer_items_exists: bool = self.connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='organizer_items')",
                [],
                |row| row.get(0),
            )?;
            let organizer_items_has_stage = if organizer_items_exists {
                self.connection.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('organizer_items') WHERE name='stage_id'",
                    [],
                    |row| row.get::<_, i64>(0),
                )? > 0
            } else {
                false
            };
            let transaction = self.connection.transaction()?;
            if !organizer_items_exists {
                transaction.execute_batch(MIGRATION_2)?;
            }
            if !organizer_items_has_stage {
                transaction.execute_batch(MIGRATION_5)?;
            } else {
                transaction.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_organizer_items_stage ON organizer_items(stage_id);",
                )?;
            }
            transaction.pragma_update(None, "user_version", 5)?;
            transaction.commit()?;
        }
        if version < 6 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_6)?;
            transaction.pragma_update(None, "user_version", 6)?;
            transaction.commit()?;
        }
        if version < 7 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_7)?;
            transaction.pragma_update(None, "user_version", 7)?;
            transaction.commit()?;
        }
        if version < 8 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_8)?;
            transaction.pragma_update(None, "user_version", 8)?;
            transaction.commit()?;
        }
        if version < 9 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_9)?;
            transaction.pragma_update(None, "user_version", 9)?;
            transaction.commit()?;
        }
        if version < 10 {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_10)?;
            transaction.pragma_update(None, "user_version", 10)?;
            transaction.commit()?;
        }
        if version < 11 {
            let has_history_id: bool = self.connection.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('organizer_items') WHERE name='history_id'",
                [],
                |row| row.get::<_, i64>(0),
            )? > 0;
            let transaction = self.connection.transaction()?;
            if !has_history_id {
                transaction.execute_batch(MIGRATION_11)?;
            } else {
                transaction.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_organizer_items_history ON organizer_items(history_id);",
                )?;
            }
            transaction.pragma_update(None, "user_version", 11)?;
            transaction.commit()?;
        }
        if version < REPLAY_SEND_HISTORY_SCHEMA_VERSION {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_REPLAY_SEND_HISTORY)?;
            transaction.pragma_update(None, "user_version", REPLAY_SEND_HISTORY_SCHEMA_VERSION)?;
            transaction.commit()?;
        }
        if version < FORGE_CHATS_SCHEMA_VERSION {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(forge_chats::MIGRATION_FORGE_CHATS)?;
            transaction.pragma_update(None, "user_version", FORGE_CHATS_SCHEMA_VERSION)?;
            transaction.commit()?;
        }
        if version < FUZZ_RESULTS_VERSION {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(MIGRATION_FUZZ_RESULTS)?;
            transaction.pragma_update(None, "user_version", FUZZ_RESULTS_VERSION)?;
            transaction.commit()?;
        }
        if version < REPLAY_TAB_CONTENT_SCHEMA_VERSION {
            let transaction = self.connection.transaction()?;
            transaction.execute_batch(replay_tabs::MIGRATION_REPLAY_TAB_CONTENT)?;
            transaction.pragma_update(None, "user_version", REPLAY_TAB_CONTENT_SCHEMA_VERSION)?;
            transaction.commit()?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub fn register_project(&self, name: &str) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339();
        self.connection.execute(
            "INSERT INTO projects (id, name, path, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(path) DO UPDATE SET name=excluded.name, updated_at=excluded.updated_at",
            params![
                Uuid::new_v4().to_string(),
                name,
                self.project_path.display().to_string(),
                now
            ],
        )?;
        Ok(())
    }

    pub fn rebase_body_paths_to_project(&self) -> Result<()> {
        let request_paths = self
            .connection
            .prepare("SELECT id, body_path FROM requests")?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let response_paths = self
            .connection
            .prepare("SELECT id, body_path FROM responses")?
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let transaction = self.connection.unchecked_transaction()?;
        let request_root = self
            .project_path
            .join("bodies/requests")
            .display()
            .to_string();
        for (id, path) in request_paths {
            let filename = Path::new(&path)
                .file_name()
                .ok_or_else(|| WitnessError::Database(rusqlite::Error::InvalidQuery))?
                .to_owned();
            transaction.execute(
                "UPDATE requests SET body_path=?2 WHERE id=?1",
                params![
                    id,
                    Path::new(&request_root)
                        .join(filename)
                        .display()
                        .to_string()
                ],
            )?;
        }
        let response_root = self
            .project_path
            .join("bodies/responses")
            .display()
            .to_string();
        for (id, path) in response_paths {
            let filename = Path::new(&path)
                .file_name()
                .ok_or_else(|| WitnessError::Database(rusqlite::Error::InvalidQuery))?
                .to_owned();
            transaction.execute(
                "UPDATE responses SET body_path=?2 WHERE id=?1",
                params![
                    id,
                    Path::new(&response_root)
                        .join(filename)
                        .display()
                        .to_string()
                ],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn insert_exchange(
        &mut self,
        request: &RequestMeta,
        response: &ResponseMeta,
    ) -> Result<()> {
        self.insert_exchange_tagged(request, response, &[])?;
        Ok(())
    }

    pub fn insert_exchange_tagged(
        &mut self,
        request: &RequestMeta,
        response: &ResponseMeta,
        slice_ids: &[String],
    ) -> Result<Vec<String>> {
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT OR IGNORE INTO hosts (host, ip) VALUES (?1, ?2)",
            params![request.host, request.ip],
        )?;
        transaction.execute(
            "INSERT INTO requests
             (id, url, method, host, path, ip, timestamp, headers, body_path, scoped)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                request.id,
                request.url,
                request.method,
                request.host,
                request.path,
                request.ip,
                request.timestamp,
                request.headers,
                request.body_path.display().to_string(),
                request.scoped,
            ],
        )?;
        transaction.execute(
            "INSERT INTO responses
             (id, request_id, status, mime_type, duration_ms, size, headers, body_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                response.id,
                response.request_id,
                response.status,
                response.mime_type,
                response.duration_ms as i64,
                response.size as i64,
                response.headers,
                response.body_path.display().to_string(),
            ],
        )?;
        let tags = slices::tag_request(&transaction, &request.id, slice_ids)?;
        transaction.commit()?;
        Ok(tags)
    }

    pub fn query_history(
        &self,
        filter: &HistoryFilter,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>> {
        Ok(self.query_history_page(filter, offset, limit)?.entries)
    }

    pub fn get_detail(&self, id: &str) -> Result<Option<HistoryDetail>> {
        let entry = self
            .connection
            .query_row(
                "SELECT q.rowid, q.id, q.url, q.method, q.host, q.path, p.status, p.size, p.mime_type,
                        p.duration_ms, q.timestamp, q.scoped
                 FROM requests q JOIN responses p ON p.request_id=q.id WHERE q.id=?1",
                [id],
                map_history_entry,
            )
            .optional()?;
        let Some(mut entry) = entry else {
            return Ok(None);
        };
        self.attach_slice_tags(std::slice::from_mut(&mut entry))?;
        let bodies: Option<(String, String, Vec<u8>, Vec<u8>)> = self.connection.query_row(
            "SELECT q.body_path, p.body_path, q.headers, p.headers FROM requests q JOIN responses p ON p.request_id=q.id WHERE q.id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).optional()?;
        let Some((request_path, response_path, request_headers, response_headers)) = bodies else {
            return Ok(None);
        };
        let mut request = request_headers;
        request.extend_from_slice(&read_body_file(&request_path)?);
        let mut response = response_headers;
        response.extend_from_slice(&read_body_file(&response_path)?);
        Ok(Some(HistoryDetail {
            entry,
            request,
            response,
        }))
    }

    pub fn delete_exchange(&mut self, id: &str) -> Result<bool> {
        let paths: Option<(String, String)> = self.connection.query_row(
            "SELECT q.body_path, p.body_path FROM requests q LEFT JOIN responses p ON p.request_id=q.id WHERE q.id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let deleted = self
            .connection
            .execute("DELETE FROM requests WHERE id=?1", [id])?
            > 0;
        if let Some((request, response)) = paths {
            let _ = fs::remove_file(request);
            let _ = fs::remove_file(response);
        }
        Ok(deleted)
    }

    pub fn clear_history(&mut self) -> Result<()> {
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM responses", [])?;
        transaction.execute("DELETE FROM requests", [])?;
        transaction.commit()?;
        for directory in ["bodies/requests", "bodies/responses"] {
            let directory = self.project_path.join(directory);
            if directory.exists() {
                for entry in fs::read_dir(directory)?.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        if let Err(error) = fs::remove_file(&path) {
                            tracing::warn!(
                                target: "witness_lib::history",
                                phase = "clear_body_delete_failed",
                                path = %path.display(),
                                error = %error,
                                "history body file could not be deleted while clearing history"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn create_fuzz_scan(
        &self,
        id: &str,
        source_tab_id: i64,
        name: &str,
        started_at: &str,
    ) -> Result<FuzzScanRecord> {
        let name = name.trim();
        if name.is_empty() {
            return Err(WitnessError::Project("scan name is required".into()));
        }
        let now = chrono::Utc::now().to_rfc3339();
        self.connection.execute(
            "INSERT INTO fuzz_scans
             (id, source_tab_id, name, started_at, completed_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)
             ON CONFLICT(id) DO UPDATE SET
                source_tab_id=excluded.source_tab_id,
                name=excluded.name,
                started_at=excluded.started_at,
                updated_at=excluded.updated_at",
            params![id, source_tab_id, name, started_at, now],
        )?;
        self.connection
            .query_row(
                "SELECT id, source_tab_id, name, started_at, completed_at, created_at, updated_at
                 FROM fuzz_scans WHERE id=?1",
                [id],
                |row| {
                    Ok(FuzzScanRecord {
                        id: row.get(0)?,
                        source_tab_id: row.get(1)?,
                        name: row.get(2)?,
                        started_at: row.get(3)?,
                        completed_at: row.get(4)?,
                        created_at: row.get(5)?,
                        updated_at: row.get(6)?,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn complete_fuzz_scan(&self, id: &str, completed_at: &str) -> Result<FuzzScanRecord> {
        let now = chrono::Utc::now().to_rfc3339();
        let updated = self.connection.execute(
            "UPDATE fuzz_scans SET completed_at=?2, updated_at=?3 WHERE id=?1",
            params![id, completed_at, now],
        )?;
        if updated == 0 {
            return Err(WitnessError::Project("fuzz scan was not found".into()));
        }
        self.connection
            .query_row(
                "SELECT id, source_tab_id, name, started_at, completed_at, created_at, updated_at
                 FROM fuzz_scans WHERE id=?1",
                [id],
                |row| {
                    Ok(FuzzScanRecord {
                        id: row.get(0)?,
                        source_tab_id: row.get(1)?,
                        name: row.get(2)?,
                        started_at: row.get(3)?,
                        completed_at: row.get(4)?,
                        created_at: row.get(5)?,
                        updated_at: row.get(6)?,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn prune_history(&mut self, limit: usize) -> Result<usize> {
        let keep_offset = limit.saturating_sub(1) as i64;
        let cutoff: Option<String> = self
            .connection
            .query_row(
                "SELECT timestamp FROM requests ORDER BY timestamp DESC LIMIT 1 OFFSET ?1",
                [keep_offset],
                |row| row.get(0),
            )
            .optional()?;
        let Some(cutoff) = cutoff else {
            return Ok(0);
        };
        let stale: Vec<(String, Option<String>)> = {
            let mut statement = self.connection.prepare(
                "SELECT q.body_path, p.body_path
                 FROM requests q LEFT JOIN responses p ON p.request_id=q.id
                 WHERE q.timestamp < ?1",
            )?;
            let rows = statement
                .query_map([cutoff.as_str()], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };
        if stale.is_empty() {
            return Ok(0);
        }
        let deleted = self.connection.execute(
            "DELETE FROM requests WHERE timestamp < (
                 SELECT timestamp FROM requests ORDER BY timestamp DESC LIMIT 1 OFFSET ?1
             )",
            [keep_offset],
        )?;
        for (request, response) in &stale {
            let _ = fs::remove_file(request);
            if let Some(response) = response {
                let _ = fs::remove_file(response);
            }
        }
        Ok(deleted)
    }

    pub fn load_scope(&self) -> Result<ScopeSnapshot> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, pattern, is_regex, include_subdomains, is_in_scope FROM scope ORDER BY id",
        )?;
        let entries = statement
            .query_map([], |row| {
                Ok(ScopeEntry {
                    id: row.get(0)?,
                    pattern: row.get(1)?,
                    is_regex: row.get(2)?,
                    include_subdomains: row.get(3)?,
                    is_in_scope: row.get(4)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(ScopeSnapshot { entries })
    }

    pub fn add_scope(
        &self,
        pattern: &str,
        is_regex: bool,
        include_subdomains: bool,
        is_in_scope: bool,
    ) -> Result<ScopeEntry> {
        self.connection.execute(
            "INSERT INTO scope (pattern, is_regex, include_subdomains, is_in_scope) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(pattern, is_regex, include_subdomains, is_in_scope) DO NOTHING",
            params![pattern, is_regex, include_subdomains, is_in_scope],
        )?;
        self.connection
            .query_row(
                "SELECT id, pattern, is_regex, include_subdomains, is_in_scope FROM scope
                 WHERE pattern=?1 AND is_regex=?2 AND include_subdomains=?3 AND is_in_scope=?4",
                params![pattern, is_regex, include_subdomains, is_in_scope],
                |row| {
                    Ok(ScopeEntry {
                        id: row.get(0)?,
                        pattern: row.get(1)?,
                        is_regex: row.get(2)?,
                        include_subdomains: row.get(3)?,
                        is_in_scope: row.get(4)?,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn remove_scope(&self, id: i64) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM scope WHERE id=?1", [id])?
            > 0)
    }

    pub fn update_scope(
        &self,
        id: i64,
        pattern: &str,
        is_regex: bool,
        include_subdomains: bool,
        is_in_scope: bool,
    ) -> Result<ScopeEntry> {
        let changed = self.connection.execute(
            "UPDATE scope
             SET pattern=?2, is_regex=?3, include_subdomains=?4, is_in_scope=?5
             WHERE id=?1",
            params![id, pattern, is_regex, include_subdomains, is_in_scope],
        )?;
        if changed == 0 {
            return Err(WitnessError::Other(anyhow::anyhow!(
                "scope entry was not found"
            )));
        }
        self.connection
            .query_row(
                "SELECT id, pattern, is_regex, include_subdomains, is_in_scope
                 FROM scope WHERE id=?1",
                [id],
                |row| {
                    Ok(ScopeEntry {
                        id: row.get(0)?,
                        pattern: row.get(1)?,
                        is_regex: row.get(2)?,
                        include_subdomains: row.get(3)?,
                        is_in_scope: row.get(4)?,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn organizer_snapshot(&self) -> Result<OrganizerBundle> {
        let folders = self.organizer_folders()?;
        let items = {
            let mut statement = self.connection.prepare(
                "SELECT id, title, folder_id, stage_id, request, response, tls, source, method, host,
                        path, status, notes, tags, created_at, updated_at, history_id
                 FROM organizer_items ORDER BY updated_at DESC",
            )?;
            let items = statement
                .query_map([], map_organizer_item)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            items
        };
        Ok(OrganizerBundle {
            version: 1,
            folders,
            items,
        })
    }

    pub fn organizer_summary(&self) -> Result<OrganizerBundle> {
        let folders = self.organizer_folders()?;
        let items = {
            let mut statement = self.connection.prepare(
                "SELECT id, title, folder_id, stage_id, X'' AS request, X'' AS response, tls, source,
                        method, host, path, status, notes, tags, created_at, updated_at, history_id
                 FROM organizer_items ORDER BY updated_at DESC",
            )?;
            let items = statement
                .query_map([], map_organizer_item)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            items
        };
        Ok(OrganizerBundle {
            version: 1,
            folders,
            items,
        })
    }

    pub fn organizer_body_match_ids(&self, needle: &str) -> Result<Vec<String>> {
        let needle = needle.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = self
            .connection
            .prepare("SELECT id, request, response FROM organizer_items")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut ids = Vec::new();
        for row in rows {
            let (id, request, response) = row?;
            let matches = String::from_utf8_lossy(&request)
                .to_lowercase()
                .contains(&needle)
                || String::from_utf8_lossy(&response)
                    .to_lowercase()
                    .contains(&needle);
            if matches {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    fn organizer_folders(&self) -> Result<Vec<OrganizerFolder>> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, parent_id, created_at, updated_at
             FROM organizer_folders ORDER BY lower(name), created_at",
        )?;
        let folders = statement
            .query_map([], |row| {
                Ok(OrganizerFolder {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    parent_id: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(folders)
    }

    pub fn create_organizer_folder(
        &self,
        name: &str,
        parent_id: Option<&str>,
    ) -> Result<OrganizerFolder> {
        let name = name.trim();
        if name.is_empty() {
            return Err(WitnessError::Organizer("folder name is required".into()));
        }
        if self.organizer_parent_depth(parent_id)? >= 4 {
            return Err(WitnessError::Organizer(
                "folders are limited to four levels".into(),
            ));
        }
        let now = chrono::Utc::now().to_rfc3339();
        let folder = OrganizerFolder {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            parent_id: parent_id.map(str::to_owned),
            created_at: now.clone(),
            updated_at: now,
        };
        self.connection.execute(
            "INSERT INTO organizer_folders (id, name, parent_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                folder.id,
                folder.name,
                folder.parent_id,
                folder.created_at,
                folder.updated_at
            ],
        )?;
        Ok(folder)
    }

    pub fn update_organizer_folder(
        &self,
        id: &str,
        name: &str,
        parent_id: Option<&str>,
    ) -> Result<OrganizerFolder> {
        let name = name.trim();
        if name.is_empty() {
            return Err(WitnessError::Organizer("folder name is required".into()));
        }
        if parent_id == Some(id) {
            return Err(WitnessError::Organizer(
                "a folder cannot contain itself".into(),
            ));
        }
        let mut ancestor = parent_id.map(str::to_owned);
        let mut parent_depth = 0;
        while let Some(current) = ancestor {
            if current == id {
                return Err(WitnessError::Organizer(
                    "a folder cannot be moved into its descendant".into(),
                ));
            }
            parent_depth += 1;
            ancestor = self
                .connection
                .query_row(
                    "SELECT parent_id FROM organizer_folders WHERE id=?1",
                    [&current],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
        }
        let subtree_depth = self.organizer_subtree_depth(id)?;
        if parent_depth + subtree_depth > 4 {
            return Err(WitnessError::Organizer(
                "this move would exceed four folder levels".into(),
            ));
        }
        let now = chrono::Utc::now().to_rfc3339();
        let changed = self.connection.execute(
            "UPDATE organizer_folders SET name=?2, parent_id=?3, updated_at=?4 WHERE id=?1",
            params![id, name, parent_id, now],
        )?;
        if changed == 0 {
            return Err(WitnessError::Organizer("folder was not found".into()));
        }
        Ok(self
            .organizer_snapshot()?
            .folders
            .into_iter()
            .find(|folder| folder.id == id)
            .expect("updated folder must exist"))
    }

    pub fn delete_organizer_folder(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM organizer_folders WHERE id=?1", [id])?
            > 0)
    }

    pub fn create_organizer_item(&self, input: &OrganizerItemInput) -> Result<OrganizerItem> {
        let now = chrono::Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        let (method, host, path) = organizer_request_metadata(&input.request);
        let status = organizer_response_status(&input.response);
        let title = input.title.trim().to_owned();
        let tags = normalized_tags(&input.tags);
        let history_id = clean_history_id(input.history_id.as_deref())?;
        self.connection.execute(
            "INSERT INTO organizer_items
             (id, title, folder_id, stage_id, request, response, tls, source, method, host, path,
              status, notes, tags, created_at, updated_at, history_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15, ?16)",
            params![
                id,
                title,
                input.folder_id,
                input.stage_id,
                input.request,
                input.response,
                input.tls,
                input.source,
                method,
                host,
                path,
                status,
                input.notes,
                serde_json::to_string(&tags)?,
                now,
                history_id,
            ],
        )?;
        self.organizer_item(&id)?
            .ok_or_else(|| WitnessError::Organizer("saved item was not found".into()))
    }

    pub fn update_organizer_item(
        &self,
        id: &str,
        input: &OrganizerItemInput,
    ) -> Result<OrganizerItem> {
        let (method, host, path) = organizer_request_metadata(&input.request);
        let status = organizer_response_status(&input.response);
        let title = input.title.trim().to_owned();
        let history_id = clean_history_id(input.history_id.as_deref())?;
        let changed = self.connection.execute(
            "UPDATE organizer_items
             SET title=?2, folder_id=?3, stage_id=?4, request=?5, response=?6, tls=?7, source=?8,
                 method=?9, host=?10, path=?11, status=?12, notes=?13, tags=?14, updated_at=?15,
                 history_id=COALESCE(?16, history_id)
             WHERE id=?1",
            params![
                id,
                title,
                input.folder_id,
                input.stage_id,
                input.request,
                input.response,
                input.tls,
                input.source,
                method,
                host,
                path,
                status,
                input.notes,
                serde_json::to_string(&normalized_tags(&input.tags))?,
                chrono::Utc::now().to_rfc3339(),
                history_id,
            ],
        )?;
        if changed == 0 {
            return Err(WitnessError::Organizer("saved item was not found".into()));
        }
        self.organizer_item(id)?
            .ok_or_else(|| WitnessError::Organizer("saved item was not found".into()))
    }

    pub fn delete_organizer_item(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM organizer_items WHERE id=?1", [id])?
            > 0)
    }

    pub fn patch_organizer_items(
        &self,
        patch: &OrganizerItemsPatch,
    ) -> Result<OrganizerPatchResult> {
        if patch.ids.is_empty() || patch.ids.len() > 500 {
            return Err(WitnessError::Organizer(
                "patch accepts 1 to 500 organizer items".into(),
            ));
        }
        let notes_mode = patch.notes_mode.trim();
        if patch.notes.is_some() && !matches!(notes_mode, "" | "replace" | "append") {
            return Err(WitnessError::Organizer(
                "notesMode must be append or replace".into(),
            ));
        }
        if patch.set_folder {
            if let Some(folder_id) = patch
                .folder_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
            {
                let exists: bool = self.connection.query_row(
                    "SELECT EXISTS(SELECT 1 FROM organizer_folders WHERE id=?1)",
                    [folder_id],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(WitnessError::Organizer("folder was not found".into()));
                }
            }
        }
        let add_tags = normalized_tags(&patch.add_tags);
        let remove_tags = normalized_tags(&patch.remove_tags);
        let transaction = self.connection.unchecked_transaction()?;
        let mut updated = Vec::new();
        let mut missing = Vec::new();
        for id in &patch.ids {
            let current = transaction
                .query_row(
                    "SELECT title, folder_id, stage_id, notes, tags, history_id FROM organizer_items WHERE id=?1",
                    [id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, Option<String>>(5)?,
                        ))
                    },
                )
                .optional()?;
            let Some((title, folder_id, stage_id, notes, tags, history_id)) = current else {
                missing.push(id.clone());
                continue;
            };
            let folder_id = if patch.set_folder {
                patch
                    .folder_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            } else {
                folder_id
            };
            let stage_id = if patch.set_stage {
                patch
                    .stage_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            } else {
                stage_id
            };
            let notes = match &patch.notes {
                Some(next)
                    if notes_mode == "append" && !notes.trim().is_empty() && !next.is_empty() =>
                {
                    format!("{notes}\n{next}")
                }
                Some(next) => next.clone(),
                None => notes,
            };
            let mut tags: Vec<String> = serde_json::from_str(&tags).unwrap_or_default();
            if !remove_tags.is_empty() {
                tags.retain(|tag| {
                    !remove_tags
                        .iter()
                        .any(|removed| removed.eq_ignore_ascii_case(tag))
                });
            }
            tags.extend(add_tags.iter().cloned());
            let tags = normalized_tags(&tags);
            let now = chrono::Utc::now().to_rfc3339();
            transaction.execute(
                "UPDATE organizer_items
                 SET folder_id=?2, stage_id=?3, notes=?4, tags=?5, updated_at=?6
                 WHERE id=?1",
                params![
                    id,
                    folder_id,
                    stage_id,
                    notes,
                    serde_json::to_string(&tags)?,
                    now
                ],
            )?;
            updated.push(OrganizerItemMetadata {
                id: id.clone(),
                title,
                folder_id,
                stage_id,
                tags,
                notes,
                history_id,
            });
        }
        transaction.commit()?;
        Ok(OrganizerPatchResult { updated, missing })
    }

    pub fn organizer_history_links(
        &self,
        history_ids: &[String],
    ) -> Result<Vec<OrganizerHistoryLink>> {
        if history_ids.is_empty() {
            return Ok(Vec::new());
        }
        if history_ids.len() > 500 {
            return Err(WitnessError::Organizer(
                "history lookup accepts at most 500 ids".into(),
            ));
        }
        let mut sql =
            String::from("SELECT history_id, id FROM organizer_items WHERE history_id IN (");
        for index in 0..history_ids.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push_str(") AND history_id IS NOT NULL ORDER BY updated_at");
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(history_ids), |row| {
            Ok(OrganizerHistoryLink {
                history_id: row.get(0)?,
                item_id: row.get(1)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn import_organizer(&mut self, bundle: &OrganizerBundle) -> Result<usize> {
        if bundle.version != 1 {
            return Err(WitnessError::Organizer(format!(
                "unsupported JSON version {}",
                bundle.version
            )));
        }
        validate_bundle_folders(&bundle.folders)?;
        let transaction = self.connection.transaction()?;
        let now = chrono::Utc::now().to_rfc3339();
        let folder_ids = bundle
            .folders
            .iter()
            .map(|folder| (folder.id.clone(), Uuid::new_v4().to_string()))
            .collect::<std::collections::HashMap<_, _>>();
        let mut pending = bundle.folders.iter().collect::<Vec<_>>();
        let mut inserted = std::collections::HashSet::new();
        while !pending.is_empty() {
            let before = pending.len();
            let mut next = Vec::new();
            for folder in pending {
                let parent_ready = folder.parent_id.as_ref().is_none_or(|parent| {
                    !bundle.folders.iter().any(|item| &item.id == parent)
                        || inserted.contains(parent)
                });
                if !parent_ready {
                    next.push(folder);
                    continue;
                }
                let parent = folder
                    .parent_id
                    .as_ref()
                    .and_then(|id| folder_ids.get(id))
                    .cloned();
                transaction.execute(
                    "INSERT INTO organizer_folders (id, name, parent_id, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![folder_ids[&folder.id], folder.name.trim(), parent, now],
                )?;
                inserted.insert(folder.id.clone());
            }
            if next.len() == before {
                return Err(WitnessError::Organizer(
                    "folder hierarchy contains a cycle".into(),
                ));
            }
            pending = next;
        }
        for item in &bundle.items {
            let id = Uuid::new_v4().to_string();
            let folder_id = item
                .folder_id
                .as_ref()
                .and_then(|folder| folder_ids.get(folder))
                .cloned();
            let (method, host, path) = organizer_request_metadata(&item.request);
            let history_id = clean_history_id(item.history_id.as_deref())?;
            transaction.execute(
                "INSERT INTO organizer_items
                 (id, title, folder_id, stage_id, request, response, tls, source, method, host, path,
                  status, notes, tags, created_at, updated_at, history_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15, ?16)",
                params![
                    id,
                    item.title.trim(),
                    folder_id,
                    item.stage_id,
                    item.request,
                    item.response,
                    item.tls,
                    item.source,
                    method,
                    host,
                    path,
                    organizer_response_status(&item.response),
                    item.notes,
                    serde_json::to_string(&normalized_tags(&item.tags))?,
                    now,
                    history_id,
                ],
            )?;
        }
        transaction.commit()?;
        Ok(bundle.items.len())
    }

    pub fn identity_snapshot(&self) -> Result<IdentityBundle> {
        let groups = {
            let mut statement = self.connection.prepare(
                "SELECT id, name, description, injection_type, injection_key
                 FROM identity_groups ORDER BY lower(name), id",
            )?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(id, name, description, injection_type, injection_key)| {
                    Ok(IdentityGroup {
                        id,
                        name,
                        description,
                        injection_type: identity_injection_type_from_db(&injection_type)?,
                        injection_key,
                    })
                })
                .collect::<Result<Vec<_>>>()?
        };
        let identities = {
            let mut statement = self.connection.prepare(
                "SELECT id, group_id, name, color, notes, auth_value
                 FROM identities ORDER BY group_id, lower(name), id",
            )?;
            let identities = statement
                .query_map([], map_identity)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            identities
        };
        Ok(IdentityBundle {
            version: 1,
            groups,
            identities,
        })
    }

    pub fn create_identity_group(&self, input: &IdentityGroupInput) -> Result<IdentityGroup> {
        validate_identity_group_input(input)?;
        let group = IdentityGroup {
            id: Uuid::new_v4().to_string(),
            name: unique_identity_group_name(&self.connection, &input.name, None)?,
            description: input.description.trim().to_owned(),
            injection_type: input.injection_type,
            injection_key: input.injection_key.trim().to_owned(),
        };
        self.connection.execute(
            "INSERT INTO identity_groups (id, name, description, injection_type, injection_key)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                group.id,
                group.name,
                group.description,
                identity_injection_type_to_db(group.injection_type),
                group.injection_key,
            ],
        )?;
        Ok(group)
    }

    pub fn update_identity_group(
        &self,
        id: &str,
        input: &IdentityGroupInput,
    ) -> Result<IdentityGroup> {
        validate_identity_group_input(input)?;
        let name = unique_identity_group_name(&self.connection, &input.name, Some(id))?;
        let changed = self.connection.execute(
            "UPDATE identity_groups
             SET name=?2, description=?3, injection_type=?4, injection_key=?5
             WHERE id=?1",
            params![
                id,
                name,
                input.description.trim(),
                identity_injection_type_to_db(input.injection_type),
                input.injection_key.trim(),
            ],
        )?;
        if changed == 0 {
            return Err(WitnessError::Identity(
                "identity group was not found".into(),
            ));
        }
        self.identity_group(id)?
            .ok_or_else(|| WitnessError::Identity("identity group was not found".into()))
    }

    pub fn delete_identity_group(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM identity_groups WHERE id=?1", [id])?
            > 0)
    }

    pub fn create_identity(&self, input: &IdentityInput) -> Result<Identity> {
        validate_identity_input(input)?;
        if self.identity_group(&input.group_id)?.is_none() {
            return Err(WitnessError::Identity(
                "identity group was not found".into(),
            ));
        }
        let identity = Identity {
            id: Uuid::new_v4().to_string(),
            group_id: input.group_id.clone(),
            name: input.name.trim().to_owned(),
            color: input.color.trim().to_owned(),
            notes: input.notes.clone(),
            auth_value: input.auth_value.clone(),
        };
        self.connection.execute(
            "INSERT INTO identities (id, group_id, name, color, notes, auth_value)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                identity.id,
                identity.group_id,
                identity.name,
                identity.color,
                identity.notes,
                identity.auth_value,
            ],
        )?;
        Ok(identity)
    }

    pub fn update_identity(&self, id: &str, input: &IdentityInput) -> Result<Identity> {
        validate_identity_input(input)?;
        if self.identity_group(&input.group_id)?.is_none() {
            return Err(WitnessError::Identity(
                "identity group was not found".into(),
            ));
        }
        let changed = self.connection.execute(
            "UPDATE identities SET group_id=?2, name=?3, color=?4, notes=?5, auth_value=?6
             WHERE id=?1",
            params![
                id,
                input.group_id,
                input.name.trim(),
                input.color.trim(),
                input.notes,
                input.auth_value,
            ],
        )?;
        if changed == 0 {
            return Err(WitnessError::Identity("identity was not found".into()));
        }
        self.identity(id)?
            .ok_or_else(|| WitnessError::Identity("identity was not found".into()))
    }

    pub fn delete_identity(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM identities WHERE id=?1", [id])?
            > 0)
    }

    pub fn identity_injection_descriptor(
        &self,
        identity_id: &str,
    ) -> Result<IdentityInjectionDescriptor> {
        let row = self
            .connection
            .query_row(
                "SELECT g.injection_type, g.injection_key, i.auth_value
                 FROM identities i JOIN identity_groups g ON g.id=i.group_id
                 WHERE i.id=?1",
                [identity_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((injection_type, injection_key, auth_value)) = row else {
            return Err(WitnessError::Identity("identity was not found".into()));
        };
        Ok(IdentityInjectionDescriptor {
            injection_type: identity_injection_type_from_db(&injection_type)?,
            injection_key,
            auth_value,
        })
    }

    pub fn import_identities(&mut self, bundle: &IdentityBundle) -> Result<usize> {
        if bundle.version != 1 {
            return Err(WitnessError::Identity(format!(
                "unsupported JSON version {}",
                bundle.version
            )));
        }
        let mut imported_group_ids = std::collections::HashSet::new();
        for group in &bundle.groups {
            if !imported_group_ids.insert(&group.id) {
                return Err(WitnessError::Identity(
                    "imported group IDs must be unique".into(),
                ));
            }
            validate_identity_group_input(&IdentityGroupInput {
                name: group.name.clone(),
                description: group.description.clone(),
                injection_type: group.injection_type,
                injection_key: group.injection_key.clone(),
            })?;
        }
        for identity in &bundle.identities {
            validate_identity_input(&IdentityInput {
                group_id: identity.group_id.clone(),
                name: identity.name.clone(),
                color: identity.color.clone(),
                notes: identity.notes.clone(),
                auth_value: identity.auth_value.clone(),
            })?;
            if !imported_group_ids.contains(&identity.group_id) {
                return Err(WitnessError::Identity(
                    "every imported identity must reference an imported group".into(),
                ));
            }
        }
        let transaction = self.connection.transaction()?;
        let group_ids = bundle
            .groups
            .iter()
            .map(|group| (group.id.clone(), Uuid::new_v4().to_string()))
            .collect::<std::collections::HashMap<_, _>>();
        for group in &bundle.groups {
            let name = unique_identity_group_name(&transaction, &group.name, None)?;
            transaction.execute(
                "INSERT INTO identity_groups (id, name, description, injection_type, injection_key)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    group_ids[&group.id],
                    name,
                    group.description.trim(),
                    identity_injection_type_to_db(group.injection_type),
                    group.injection_key.trim(),
                ],
            )?;
        }
        for identity in &bundle.identities {
            transaction.execute(
                "INSERT INTO identities (id, group_id, name, color, notes, auth_value)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    Uuid::new_v4().to_string(),
                    group_ids[&identity.group_id],
                    identity.name.trim(),
                    identity.color.trim(),
                    identity.notes,
                    identity.auth_value,
                ],
            )?;
        }
        transaction.commit()?;
        Ok(bundle.identities.len())
    }

    fn identity_group(&self, id: &str) -> Result<Option<IdentityGroup>> {
        let row = self
            .connection
            .query_row(
                "SELECT id, name, description, injection_type, injection_key
                 FROM identity_groups WHERE id=?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(id, name, description, injection_type, injection_key)| {
            Ok(IdentityGroup {
                id,
                name,
                description,
                injection_type: identity_injection_type_from_db(&injection_type)?,
                injection_key,
            })
        })
        .transpose()
    }

    fn identity(&self, id: &str) -> Result<Option<Identity>> {
        self.connection
            .query_row(
                "SELECT id, group_id, name, color, notes, auth_value FROM identities WHERE id=?1",
                [id],
                map_identity,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn organizer_item(&self, id: &str) -> Result<Option<OrganizerItem>> {
        self.connection
            .query_row(
                "SELECT id, title, folder_id, stage_id, request, response, tls, source, method, host,
                        path, status, notes, tags, created_at, updated_at, history_id
                 FROM organizer_items WHERE id=?1",
                [id],
                map_organizer_item,
            )
            .optional()
            .map_err(Into::into)
    }

    fn organizer_parent_depth(&self, parent_id: Option<&str>) -> Result<usize> {
        let mut depth = 0;
        let mut current = parent_id.map(str::to_owned);
        while let Some(id) = current {
            depth += 1;
            current = self
                .connection
                .query_row(
                    "SELECT parent_id FROM organizer_folders WHERE id=?1",
                    [&id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
        }
        Ok(depth)
    }

    fn organizer_subtree_depth(&self, id: &str) -> Result<usize> {
        let depth: i64 = self.connection.query_row(
            "WITH RECURSIVE descendants(id, depth) AS (
                SELECT id, 1 FROM organizer_folders WHERE id=?1
                UNION ALL
                SELECT f.id, descendants.depth + 1
                FROM organizer_folders f JOIN descendants ON f.parent_id=descendants.id
             ) SELECT COALESCE(MAX(depth), 1) FROM descendants",
            [id],
            |row| row.get(0),
        )?;
        Ok(depth as usize)
    }

    pub fn body_store(&self) -> &BodyStore {
        &self.bodies
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.checkpoint_waiting(std::time::Duration::from_secs(10))
    }

    fn checkpoint_waiting(&self, busy_timeout: std::time::Duration) -> Result<()> {
        self.connection.busy_timeout(busy_timeout)?;
        let (busy, log_frames, checkpointed): (i64, i64, i64) =
            self.connection
                .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
        if busy != 0 || checkpointed < log_frames {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "checkpoint",
                busy,
                log_frames,
                checkpointed,
                "database checkpoint could not copy every WAL frame"
            );
            return Err(WitnessError::CheckpointIncomplete {
                busy,
                log_frames,
                checkpointed,
            });
        }
        Ok(())
    }

    pub fn pause_auto_checkpoint(&self) -> Result<()> {
        self.connection
            .query_row("PRAGMA wal_autocheckpoint=0", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn resume_auto_checkpoint(&self) -> Result<()> {
        self.connection
            .query_row("PRAGMA wal_autocheckpoint=1000", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn integrity_check(&self) -> Result<bool> {
        let result: String = self
            .connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        Ok(result == "ok")
    }
}

fn map_identity(row: &rusqlite::Row<'_>) -> rusqlite::Result<Identity> {
    Ok(Identity {
        id: row.get(0)?,
        group_id: row.get(1)?,
        name: row.get(2)?,
        color: row.get(3)?,
        notes: row.get(4)?,
        auth_value: row.get(5)?,
    })
}

fn identity_injection_type_to_db(injection_type: IdentityInjectionType) -> &'static str {
    match injection_type {
        IdentityInjectionType::Cookie => "cookie",
        IdentityInjectionType::Header => "header",
        IdentityInjectionType::QueryParameter => "queryParameter",
    }
}

fn identity_injection_type_from_db(value: &str) -> Result<IdentityInjectionType> {
    match value {
        "cookie" => Ok(IdentityInjectionType::Cookie),
        "header" => Ok(IdentityInjectionType::Header),
        "queryParameter" => Ok(IdentityInjectionType::QueryParameter),
        _ => Err(WitnessError::Identity(
            "invalid stored injection type".into(),
        )),
    }
}

fn validate_identity_group_input(input: &IdentityGroupInput) -> Result<()> {
    let name = input.name.trim();
    let key = input.injection_key.trim();
    if name.is_empty() {
        return Err(WitnessError::Identity("group name is required".into()));
    }
    if key.is_empty() {
        return Err(WitnessError::Identity("injection key is required".into()));
    }
    match input.injection_type {
        IdentityInjectionType::Cookie => {
            if key
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || matches!(byte, b';' | b'=' | b','))
            {
                return Err(WitnessError::Identity(
                    "cookie injection key is invalid".into(),
                ));
            }
        }
        IdentityInjectionType::Header => {
            ::http::header::HeaderName::from_bytes(key.as_bytes())
                .map_err(|_| WitnessError::Identity("header injection key is invalid".into()))?;
        }
        IdentityInjectionType::QueryParameter => {
            if key.contains('\r') || key.contains('\n') {
                return Err(WitnessError::Identity(
                    "query parameter injection key is invalid".into(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_identity_input(input: &IdentityInput) -> Result<()> {
    if input.group_id.trim().is_empty() {
        return Err(WitnessError::Identity("identity group is required".into()));
    }
    if input.name.trim().is_empty() {
        return Err(WitnessError::Identity("identity name is required".into()));
    }
    Ok(())
}

fn unique_identity_group_name(
    connection: &Connection,
    requested_name: &str,
    exclude_id: Option<&str>,
) -> Result<String> {
    let base = requested_name.trim();
    let mut suffix = 0usize;
    loop {
        let candidate = if suffix == 0 {
            base.to_owned()
        } else {
            format!("{base}-{suffix}")
        };
        let exists: bool = connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM identity_groups
                WHERE name=?1 COLLATE NOCASE AND (?2 IS NULL OR id != ?2)
             )",
            params![candidate, exclude_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(candidate);
        }
        suffix += 1;
    }
}

fn map_organizer_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrganizerItem> {
    let tags: String = row.get(13)?;
    Ok(OrganizerItem {
        id: row.get(0)?,
        title: row.get(1)?,
        folder_id: row.get(2)?,
        stage_id: row.get(3)?,
        request: row.get(4)?,
        response: row.get(5)?,
        tls: row.get(6)?,
        source: row.get(7)?,
        method: row.get(8)?,
        host: row.get(9)?,
        path: row.get(10)?,
        status: row.get(11)?,
        notes: row.get(12)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        history_id: row.get(16)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn clean_history_id(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > 128 {
        return Err(WitnessError::Organizer(
            "history id must be 128 characters or fewer".into(),
        ));
    }
    Ok(Some(value.to_owned()))
}

fn organizer_request_metadata(raw: &[u8]) -> (String, String, String) {
    let head = String::from_utf8_lossy(&raw[..raw.len().min(16_384)]);
    let mut lines = head.lines();
    let start = lines.next().unwrap_or_default();
    let mut parts = start.split_whitespace();
    let method = parts.next().unwrap_or("REQUEST").to_owned();
    let target = parts.next().unwrap_or("/").to_owned();
    let host = lines
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("host"))
                .map(|(_, value)| value.trim().to_owned())
        })
        .unwrap_or_default();
    (method, host, target)
}

fn organizer_response_status(raw: &[u8]) -> Option<u16> {
    String::from_utf8_lossy(&raw[..raw.len().min(256)])
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

fn normalized_tags(tags: &[String]) -> Vec<String> {
    let mut tags = tags
        .iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect::<Vec<_>>();
    tags.sort_by_key(|tag| tag.to_ascii_lowercase());
    tags.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    tags.truncate(32);
    tags
}

fn validate_bundle_folders(folders: &[OrganizerFolder]) -> Result<()> {
    let by_id = folders
        .iter()
        .map(|folder| (folder.id.as_str(), folder))
        .collect::<std::collections::HashMap<_, _>>();
    for folder in folders {
        if folder.name.trim().is_empty() {
            return Err(WitnessError::Organizer(
                "imported folders must have names".into(),
            ));
        }
        let mut depth = 1;
        let mut current = folder.parent_id.as_deref();
        let mut visited = std::collections::HashSet::new();
        while let Some(id) = current {
            if !visited.insert(id) {
                return Err(WitnessError::Organizer(
                    "folder hierarchy contains a cycle".into(),
                ));
            }
            depth += 1;
            if depth > 4 {
                return Err(WitnessError::Organizer(
                    "folders are limited to four levels".into(),
                ));
            }
            current = by_id.get(id).and_then(|parent| parent.parent_id.as_deref());
        }
    }
    Ok(())
}

fn map_history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        sequence: row.get::<_, i64>(0)? as u64,
        id: row.get(1)?,
        url: row.get(2)?,
        method: row.get(3)?,
        host: row.get(4)?,
        path: row.get(5)?,
        status: row.get(6)?,
        length: row.get::<_, i64>(7)? as usize,
        mime_type: row.get(8)?,
        duration_ms: row.get::<_, i64>(9)? as u64,
        timestamp: row.get(10)?,
        scoped: row.get(11)?,
        tags: Vec::new(),
        match_snippet: None,
    })
}

pub(crate) fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn read_body_file(path: &str) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn make_search_snippet(value: &str, query: &str) -> Option<String> {
    let lowered = value.to_ascii_lowercase();
    let needle = query.to_ascii_lowercase();
    let start = lowered.find(&needle)?;
    let range = (start, start + needle.len());
    let mut start = range.0.saturating_sub(48);
    let mut end = (range.1 + 72).min(value.len());
    while start < value.len() && !value.is_char_boundary(start) {
        start += 1;
    }
    while end > start && !value.is_char_boundary(end) {
        end -= 1;
    }
    Some(
        value[start..end]
            .replace(['\r', '\n', '\t'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

pub fn split_http_message(raw: &[u8]) -> (&[u8], &[u8]) {
    let Some(index) = raw.windows(4).position(|window| window == b"\r\n\r\n") else {
        return (raw, &[]);
    };
    (&raw[..index + 4], &raw[index + 4..])
}

pub fn project_database_path(project: &Path) -> PathBuf {
    project.join(DATABASE_NAME)
}

#[cfg(test)]
pub(crate) mod test_fixtures {
    //! Records shared by the tests of the database modules.

    use super::{BodyKind, Database, RequestMeta, ResponseMeta};
    use crate::slices::{HostMode, SliceClause, SlicePredicate};

    /// Day the fixture traffic is captured on. Tests rely only on the order of
    /// capture times within it, not on the date itself.
    pub(crate) const CAPTURE_DATE: &str = "2026-03-02";

    /// The RFC 3339 time `minute` minutes into the capture session.
    pub(crate) fn captured_at(minute: u32) -> String {
        assert!(minute < 60, "the capture session lasts one hour");
        format!("{CAPTURE_DATE}T09:{minute:02}:00+00:00")
    }

    /// A slice clause that matches `host` and its subdomains.
    pub(crate) fn domain_clause(host: &str) -> SliceClause {
        SliceClause {
            negated: false,
            predicate: SlicePredicate::Host {
                value: host.into(),
                mode: HostMode::Domain,
            },
        }
    }

    /// A captured HTTP exchange, written to a test database with [`Exchange::insert`].
    pub(crate) struct Exchange {
        id: String,
        method: String,
        host: String,
        path: String,
        status: u16,
        mime_type: String,
        timestamp: String,
        duration_ms: u64,
        scoped: bool,
        request_headers: Vec<(String, String)>,
        response_headers: Vec<(String, String)>,
        request_body: Vec<u8>,
        response_body: Vec<u8>,
    }

    impl Exchange {
        /// `GET https://{host}{path}` at the start of the capture session,
        /// answered by an empty `200 OK` HTML response.
        pub(crate) fn get(id: &str, host: &str, path: &str) -> Self {
            Self {
                id: id.into(),
                method: "GET".into(),
                host: host.into(),
                path: path.into(),
                status: 200,
                mime_type: "text/html".into(),
                timestamp: captured_at(0),
                duration_ms: 0,
                scoped: false,
                request_headers: Vec::new(),
                response_headers: Vec::new(),
                request_body: Vec::new(),
                response_body: Vec::new(),
            }
        }

        pub(crate) fn method(mut self, method: &str) -> Self {
            self.method = method.into();
            self
        }

        pub(crate) fn status(mut self, status: u16) -> Self {
            self.status = status;
            self
        }

        pub(crate) fn mime_type(mut self, mime_type: &str) -> Self {
            self.mime_type = mime_type.into();
            self
        }

        pub(crate) fn at(mut self, timestamp: impl Into<String>) -> Self {
            self.timestamp = timestamp.into();
            self
        }

        pub(crate) fn duration_ms(mut self, duration_ms: u64) -> Self {
            self.duration_ms = duration_ms;
            self
        }

        pub(crate) fn scoped(mut self) -> Self {
            self.scoped = true;
            self
        }

        pub(crate) fn request_header(mut self, name: &str, value: &str) -> Self {
            self.request_headers.push((name.into(), value.into()));
            self
        }

        pub(crate) fn response_header(mut self, name: &str, value: &str) -> Self {
            self.response_headers.push((name.into(), value.into()));
            self
        }

        pub(crate) fn request_body(mut self, body: impl Into<Vec<u8>>) -> Self {
            self.request_body = body.into();
            self
        }

        pub(crate) fn response_body(mut self, body: impl Into<Vec<u8>>) -> Self {
            self.response_body = body.into();
            self
        }

        /// The request line and headers, as the proxy stores them.
        pub(crate) fn request_head(&self) -> Vec<u8> {
            let mut head = format!(
                "{} {} HTTP/1.1\r\nHost: {}\r\n",
                self.method, self.path, self.host
            );
            for (name, value) in &self.request_headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            head.into_bytes()
        }

        /// The status line and headers, as the proxy stores them.
        pub(crate) fn response_head(&self) -> Vec<u8> {
            let reason = ::http::StatusCode::from_u16(self.status)
                .ok()
                .and_then(|status| status.canonical_reason())
                .unwrap_or("");
            let mut head = format!(
                "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\n",
                self.status, self.mime_type
            );
            for (name, value) in &self.response_headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            head.into_bytes()
        }

        pub(crate) fn insert(self, database: &mut Database) {
            self.insert_tagged(database, &[]);
        }

        /// Inserts the exchange tagged with the given slices and returns the
        /// names of the slices that were applied.
        pub(crate) fn insert_tagged(
            self,
            database: &mut Database,
            slice_ids: &[String],
        ) -> Vec<String> {
            let response_id = format!("{}-response", self.id);
            let store = database.body_store();
            let request_path = store
                .write_body(BodyKind::Request, &self.id, &self.request_body)
                .expect("write request body");
            let response_path = store
                .write_body(BodyKind::Response, &response_id, &self.response_body)
                .expect("write response body");
            let request = RequestMeta {
                id: self.id.clone(),
                url: format!("https://{}{}", self.host, self.path),
                method: self.method.clone(),
                host: self.host.clone(),
                path: self.path.clone(),
                ip: None,
                timestamp: self.timestamp.clone(),
                headers: self.request_head(),
                body_path: request_path,
                scoped: self.scoped,
            };
            let response = ResponseMeta {
                id: response_id,
                request_id: self.id.clone(),
                status: self.status,
                mime_type: self.mime_type.clone(),
                duration_ms: self.duration_ms,
                size: self.response_body.len(),
                headers: self.response_head(),
                body_path: response_path,
            };
            database
                .insert_exchange_tagged(&request, &response, slice_ids)
                .expect("insert exchange")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_fixtures::{captured_at, Exchange};
    use super::*;
    use crate::test_support::temp_database;

    fn history_ids(database: &Database) -> Vec<String> {
        database
            .query_history(&HistoryFilter::default(), 0, 100)
            .expect("query history")
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    mod migrations {
        use super::*;

        /// Writes a project database exactly as the release with schema `version` left it.
        fn create_project_at_version(project: &Path, version: usize) -> Connection {
            let migrations = [
                MIGRATION_1,
                MIGRATION_2,
                MIGRATION_3,
                MIGRATION_4,
                MIGRATION_5,
                MIGRATION_6,
                MIGRATION_7,
                MIGRATION_8,
                MIGRATION_9,
                MIGRATION_10,
                MIGRATION_11,
                MIGRATION_REPLAY_SEND_HISTORY,
                forge_chats::MIGRATION_FORGE_CHATS,
                MIGRATION_FUZZ_RESULTS,
                replay_tabs::MIGRATION_REPLAY_TAB_CONTENT,
            ];
            assert_eq!(migrations.len() as i64, CURRENT_SCHEMA_VERSION);
            let connection =
                Connection::open(project_database_path(project)).expect("create legacy database");
            for migration in &migrations[..version] {
                connection
                    .execute_batch(migration)
                    .expect("apply legacy migration");
            }
            connection
                .pragma_update(None, "user_version", version as i64)
                .expect("set legacy schema version");
            connection
        }

        #[test]
        fn upgrades_a_version_one_project_to_the_current_schema() {
            let dir = tempfile::tempdir().unwrap();
            drop(create_project_at_version(dir.path(), 1));

            let database = Database::open(dir.path()).expect("open legacy project");

            assert_eq!(database.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        }

        #[test]
        fn keeps_legacy_scope_rules_as_in_scope_rules_that_include_subdomains() {
            let dir = tempfile::tempdir().unwrap();
            let legacy = create_project_at_version(dir.path(), 2);
            legacy
                .execute(
                    "INSERT INTO scope (pattern, is_regex, enabled) VALUES ('example.com', 0, 1)",
                    [],
                )
                .unwrap();
            drop(legacy);

            let database = Database::open(dir.path()).unwrap();

            let rule = &database.load_scope().unwrap().entries[0];
            assert_eq!(rule.pattern, "example.com");
            assert!(rule.is_in_scope);
            assert!(rule.include_subdomains);
        }

        #[test]
        fn upgrades_an_organizer_that_already_has_a_stage_column() {
            let dir = tempfile::tempdir().unwrap();
            let legacy = create_project_at_version(dir.path(), 4);
            legacy
                .execute_batch("ALTER TABLE organizer_items ADD COLUMN stage_id TEXT;")
                .unwrap();
            drop(legacy);

            let database = Database::open(dir.path()).expect("open legacy project");

            assert_eq!(database.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        }

        #[test]
        fn upgrades_an_organizer_that_already_has_a_history_link_column() {
            let dir = tempfile::tempdir().unwrap();
            let legacy = create_project_at_version(dir.path(), 10);
            legacy
                .execute_batch("ALTER TABLE organizer_items ADD COLUMN history_id TEXT;")
                .unwrap();
            drop(legacy);

            let database = Database::open(dir.path()).expect("open legacy project");

            assert_eq!(database.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        }

        #[test]
        fn refuses_a_project_from_a_newer_version_of_witness() {
            let dir = tempfile::tempdir().unwrap();
            let legacy = create_project_at_version(dir.path(), CURRENT_SCHEMA_VERSION as usize);
            legacy
                .pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION + 1)
                .unwrap();
            drop(legacy);

            let result = Database::open(dir.path());

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[test]
        fn refuses_a_file_that_is_not_a_database() {
            let dir = tempfile::tempdir().unwrap();
            fs::write(
                project_database_path(dir.path()),
                b"not an sqlite database file",
            )
            .unwrap();

            assert!(Database::open(dir.path()).is_err());
        }

        #[test]
        fn keeps_stored_history_across_reopening_the_project() {
            let (dir, mut database) = temp_database();
            Exchange::get("login", "example.com", "/login").insert(&mut database);
            drop(database);

            let reopened = Database::open(dir.path()).unwrap();

            assert_eq!(history_ids(&reopened), ["login"]);
        }
    }

    mod open_reader {
        use super::*;

        #[test]
        fn refuses_writes() {
            let (dir, _writer) = temp_database();
            let reader = Database::open_reader(dir.path()).unwrap();

            let result = reader.add_scope("example.com", false, true, true);

            assert!(result.is_err());
        }

        #[test]
        fn fails_when_the_project_has_no_database() {
            let dir = tempfile::tempdir().unwrap();

            assert!(Database::open_reader(dir.path()).is_err());
        }

        #[test]
        fn sees_writes_committed_after_its_previous_read() {
            let (dir, mut writer) = temp_database();
            let reader = Database::open_reader(dir.path()).unwrap();
            assert!(history_ids(&reader).is_empty());

            Exchange::get("login", "example.com", "/login").insert(&mut writer);

            assert_eq!(history_ids(&reader), ["login"]);
        }

        #[test]
        fn reads_the_committed_state_while_the_writer_holds_a_write_transaction() {
            let (dir, mut writer) = temp_database();
            Exchange::get("login", "example.com", "/login").insert(&mut writer);
            let reader = Database::open_reader(dir.path()).unwrap();

            let transaction = writer
                .connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            transaction.execute("DELETE FROM requests", []).unwrap();

            assert_eq!(history_ids(&reader), ["login"]);
        }
    }

    mod open_read {
        use super::*;

        #[test]
        fn refuses_writes() {
            let (dir, _writer) = temp_database();
            let reader = Database::open_read(dir.path()).unwrap();

            let result = reader.add_scope("example.com", false, true, true);

            assert!(result.is_err());
        }
    }

    mod checkpoint {
        use super::*;

        #[test]
        fn completes_while_an_idle_reader_is_open() {
            let (dir, mut writer) = temp_database();
            let reader = Database::open_reader(dir.path()).unwrap();
            history_ids(&reader);

            Exchange::get("login", "example.com", "/login").insert(&mut writer);

            assert!(writer.checkpoint().is_ok());
        }

        #[test]
        fn reports_frames_held_back_by_an_open_reader_snapshot() {
            let (dir, mut writer) = temp_database();
            let reader = Database::open_reader(dir.path()).unwrap();
            reader.connection.execute_batch("BEGIN").unwrap();
            history_ids(&reader);
            Exchange::get("login", "example.com", "/login").insert(&mut writer);

            let result = writer.checkpoint_waiting(std::time::Duration::ZERO);

            assert!(matches!(
                result,
                Err(WitnessError::CheckpointIncomplete { .. })
            ));
        }
    }

    mod exchanges {
        use super::*;

        fn login() -> Exchange {
            Exchange::get("login", "example.com", "/login")
                .method("POST")
                .request_body("user=alice&password=example-password")
                .response_body("<html>Welcome</html>")
        }

        #[test]
        fn get_detail_joins_the_stored_headers_with_the_body_files() {
            let (_dir, mut database) = temp_database();
            let exchange = login();
            let mut expected_request = exchange.request_head();
            expected_request.extend_from_slice(b"user=alice&password=example-password");
            exchange.insert(&mut database);

            let detail = database
                .get_detail("login")
                .unwrap()
                .expect("stored exchange");

            assert_eq!(detail.request, expected_request);
        }

        #[test]
        fn get_detail_returns_none_for_an_unknown_id() {
            let (_dir, database) = temp_database();

            assert!(database.get_detail("unknown").unwrap().is_none());
        }

        #[test]
        fn get_detail_falls_back_to_the_headers_when_a_body_file_is_missing() {
            let (_dir, mut database) = temp_database();
            let exchange = login();
            let response_head = exchange.response_head();
            exchange.insert(&mut database);
            fs::remove_file(
                database
                    .body_store()
                    .path(BodyKind::Response, "login-response"),
            )
            .unwrap();

            let detail = database
                .get_detail("login")
                .unwrap()
                .expect("stored exchange");

            assert_eq!(detail.response, response_head);
        }

        #[test]
        fn delete_exchange_removes_its_body_files() {
            let (_dir, mut database) = temp_database();
            login().insert(&mut database);
            let store = database.body_store();
            let bodies = [
                store.path(BodyKind::Request, "login"),
                store.path(BodyKind::Response, "login-response"),
            ];

            assert!(database.delete_exchange("login").unwrap());

            assert!(bodies.iter().all(|path| !path.exists()));
        }

        #[test]
        fn delete_exchange_returns_false_for_an_unknown_id() {
            let (_dir, mut database) = temp_database();

            assert!(!database.delete_exchange("unknown").unwrap());
        }

        #[test]
        fn clear_history_removes_every_exchange_with_its_body_files() {
            let (dir, mut database) = temp_database();
            login().insert(&mut database);
            Exchange::get("home", "example.com", "/").insert(&mut database);

            database.clear_history().unwrap();

            assert!(history_ids(&database).is_empty());
            for directory in ["bodies/requests", "bodies/responses"] {
                let remaining = fs::read_dir(dir.path().join(directory)).unwrap().count();
                assert_eq!(remaining, 0, "{directory}");
            }
        }

        #[test]
        fn rebase_body_paths_reads_bodies_from_a_copied_project() {
            let (original, mut database) = temp_database();
            login().insert(&mut database);
            drop(database);
            let copy = tempfile::tempdir().unwrap();
            for relative in ["bodies/requests", "bodies/responses"] {
                fs::create_dir_all(copy.path().join(relative)).unwrap();
                for file in fs::read_dir(original.path().join(relative)).unwrap() {
                    let file = file.unwrap().path();
                    fs::copy(
                        &file,
                        copy.path().join(relative).join(file.file_name().unwrap()),
                    )
                    .unwrap();
                }
            }
            fs::copy(
                project_database_path(original.path()),
                project_database_path(copy.path()),
            )
            .unwrap();
            drop(original);
            let copied = Database::open(copy.path()).unwrap();

            copied.rebase_body_paths_to_project().unwrap();

            let detail = copied.get_detail("login").unwrap().unwrap();
            assert!(detail.response.ends_with(b"<html>Welcome</html>"));
        }
    }

    mod prune_history {
        use super::*;

        fn insert_three_minutes(database: &mut Database) {
            for (minute, id) in ["first", "second", "third"].into_iter().enumerate() {
                Exchange::get(id, "example.com", "/")
                    .at(captured_at(minute as u32))
                    .response_body("<html></html>")
                    .insert(database);
            }
        }

        #[test]
        fn keeps_the_newest_entries_up_to_the_limit() {
            let (_dir, mut database) = temp_database();
            insert_three_minutes(&mut database);

            let removed = database.prune_history(2).unwrap();

            assert_eq!(removed, 1);
            assert_eq!(history_ids(&database), ["second", "third"]);
        }

        #[test]
        fn deletes_the_body_files_of_pruned_entries() {
            let (_dir, mut database) = temp_database();
            insert_three_minutes(&mut database);

            database.prune_history(2).unwrap();

            let store = database.body_store();
            assert!(!store.path(BodyKind::Request, "first").exists());
            assert!(!store.path(BodyKind::Response, "first-response").exists());
        }

        #[test]
        fn removes_nothing_when_history_is_within_the_limit() {
            let (_dir, mut database) = temp_database();
            insert_three_minutes(&mut database);

            assert_eq!(database.prune_history(3).unwrap(), 0);
        }
    }

    mod fuzz_scans {
        use super::*;

        const STARTED_AT: &str = "2026-03-02T09:00:00+00:00";
        const COMPLETED_AT: &str = "2026-03-02T09:05:00+00:00";

        #[test]
        fn create_trims_the_scan_name() {
            let (_dir, database) = temp_database();

            let scan = database
                .create_fuzz_scan("scan-1", 1, "  Login brute force  ", STARTED_AT)
                .unwrap();

            assert_eq!(scan.name, "Login brute force");
        }

        #[test]
        fn create_rejects_a_blank_name() {
            let (_dir, database) = temp_database();

            let result = database.create_fuzz_scan("scan-1", 1, "   ", STARTED_AT);

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[test]
        fn create_with_an_existing_id_renames_the_scan() {
            let (_dir, database) = temp_database();
            database
                .create_fuzz_scan("scan-1", 1, "Login brute force", STARTED_AT)
                .unwrap();

            let scan = database
                .create_fuzz_scan("scan-1", 1, "Password spray", STARTED_AT)
                .unwrap();

            assert_eq!(scan.name, "Password spray");
        }

        #[test]
        fn complete_records_the_completion_time() {
            let (_dir, database) = temp_database();
            database
                .create_fuzz_scan("scan-1", 1, "Login brute force", STARTED_AT)
                .unwrap();

            let scan = database.complete_fuzz_scan("scan-1", COMPLETED_AT).unwrap();

            assert_eq!(scan.completed_at.as_deref(), Some(COMPLETED_AT));
        }

        #[test]
        fn complete_rejects_an_unknown_scan() {
            let (_dir, database) = temp_database();

            assert!(database
                .complete_fuzz_scan("unknown", COMPLETED_AT)
                .is_err());
        }
    }

    mod scope {
        use super::*;

        #[test]
        fn add_returns_the_existing_rule_for_a_duplicate() {
            let (_dir, database) = temp_database();
            let first = database
                .add_scope("example.com", false, true, true)
                .unwrap();

            let second = database
                .add_scope("example.com", false, true, true)
                .unwrap();

            assert_eq!(second.id, first.id);
            assert_eq!(database.load_scope().unwrap().entries.len(), 1);
        }

        #[test]
        fn add_stores_an_include_and_an_exclude_rule_for_the_same_pattern() {
            let (_dir, database) = temp_database();
            database
                .add_scope("example.com", false, true, true)
                .unwrap();

            database
                .add_scope("example.com", false, true, false)
                .unwrap();

            assert_eq!(database.load_scope().unwrap().entries.len(), 2);
        }

        #[test]
        fn update_replaces_the_stored_rule() {
            let (_dir, database) = temp_database();
            let rule = database
                .add_scope("example.com", false, true, true)
                .unwrap();

            database
                .update_scope(rule.id, "api.example.com", false, false, true)
                .unwrap();

            let stored = &database.load_scope().unwrap().entries[0];
            assert_eq!(stored.pattern, "api.example.com");
            assert!(!stored.include_subdomains);
        }

        #[test]
        fn update_rejects_an_unknown_rule() {
            let (_dir, database) = temp_database();

            assert!(database
                .update_scope(1, "example.com", false, true, true)
                .is_err());
        }

        #[test]
        fn remove_reports_whether_a_rule_was_removed() {
            let (_dir, database) = temp_database();
            let rule = database
                .add_scope("example.com", false, true, true)
                .unwrap();

            assert!(database.remove_scope(rule.id).unwrap());
            assert!(!database.remove_scope(rule.id).unwrap());
        }
    }

    mod organizer_folders {
        use super::*;

        fn nested_folders(database: &Database, depth: usize) -> Vec<OrganizerFolder> {
            let mut folders: Vec<OrganizerFolder> = Vec::new();
            for level in 1..=depth {
                let parent = folders.last().map(|folder| folder.id.as_str());
                let folder = database
                    .create_organizer_folder(&format!("Level {level}"), parent)
                    .expect("create nested folder");
                folders.push(folder);
            }
            folders
        }

        #[test]
        fn create_rejects_a_blank_name() {
            let (_dir, database) = temp_database();

            assert!(database.create_organizer_folder("  ", None).is_err());
        }

        #[test]
        fn create_allows_four_levels_of_nesting_but_not_five() {
            let (_dir, database) = temp_database();
            let folders = nested_folders(&database, 4);

            let fifth = database.create_organizer_folder("Level 5", Some(&folders[3].id));

            assert!(fifth.is_err());
        }

        #[test]
        fn update_rejects_moving_a_folder_into_its_own_descendant() {
            let (_dir, database) = temp_database();
            let folders = nested_folders(&database, 2);

            let result =
                database.update_organizer_folder(&folders[0].id, "Level 1", Some(&folders[1].id));

            assert!(result.is_err());
        }

        #[test]
        fn update_rejects_a_move_that_would_exceed_four_levels() {
            let (_dir, database) = temp_database();
            let deep = nested_folders(&database, 3);
            let subtree = database.create_organizer_folder("Accounts", None).unwrap();
            database
                .create_organizer_folder("Password reset", Some(&subtree.id))
                .unwrap();

            let result =
                database.update_organizer_folder(&subtree.id, "Accounts", Some(&deep[2].id));

            assert!(result.is_err());
        }

        #[test]
        fn delete_removes_subfolders() {
            let (_dir, database) = temp_database();
            let folders = nested_folders(&database, 2);

            database.delete_organizer_folder(&folders[0].id).unwrap();

            assert!(database.organizer_snapshot().unwrap().folders.is_empty());
        }

        #[test]
        fn delete_keeps_the_items_it_contained_as_unfiled() {
            let (_dir, database) = temp_database();
            let folder = database.create_organizer_folder("Auth", None).unwrap();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.folder_id = Some(folder.id.clone());
            let item = database.create_organizer_item(&input).unwrap();

            database.delete_organizer_folder(&folder.id).unwrap();

            let stored = database
                .organizer_item(&item.id)
                .unwrap()
                .expect("item kept");
            assert_eq!(stored.folder_id, None);
        }
    }

    const LOGIN_REQUEST: &str =
        "POST /api/login?next=%2F HTTP/1.1\r\nHost: api.example.com\r\nContent-Type: application/json\r\n\r\n{\"user\":\"alice\"}";

    fn saved_request(title: &str, request: &str) -> OrganizerItemInput {
        OrganizerItemInput {
            title: title.into(),
            folder_id: None,
            stage_id: None,
            request: request.as_bytes().to_vec(),
            response: Vec::new(),
            tls: true,
            source: "history".into(),
            notes: String::new(),
            tags: Vec::new(),
            history_id: None,
        }
    }

    mod organizer_items {
        use super::*;

        #[test]
        fn create_reads_the_method_host_and_target_from_the_request() {
            let (_dir, database) = temp_database();

            let item = database
                .create_organizer_item(&saved_request("Login", LOGIN_REQUEST))
                .unwrap();

            assert_eq!(
                (item.method.as_str(), item.host.as_str(), item.path.as_str()),
                ("POST", "api.example.com", "/api/login?next=%2F")
            );
        }

        #[test]
        fn create_reads_the_status_from_the_response() {
            let cases = [
                ("status line", "HTTP/1.1 403 Forbidden\r\n\r\n", Some(403)),
                ("no response", "", None),
                ("not http", "connection reset", None),
            ];
            let (_dir, database) = temp_database();

            for (name, response, expected) in cases {
                let mut input = saved_request("Login", LOGIN_REQUEST);
                input.response = response.as_bytes().to_vec();

                let item = database.create_organizer_item(&input).unwrap();

                assert_eq!(item.status, expected, "{name}");
            }
        }

        #[test]
        fn create_trims_and_deduplicates_tags_ignoring_case() {
            let (_dir, database) = temp_database();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.tags = vec![" idor ".into(), "Auth".into(), "auth".into(), "".into()];

            let item = database.create_organizer_item(&input).unwrap();

            assert_eq!(item.tags, ["Auth", "idor"]);
        }

        #[test]
        fn create_keeps_at_most_thirty_two_tags() {
            let (_dir, database) = temp_database();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.tags = (1..=33)
                .map(|number| format!("finding-{number:02}"))
                .collect();

            let item = database.create_organizer_item(&input).unwrap();

            assert_eq!(item.tags.len(), 32);
        }

        #[test]
        fn create_accepts_history_ids_up_to_128_characters() {
            let (_dir, database) = temp_database();
            let mut longest = saved_request("Login", LOGIN_REQUEST);
            longest.history_id = Some("h".repeat(128));
            let mut too_long = saved_request("Login", LOGIN_REQUEST);
            too_long.history_id = Some("h".repeat(129));

            assert!(database.create_organizer_item(&longest).is_ok());
            assert!(database.create_organizer_item(&too_long).is_err());
        }

        #[test]
        fn update_keeps_the_history_link_when_the_input_has_none() {
            let (_dir, database) = temp_database();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.history_id = Some("history-login".into());
            let item = database.create_organizer_item(&input).unwrap();

            input.history_id = None;
            let updated = database.update_organizer_item(&item.id, &input).unwrap();

            assert_eq!(updated.history_id.as_deref(), Some("history-login"));
        }

        #[test]
        fn update_rejects_an_unknown_item() {
            let (_dir, database) = temp_database();

            let result =
                database.update_organizer_item("unknown", &saved_request("Login", LOGIN_REQUEST));

            assert!(result.is_err());
        }

        #[test]
        fn summary_leaves_out_request_and_response_bodies() {
            let (_dir, database) = temp_database();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.response = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
            database.create_organizer_item(&input).unwrap();

            let item = &database.organizer_summary().unwrap().items[0];

            assert!(item.request.is_empty() && item.response.is_empty());
        }

        #[test]
        fn body_match_ids_searches_requests_and_responses_ignoring_case() {
            let (_dir, database) = temp_database();
            let mut matching = saved_request("Login", LOGIN_REQUEST);
            matching.response = b"HTTP/1.1 200 OK\r\nSet-Cookie: SESSION=abc\r\n\r\n".to_vec();
            let matching = database.create_organizer_item(&matching).unwrap();
            database
                .create_organizer_item(&saved_request(
                    "Home",
                    "GET / HTTP/1.1\r\nHost: example.com\r\n\r\n",
                ))
                .unwrap();

            let ids = database.organizer_body_match_ids("set-cookie").unwrap();

            assert_eq!(ids, [matching.id]);
        }

        #[test]
        fn body_match_ids_returns_nothing_for_a_blank_search() {
            let (_dir, database) = temp_database();
            database
                .create_organizer_item(&saved_request("Login", LOGIN_REQUEST))
                .unwrap();

            assert!(database.organizer_body_match_ids("   ").unwrap().is_empty());
        }

        #[test]
        fn history_links_lists_items_saved_from_the_given_history_entries() {
            let (_dir, database) = temp_database();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.history_id = Some("history-login".into());
            let item = database.create_organizer_item(&input).unwrap();
            database
                .create_organizer_item(&saved_request("Unlinked", LOGIN_REQUEST))
                .unwrap();

            let links = database
                .organizer_history_links(&["history-login".into(), "history-other".into()])
                .unwrap();

            assert_eq!(links.len(), 1);
            assert_eq!(links[0].item_id, item.id);
        }

        #[test]
        fn history_links_rejects_more_than_500_ids() {
            let (_dir, database) = temp_database();
            let ids: Vec<String> = (0..501).map(|index| format!("history-{index}")).collect();

            assert!(database.organizer_history_links(&ids).is_err());
        }
    }

    mod patch_organizer_items {
        use super::*;

        fn patch(ids: Vec<String>) -> OrganizerItemsPatch {
            OrganizerItemsPatch {
                ids,
                set_folder: false,
                folder_id: None,
                set_stage: false,
                stage_id: None,
                add_tags: Vec::new(),
                remove_tags: Vec::new(),
                notes: None,
                notes_mode: String::new(),
            }
        }

        fn item_with(database: &Database, notes: &str, tags: &[&str]) -> OrganizerItem {
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.notes = notes.into();
            input.tags = tags.iter().map(|tag| tag.to_string()).collect();
            database.create_organizer_item(&input).unwrap()
        }

        #[test]
        fn accepts_between_one_and_500_ids() {
            let (_dir, database) = temp_database();
            let ids = |count: usize| (0..count).map(|index| format!("item-{index}")).collect();

            assert!(database.patch_organizer_items(&patch(Vec::new())).is_err());
            assert!(database.patch_organizer_items(&patch(ids(500))).is_ok());
            assert!(database.patch_organizer_items(&patch(ids(501))).is_err());
        }

        #[test]
        fn reports_ids_that_do_not_exist() {
            let (_dir, database) = temp_database();
            let item = item_with(&database, "", &[]);

            let result = database
                .patch_organizer_items(&patch(vec![item.id, "unknown".into()]))
                .unwrap();

            assert_eq!(result.missing, ["unknown"]);
        }

        #[test]
        fn append_mode_adds_the_note_on_a_new_line() {
            let (_dir, database) = temp_database();
            let item = item_with(&database, "Session fixation", &[]);
            let mut request = patch(vec![item.id.clone()]);
            request.notes = Some("Confirmed on staging".into());
            request.notes_mode = "append".into();

            database.patch_organizer_items(&request).unwrap();

            let stored = database.organizer_item(&item.id).unwrap().unwrap();
            assert_eq!(stored.notes, "Session fixation\nConfirmed on staging");
        }

        #[test]
        fn replaces_notes_unless_appending() {
            let (_dir, database) = temp_database();
            for mode in ["", "replace"] {
                let item = item_with(&database, "Session fixation", &[]);
                let mut request = patch(vec![item.id.clone()]);
                request.notes = Some("Not reproducible".into());
                request.notes_mode = mode.into();

                database.patch_organizer_items(&request).unwrap();

                let stored = database.organizer_item(&item.id).unwrap().unwrap();
                assert_eq!(stored.notes, "Not reproducible", "mode {mode:?}");
            }
        }

        #[test]
        fn rejects_an_unknown_notes_mode() {
            let (_dir, database) = temp_database();
            let item = item_with(&database, "", &[]);
            let mut request = patch(vec![item.id]);
            request.notes = Some("Confirmed".into());
            request.notes_mode = "prepend".into();

            assert!(database.patch_organizer_items(&request).is_err());
        }

        #[test]
        fn removes_tags_ignoring_case_before_adding_new_ones() {
            let (_dir, database) = temp_database();
            let item = item_with(&database, "", &["auth", "idor"]);
            let mut request = patch(vec![item.id.clone()]);
            request.remove_tags = vec!["AUTH".into()];
            request.add_tags = vec!["ssrf".into()];

            database.patch_organizer_items(&request).unwrap();

            let stored = database.organizer_item(&item.id).unwrap().unwrap();
            assert_eq!(stored.tags, ["idor", "ssrf"]);
        }

        #[test]
        fn rejects_moving_items_into_an_unknown_folder() {
            let (_dir, database) = temp_database();
            let item = item_with(&database, "", &[]);
            let mut request = patch(vec![item.id]);
            request.set_folder = true;
            request.folder_id = Some("unknown".into());

            assert!(database.patch_organizer_items(&request).is_err());
        }

        #[test]
        fn setting_the_folder_without_an_id_unfiles_the_items() {
            let (_dir, database) = temp_database();
            let folder = database.create_organizer_folder("Auth", None).unwrap();
            let mut input = saved_request("Login", LOGIN_REQUEST);
            input.folder_id = Some(folder.id);
            let item = database.create_organizer_item(&input).unwrap();
            let mut request = patch(vec![item.id.clone()]);
            request.set_folder = true;

            database.patch_organizer_items(&request).unwrap();

            let stored = database.organizer_item(&item.id).unwrap().unwrap();
            assert_eq!(stored.folder_id, None);
        }
    }

    mod import_organizer {
        use super::*;

        fn folder(id: &str, name: &str, parent_id: Option<&str>) -> OrganizerFolder {
            OrganizerFolder {
                id: id.into(),
                name: name.into(),
                parent_id: parent_id.map(str::to_owned),
                created_at: captured_at(0),
                updated_at: captured_at(0),
            }
        }

        fn item_in(folder_id: &str) -> OrganizerItem {
            OrganizerItem {
                id: "exported-item".into(),
                title: "Login".into(),
                folder_id: Some(folder_id.into()),
                stage_id: None,
                request: LOGIN_REQUEST.as_bytes().to_vec(),
                response: Vec::new(),
                tls: true,
                source: "history".into(),
                method: "POST".into(),
                host: "api.example.com".into(),
                path: "/api/login".into(),
                status: None,
                notes: String::new(),
                tags: Vec::new(),
                history_id: None,
                created_at: captured_at(0),
                updated_at: captured_at(0),
            }
        }

        fn bundle(folders: Vec<OrganizerFolder>, items: Vec<OrganizerItem>) -> OrganizerBundle {
            OrganizerBundle {
                version: 1,
                folders,
                items,
            }
        }

        #[test]
        fn rejects_an_unsupported_bundle_version() {
            let (_dir, mut database) = temp_database();
            let mut future = bundle(Vec::new(), Vec::new());
            future.version = 2;

            assert!(database.import_organizer(&future).is_err());
        }

        #[test]
        fn recreates_the_folder_tree_under_new_ids() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(
                vec![
                    folder("child", "Password reset", Some("parent")),
                    folder("parent", "Auth", None),
                ],
                Vec::new(),
            );

            database.import_organizer(&exported).unwrap();

            let folders = database.organizer_snapshot().unwrap().folders;
            let parent = folders.iter().find(|folder| folder.name == "Auth").unwrap();
            let child = folders
                .iter()
                .find(|folder| folder.name == "Password reset")
                .unwrap();
            assert_ne!(parent.id, "parent");
            assert_eq!(child.parent_id.as_deref(), Some(parent.id.as_str()));
        }

        #[test]
        fn files_items_into_their_imported_folders() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(vec![folder("auth", "Auth", None)], vec![item_in("auth")]);

            database.import_organizer(&exported).unwrap();

            let snapshot = database.organizer_snapshot().unwrap();
            assert_eq!(
                snapshot.items[0].folder_id,
                Some(snapshot.folders[0].id.clone())
            );
        }

        #[test]
        fn rejects_a_folder_cycle() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(
                vec![
                    folder("a", "Auth", Some("b")),
                    folder("b", "Billing", Some("a")),
                ],
                Vec::new(),
            );

            assert!(database.import_organizer(&exported).is_err());
        }

        #[test]
        fn rejects_folders_nested_deeper_than_four_levels() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(
                vec![
                    folder("1", "Level 1", None),
                    folder("2", "Level 2", Some("1")),
                    folder("3", "Level 3", Some("2")),
                    folder("4", "Level 4", Some("3")),
                    folder("5", "Level 5", Some("4")),
                ],
                Vec::new(),
            );

            assert!(database.import_organizer(&exported).is_err());
        }
    }

    fn group_input(
        name: &str,
        injection_type: IdentityInjectionType,
        key: &str,
    ) -> IdentityGroupInput {
        IdentityGroupInput {
            name: name.into(),
            description: String::new(),
            injection_type,
            injection_key: key.into(),
        }
    }

    fn identity_input(group_id: &str, name: &str, auth_value: &str) -> IdentityInput {
        IdentityInput {
            group_id: group_id.into(),
            name: name.into(),
            color: String::new(),
            notes: String::new(),
            auth_value: auth_value.into(),
        }
    }

    mod identity_groups {
        use super::*;

        #[test]
        fn create_validates_the_injection_key_for_its_type() {
            use IdentityInjectionType::{Cookie, Header, QueryParameter};
            let cases = [
                ("cookie name", Cookie, "session", true),
                ("cookie with separator", Cookie, "session;path", false),
                ("cookie with space", Cookie, "session id", false),
                ("header name", Header, "Authorization", true),
                ("header with space", Header, "X Api Key", false),
                ("query parameter", QueryParameter, "access_token", true),
                (
                    "query with line break",
                    QueryParameter,
                    "token\r\nHost",
                    false,
                ),
                ("blank key", Header, "  ", false),
            ];
            let (_dir, database) = temp_database();

            for (index, (name, injection_type, key, valid)) in cases.into_iter().enumerate() {
                let input = group_input(&format!("Group {index}"), injection_type, key);

                let result = database.create_identity_group(&input);

                assert_eq!(result.is_ok(), valid, "{name}");
            }
        }

        #[test]
        fn create_suffixes_a_name_that_is_already_taken_ignoring_case() {
            let (_dir, database) = temp_database();
            database
                .create_identity_group(&group_input(
                    "Admins",
                    IdentityInjectionType::Cookie,
                    "session",
                ))
                .unwrap();

            let group = database
                .create_identity_group(&group_input(
                    "admins",
                    IdentityInjectionType::Cookie,
                    "session",
                ))
                .unwrap();

            assert_eq!(group.name, "admins-1");
        }

        #[test]
        fn update_rejects_an_unknown_group() {
            let (_dir, database) = temp_database();

            let result = database.update_identity_group(
                "unknown",
                &group_input("Admins", IdentityInjectionType::Cookie, "session"),
            );

            assert!(result.is_err());
        }

        #[test]
        fn delete_removes_the_identities_in_the_group() {
            let (_dir, database) = temp_database();
            let group = database
                .create_identity_group(&group_input(
                    "Admins",
                    IdentityInjectionType::Cookie,
                    "session",
                ))
                .unwrap();
            database
                .create_identity(&identity_input(&group.id, "Alice", "alice-session"))
                .unwrap();

            database.delete_identity_group(&group.id).unwrap();

            assert!(database.identity_snapshot().unwrap().identities.is_empty());
        }
    }

    mod identities {
        use super::*;

        #[test]
        fn create_rejects_an_unknown_group() {
            let (_dir, database) = temp_database();

            let result =
                database.create_identity(&identity_input("unknown", "Alice", "alice-session"));

            assert!(result.is_err());
        }

        #[test]
        fn injection_descriptor_pairs_the_group_target_with_the_identity_credential() {
            let (_dir, database) = temp_database();
            let group = database
                .create_identity_group(&group_input(
                    "Admins",
                    IdentityInjectionType::Header,
                    "Authorization",
                ))
                .unwrap();
            let identity = database
                .create_identity(&identity_input(&group.id, "Alice", "Bearer alice-token"))
                .unwrap();

            let descriptor = database
                .identity_injection_descriptor(&identity.id)
                .unwrap();

            assert_eq!(descriptor.injection_type, IdentityInjectionType::Header);
            assert_eq!(descriptor.injection_key, "Authorization");
            assert_eq!(descriptor.auth_value, "Bearer alice-token");
        }

        #[test]
        fn injection_descriptor_rejects_an_unknown_identity() {
            let (_dir, database) = temp_database();

            assert!(database.identity_injection_descriptor("unknown").is_err());
        }

        #[test]
        fn debug_output_redacts_the_credential() {
            let secret = "Bearer alice-token";
            let identity = Identity {
                id: "alice".into(),
                group_id: "admins".into(),
                name: "Alice".into(),
                color: String::new(),
                notes: String::new(),
                auth_value: secret.into(),
            };
            let descriptor = IdentityInjectionDescriptor {
                injection_type: IdentityInjectionType::Header,
                injection_key: "Authorization".into(),
                auth_value: secret.into(),
            };

            let outputs = [
                format!("{identity:?}"),
                format!("{:?}", identity_input("admins", "Alice", secret)),
                format!("{descriptor:?}"),
            ];

            for output in outputs {
                assert!(!output.contains(secret), "{output}");
            }
        }
    }

    mod import_identities {
        use super::*;

        fn exported_group(id: &str, name: &str) -> IdentityGroup {
            IdentityGroup {
                id: id.into(),
                name: name.into(),
                description: String::new(),
                injection_type: IdentityInjectionType::Cookie,
                injection_key: "session".into(),
            }
        }

        fn exported_identity(group_id: &str, name: &str) -> Identity {
            Identity {
                id: format!("exported-{name}"),
                group_id: group_id.into(),
                name: name.into(),
                color: String::new(),
                notes: String::new(),
                auth_value: format!("{name}-session"),
            }
        }

        fn bundle(groups: Vec<IdentityGroup>, identities: Vec<Identity>) -> IdentityBundle {
            IdentityBundle {
                version: 1,
                groups,
                identities,
            }
        }

        #[test]
        fn rejects_an_unsupported_bundle_version() {
            let (_dir, mut database) = temp_database();
            let mut future = bundle(Vec::new(), Vec::new());
            future.version = 2;

            assert!(database.import_identities(&future).is_err());
        }

        #[test]
        fn rejects_duplicate_group_ids() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(
                vec![
                    exported_group("admins", "Admins"),
                    exported_group("admins", "Users"),
                ],
                Vec::new(),
            );

            assert!(database.import_identities(&exported).is_err());
        }

        #[test]
        fn rejects_an_identity_whose_group_is_not_in_the_bundle() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(
                vec![exported_group("admins", "Admins")],
                vec![exported_identity("users", "alice")],
            );

            assert!(database.import_identities(&exported).is_err());
        }

        #[test]
        fn renames_groups_that_clash_with_existing_names() {
            let (_dir, mut database) = temp_database();
            database
                .create_identity_group(&group_input(
                    "Admins",
                    IdentityInjectionType::Cookie,
                    "session",
                ))
                .unwrap();

            database
                .import_identities(&bundle(
                    vec![exported_group("admins", "Admins")],
                    Vec::new(),
                ))
                .unwrap();

            let names: Vec<String> = database
                .identity_snapshot()
                .unwrap()
                .groups
                .into_iter()
                .map(|group| group.name)
                .collect();
            assert_eq!(names, ["Admins", "Admins-1"]);
        }

        #[test]
        fn links_identities_to_the_new_ids_of_their_groups() {
            let (_dir, mut database) = temp_database();
            let exported = bundle(
                vec![exported_group("admins", "Admins")],
                vec![exported_identity("admins", "alice")],
            );

            database.import_identities(&exported).unwrap();

            let snapshot = database.identity_snapshot().unwrap();
            assert_ne!(snapshot.groups[0].id, "admins");
            assert_eq!(snapshot.identities[0].group_id, snapshot.groups[0].id);
        }
    }

    mod split_http_message {
        use super::*;

        #[test]
        fn splits_after_the_blank_line_that_ends_the_headers() {
            let raw =
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nline one\r\n\r\nline two";

            let (head, body) = split_http_message(raw);

            assert_eq!(head, b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n");
            assert_eq!(body, b"line one\r\n\r\nline two");
        }

        #[test]
        fn treats_a_message_without_a_blank_line_as_all_head() {
            let raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n";

            let (head, body) = split_http_message(raw);

            assert_eq!(head, raw);
            assert!(body.is_empty());
        }
    }
}
