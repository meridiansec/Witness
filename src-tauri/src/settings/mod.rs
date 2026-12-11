use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use rusqlite::{params, Connection, ErrorCode, OptionalExtension};
use serde_json::{Map, Value};

use crate::{
    error::{Result, WitnessError},
    project::RecentProject,
    state::SettingsState,
};

const SETTINGS_KEY: &str = "app_settings";
const RECENT_PROJECTS_KEY: &str = "recent_projects";
const ALL_SETTINGS: &str = "*";

pub struct SettingsStore {
    path: PathBuf,
}

#[derive(Debug, Default)]
pub struct SettingsLoad {
    pub settings: SettingsState,
    pub reset_fields: Vec<String>,
    pub dropped_recent_projects: usize,
}

impl SettingsLoad {
    fn is_clean(&self) -> bool {
        self.reset_fields.is_empty() && self.dropped_recent_projects == 0
    }
}

impl SettingsStore {
    pub fn global() -> Result<Self> {
        let directory = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("witness");
        fs::create_dir_all(&directory)?;
        Ok(Self {
            path: directory.join("settings.sqlite3"),
        })
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn connection(&self) -> Result<Connection> {
        let connection = Connection::open(&self.path)?;
        connection.execute(
            "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )?;
        Ok(connection)
    }

    fn read_row(connection: &Connection, key: &str) -> Result<Option<String>> {
        Ok(connection
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
                row.get::<_, String>(0)
            })
            .optional()?)
    }

    pub fn load(&self) -> Result<SettingsState> {
        Ok(self.load_lenient()?.settings)
    }

    pub fn load_lenient(&self) -> Result<SettingsLoad> {
        let connection = self.connection()?;
        let settings = Self::read_row(&connection, SETTINGS_KEY)?;
        let recent = Self::read_row(&connection, RECENT_PROJECTS_KEY)?;
        let (mut settings, reset_fields) = settings.map_or_else(
            || (SettingsState::default(), Vec::new()),
            |json| settings_from_json(&json),
        );
        normalize_shortcut_modifier(&mut settings);
        settings.normalize_ai_limits();
        settings.bind_legacy_ai_key_origin();
        Ok(SettingsLoad {
            settings,
            reset_fields,
            dropped_recent_projects: recent.map_or(0, |json| recent_projects_from_json(&json).1),
        })
    }

    pub fn save(&self, settings: &SettingsState) -> Result<()> {
        let connection = self.connection()?;
        let value = serde_json::to_string(settings)?;
        connection.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![SETTINGS_KEY, value],
        )?;
        Ok(())
    }

    pub fn load_recent_projects(&self) -> Result<Vec<RecentProject>> {
        let connection = self.connection()?;
        Ok(Self::read_row(&connection, RECENT_PROJECTS_KEY)?
            .map_or_else(Vec::new, |json| recent_projects_from_json(&json).0))
    }

    pub fn save_recent_projects(&self, projects: &[RecentProject]) -> Result<()> {
        let connection = self.connection()?;
        let value = serde_json::to_string(projects)?;
        connection.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![RECENT_PROJECTS_KEY, value],
        )?;
        Ok(())
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

fn parses(value: Value) -> bool {
    serde_json::from_value::<SettingsState>(value).is_ok()
}

fn only(key: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([(key.to_owned(), value)]))
}

fn settings_from_json(json: &str) -> (SettingsState, Vec<String>) {
    let all_reset = || (SettingsState::default(), vec![ALL_SETTINGS.to_owned()]);
    let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(json) else {
        return all_reset();
    };
    if let Ok(settings) = serde_json::from_value(Value::Object(stored.clone())) {
        return (settings, Vec::new());
    }
    let mut kept = Map::new();
    let mut reset = Vec::new();
    for (key, value) in stored {
        if parses(only(&key, value.clone())) {
            kept.insert(key, value);
            continue;
        }
        let Value::Object(fields) = value else {
            reset.push(key);
            continue;
        };
        let mut kept_fields = Map::new();
        for (field, value) in fields {
            if parses(only(&key, only(&field, value.clone()))) {
                kept_fields.insert(field, value);
            } else {
                reset.push(format!("{key}.{field}"));
            }
        }
        let kept_fields = Value::Object(kept_fields);
        if parses(only(&key, kept_fields.clone())) {
            kept.insert(key, kept_fields);
        } else {
            reset.push(key);
        }
    }
    match serde_json::from_value(Value::Object(kept)) {
        Ok(settings) => (settings, reset),
        Err(_) => all_reset(),
    }
}

fn recent_projects_from_json(json: &str) -> (Vec<RecentProject>, usize) {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json) else {
        return (Vec::new(), 1);
    };
    let total = items.len();
    let projects: Vec<RecentProject> = items
        .into_iter()
        .filter_map(|item| serde_json::from_value(item).ok())
        .collect();
    let dropped = total - projects.len();
    (projects, dropped)
}

fn normalize_shortcut_modifier(settings: &mut SettingsState) {
    if cfg!(target_os = "macos") {
        if !matches!(settings.shortcut_modifier.as_str(), "command" | "control") {
            settings.shortcut_modifier = "command".into();
        }
    } else {
        settings.shortcut_modifier = "control".into();
    }
}

fn field_label(path: &str) -> String {
    let mut label = String::with_capacity(path.len() + 4);
    for character in path.chars() {
        if character == '.' {
            label.push(' ');
        } else if character.is_ascii_uppercase() {
            label.push(' ');
            label.push(character.to_ascii_lowercase());
        } else {
            label.push(character);
        }
    }
    label
}

fn describe_reset(load: &SettingsLoad) -> String {
    let mut parts = Vec::new();
    if load.reset_fields.iter().any(|field| field == ALL_SETTINGS) {
        parts.push(
            "Witness could not read its saved settings, so they were reset to defaults.".to_owned(),
        );
    } else if !load.reset_fields.is_empty() {
        let fields: Vec<String> = load
            .reset_fields
            .iter()
            .map(|field| field_label(field))
            .collect();
        parts.push(format!(
            "Some saved settings could not be read and were reset to defaults: {}. Everything else was kept.",
            fields.join(", ")
        ));
    }
    match load.dropped_recent_projects {
        0 => {}
        1 => parts.push(
            "One recent project entry could not be read and was removed from the list.".into(),
        ),
        count => parts.push(format!(
            "{count} recent project entries could not be read and were removed from the list."
        )),
    }
    parts.join(" ")
}

fn backup_copy(path: &Path) -> std::io::Result<PathBuf> {
    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let backup = path.with_extension(format!("corrupt-{timestamp}.bak"));
    let copied = fs::copy(path, &backup)?;
    if copied != fs::metadata(path)?.len() {
        let _ = fs::remove_file(&backup);
        return Err(std::io::Error::other("the backup copy is incomplete"));
    }
    Ok(backup)
}

fn is_unreadable_database(error: &WitnessError) -> bool {
    matches!(
        error,
        WitnessError::Database(error)
            if matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
            )
    )
}

#[derive(Debug)]
pub struct LoadOutcome {
    pub settings: SettingsState,
    pub notice: Option<String>,
    pub writable: bool,
}

pub fn load_with_recovery(store: &SettingsStore) -> LoadOutcome {
    let path = store.path();
    match store.load_lenient() {
        Ok(load) if load.is_clean() => LoadOutcome {
            settings: load.settings,
            notice: None,
            writable: true,
        },
        Ok(load) => {
            let problem = describe_reset(&load);
            let (notice, writable) = match backup_copy(path) {
                Ok(backup) => {
                    tracing::warn!(
                        reset = ?load.reset_fields,
                        dropped_recent_projects = load.dropped_recent_projects,
                        backup = %backup.display(),
                        "some settings could not be read; kept the rest and backed up the file"
                    );
                    (
                        format!(
                            "{problem} A copy of the original settings file was saved to {}.",
                            backup.display()
                        ),
                        true,
                    )
                }
                Err(error) => {
                    tracing::error!(
                        reset = ?load.reset_fields,
                        %error,
                        "some settings could not be read and the settings file could not be backed up; settings will not be saved"
                    );
                    (
                        format!(
                            "{problem} The settings file could not be backed up ({error}), so setting changes will not be saved until Witness restarts."
                        ),
                        false,
                    )
                }
            };
            LoadOutcome {
                settings: load.settings,
                notice: Some(notice),
                writable,
            }
        }
        Err(error) if is_unreadable_database(&error) => {
            let (notice, writable) = match backup_copy(path) {
                Ok(backup) => {
                    if let Err(remove_error) = fs::remove_file(path) {
                        tracing::warn!(%remove_error, "could not replace the unreadable settings file");
                    }
                    tracing::warn!(
                        %error,
                        backup = %backup.display(),
                        "settings file was unreadable; copied it aside and using defaults"
                    );
                    (
                        format!(
                            "Witness could not read its settings file, so all settings were reset to defaults. A copy of the original was saved to {}.",
                            backup.display()
                        ),
                        true,
                    )
                }
                Err(backup_error) => {
                    tracing::error!(%error, %backup_error, "settings file was unreadable and could not be backed up");
                    (
                        format!(
                            "Witness could not read its settings file or back it up ({backup_error}), so defaults are in use and setting changes will not be saved until Witness restarts."
                        ),
                        false,
                    )
                }
            };
            LoadOutcome {
                settings: SettingsState::default(),
                notice: Some(notice),
                writable,
            }
        }
        Err(error) => {
            tracing::error!(%error, "could not read the settings file; using defaults without saving");
            LoadOutcome {
                settings: SettingsState::default(),
                notice: Some(format!(
                    "Witness could not read its settings ({error}), so defaults are in use. Setting changes will not be saved until Witness restarts, so the original file stays as it is."
                )),
                writable: false,
            }
        }
    }
}

static LOAD_NOTICE: Mutex<Option<String>> = Mutex::new(None);
static SAVES_BLOCKED: AtomicBool = AtomicBool::new(false);

pub fn load_global() -> Result<SettingsState> {
    let store = SettingsStore::global()?;
    let outcome = load_with_recovery(&store);
    SAVES_BLOCKED.store(!outcome.writable, Ordering::Release);
    *LOAD_NOTICE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = outcome.notice;
    Ok(outcome.settings)
}

pub fn take_load_notice() -> Option<String> {
    LOAD_NOTICE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

fn ensure_writable() -> Result<()> {
    if SAVES_BLOCKED.load(Ordering::Acquire) {
        return Err(WitnessError::Io(std::io::Error::other(
            "settings are not being saved this session because the settings file could not be read or backed up",
        )));
    }
    Ok(())
}

pub fn save_global(settings: &SettingsState) -> Result<()> {
    ensure_writable()?;
    SettingsStore::global()?.save(settings)
}

pub fn load_recent_projects() -> Result<Vec<RecentProject>> {
    SettingsStore::global()?.load_recent_projects()
}

pub fn record_recent_project(name: &str, path: &std::path::Path) -> Result<()> {
    ensure_writable()?;
    let store = SettingsStore::global()?;
    let path = path.display().to_string();
    let mut projects = store.load_recent_projects()?;
    #[cfg(windows)]
    projects.retain(|project| project.path.to_lowercase() != path.to_lowercase());
    #[cfg(not(windows))]
    projects.retain(|project| project.path != path);
    projects.insert(
        0,
        RecentProject {
            name: name.into(),
            path,
            last_opened: chrono::Utc::now().to_rfc3339(),
        },
    );
    projects.truncate(8);
    store.save_recent_projects(&projects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AI_REQUEST_TIMEOUT_MAX_SECONDS, AI_TURN_STEP_LIMIT_MAX};

    fn store_in(directory: &Path) -> SettingsStore {
        SettingsStore::at(directory.join("settings.sqlite3"))
    }

    fn write_row(store: &SettingsStore, key: &str, value: &str) {
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .unwrap();
    }

    /// Stores the default settings as JSON after `edit` has changed them, the way an
    /// older or newer build of Witness may have written them.
    fn write_settings_json(store: &SettingsStore, edit: impl FnOnce(&mut Map<String, Value>)) {
        let Value::Object(mut fields) = serde_json::to_value(SettingsState::default()).unwrap()
        else {
            unreachable!("settings serialize to an object");
        };
        edit(&mut fields);
        write_row(store, SETTINGS_KEY, &Value::Object(fields).to_string());
    }

    fn with_unreadable_proxy_port(fields: &mut Map<String, Value>) {
        fields.insert("theme".into(), "light".into());
        fields.insert("proxyPort".into(), "8080/tcp".into());
    }

    /// The timestamp is incidental; recent-project entries only need a valid one.
    const LAST_OPENED: &str = "2026-01-15T09:30:00Z";

    fn recent(name: &str, path: &str) -> RecentProject {
        RecentProject {
            name: name.into(),
            path: path.into(),
            last_opened: LAST_OPENED.into(),
        }
    }

    /// A recent-projects list whose first entry is readable and whose second lacks
    /// its path and timestamp.
    fn recent_with_one_unreadable_entry() -> String {
        serde_json::json!([
            recent("Payments API review", "/projects/payments.wns"),
            { "name": "Admin portal retest" },
        ])
        .to_string()
    }

    fn backups(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "bak"))
            .collect()
    }

    mod load {
        use super::*;

        #[test]
        fn returns_the_settings_that_were_saved() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            let saved = SettingsState {
                theme: "light".into(),
                proxy_port: 8081,
                ..SettingsState::default()
            };
            store.save(&saved).unwrap();

            let loaded = store.load().unwrap();

            assert_eq!(
                serde_json::to_value(loaded).unwrap(),
                serde_json::to_value(saved).unwrap()
            );
        }

        #[test]
        fn returns_defaults_when_nothing_was_saved() {
            let root = tempfile::tempdir().unwrap();

            let loaded = store_in(root.path()).load().unwrap();

            assert_eq!(
                serde_json::to_value(loaded).unwrap(),
                serde_json::to_value(SettingsState::default()).unwrap()
            );
        }

        #[test]
        fn fills_fields_missing_from_older_settings_with_defaults() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, |fields| {
                fields.remove("messageEditorFontSize");
            });

            let loaded = store.load().unwrap();

            assert_eq!(
                loaded.message_editor_font_size,
                SettingsState::default().message_editor_font_size
            );
        }

        #[test]
        fn starts_mcp_read_only_for_settings_saved_before_the_option_existed() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, |fields| {
                fields.remove("mcpReadOnly");
            });

            let loaded = store.load().unwrap();

            assert!(loaded.mcp_read_only);
        }

        #[test]
        fn raises_the_old_default_ai_limits_to_the_current_defaults() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            let defaults = SettingsState::default();
            write_settings_json(&store, |fields| {
                fields.remove("aiLimitsRevision");
                fields.insert("aiRequestTimeoutSeconds".into(), 60.into());
                fields.insert("aiTurnStepLimit".into(), 8.into());
            });

            let loaded = store.load().unwrap();

            assert_eq!(
                (loaded.ai_request_timeout_seconds, loaded.ai_turn_step_limit),
                (
                    defaults.ai_request_timeout_seconds,
                    defaults.ai_turn_step_limit
                )
            );
        }

        #[test]
        fn keeps_ai_limits_the_user_customized_before_the_migration() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, |fields| {
                fields.remove("aiLimitsRevision");
                fields.insert("aiRequestTimeoutSeconds".into(), 90.into());
                fields.insert("aiTurnStepLimit".into(), 20.into());
            });

            let loaded = store.load().unwrap();

            assert_eq!(
                (loaded.ai_request_timeout_seconds, loaded.ai_turn_step_limit),
                (90, 20)
            );
        }

        #[test]
        fn clamps_ai_limits_to_their_allowed_range() {
            let timeout_max = AI_REQUEST_TIMEOUT_MAX_SECONDS;
            let steps_max = AI_TURN_STEP_LIMIT_MAX as u64;
            let cases = [
                ("zero", (0, 0), (1, 1)),
                (
                    "at the maximum",
                    (timeout_max, steps_max),
                    (timeout_max, steps_max),
                ),
                (
                    "one past the maximum",
                    (timeout_max + 1, steps_max + 1),
                    (timeout_max, steps_max),
                ),
            ];

            for (name, (timeout, steps), expected) in cases {
                let root = tempfile::tempdir().unwrap();
                let store = store_in(root.path());
                write_settings_json(&store, |fields| {
                    fields.insert("aiRequestTimeoutSeconds".into(), timeout.into());
                    fields.insert("aiTurnStepLimit".into(), steps.into());
                });

                let loaded = store.load().unwrap();

                assert_eq!(
                    (
                        loaded.ai_request_timeout_seconds,
                        loaded.ai_turn_step_limit as u64
                    ),
                    expected,
                    "{name}"
                );
            }
        }

        #[test]
        fn binds_a_legacy_ai_key_to_the_origin_of_its_base_url() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, |fields| {
                fields.remove("aiApiKeyOrigin");
                fields.insert("aiApiKeyConfigured".into(), true.into());
                fields.insert("aiBaseUrl".into(), "https://api.example.com/v1".into());
            });

            let loaded = store.load().unwrap();

            assert_eq!(loaded.ai_api_key_origin, "https://api.example.com");
        }

        #[test]
        fn keeps_the_origin_an_ai_key_is_already_bound_to() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            store
                .save(&SettingsState {
                    ai_api_key_configured: true,
                    ai_api_key_origin: "https://api.example.com".into(),
                    ai_base_url: "https://other.example.com/v1".into(),
                    ..SettingsState::default()
                })
                .unwrap();

            let loaded = store.load().unwrap();

            assert_eq!(loaded.ai_api_key_origin, "https://api.example.com");
        }

        #[test]
        fn does_not_bind_an_origin_when_no_ai_key_is_configured() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            store
                .save(&SettingsState {
                    ai_base_url: "https://api.example.com/v1".into(),
                    ..SettingsState::default()
                })
                .unwrap();

            let loaded = store.load().unwrap();

            assert_eq!(loaded.ai_api_key_origin, "");
        }

        #[test]
        fn replaces_an_unsupported_shortcut_modifier_with_the_platform_default() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            store
                .save(&SettingsState {
                    shortcut_modifier: "super".into(),
                    ..SettingsState::default()
                })
                .unwrap();

            let loaded = store.load().unwrap();

            assert_eq!(
                loaded.shortcut_modifier,
                SettingsState::default().shortcut_modifier
            );
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn keeps_control_as_the_shortcut_modifier_on_macos() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            store
                .save(&SettingsState {
                    shortcut_modifier: "control".into(),
                    ..SettingsState::default()
                })
                .unwrap();

            let loaded = store.load().unwrap();

            assert_eq!(loaded.shortcut_modifier, "control");
        }
    }

    mod load_lenient {
        use super::*;

        #[test]
        fn resets_only_an_unreadable_top_level_field() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, with_unreadable_proxy_port);

            let load = store.load_lenient().unwrap();

            assert_eq!(load.reset_fields, ["proxyPort"]);
            assert_eq!(load.settings.theme, "light");
        }

        #[test]
        fn resets_only_an_unreadable_nested_field() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, |fields| {
                fields.insert(
                    "upstreamProxy".into(),
                    serde_json::json!({
                        "enabled": true,
                        "kind": "socks5",
                        "host": "proxy.example.com",
                        "port": "1080/tcp",
                    }),
                );
            });

            let load = store.load_lenient().unwrap();

            assert_eq!(load.reset_fields, ["upstreamProxy.port"]);
            assert_eq!(load.settings.upstream_proxy.host, "proxy.example.com");
        }

        #[test]
        fn ignores_fields_written_by_a_newer_version() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, |fields| {
                fields.insert("historyRetentionDays".into(), 30.into());
            });

            let load = store.load_lenient().unwrap();

            assert!(load.reset_fields.is_empty());
        }

        #[test]
        fn resets_everything_when_the_settings_are_not_a_json_object() {
            let cases = [
                ("truncated JSON", r#"{"theme": "light","#),
                ("JSON array", r#"["light"]"#),
            ];

            for (name, stored) in cases {
                let root = tempfile::tempdir().unwrap();
                let store = store_in(root.path());
                write_row(&store, SETTINGS_KEY, stored);

                let load = store.load_lenient().unwrap();

                assert_eq!(load.reset_fields, [ALL_SETTINGS], "{name}");
            }
        }

        #[test]
        fn counts_recent_project_entries_it_cannot_read() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_row(
                &store,
                RECENT_PROJECTS_KEY,
                &recent_with_one_unreadable_entry(),
            );

            let load = store.load_lenient().unwrap();

            assert_eq!(load.dropped_recent_projects, 1);
        }
    }

    mod load_recent_projects {
        use super::*;

        #[test]
        fn returns_saved_projects_in_their_saved_order() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            let projects = [
                recent("Payments API review", "/projects/payments.wns"),
                recent("Admin portal retest", "/projects/admin.wns"),
            ];
            store.save_recent_projects(&projects).unwrap();

            let loaded = store.load_recent_projects().unwrap();

            assert_eq!(loaded, projects);
        }

        #[test]
        fn skips_entries_it_cannot_read() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_row(
                &store,
                RECENT_PROJECTS_KEY,
                &recent_with_one_unreadable_entry(),
            );

            let loaded = store.load_recent_projects().unwrap();

            assert_eq!(
                loaded,
                [recent("Payments API review", "/projects/payments.wns")]
            );
        }
    }

    mod load_with_recovery {
        use super::*;

        #[test]
        fn loads_readable_settings_without_a_notice() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            store.save(&SettingsState::default()).unwrap();

            let outcome = load_with_recovery(&store);

            assert_eq!(outcome.notice, None);
            assert!(backups(root.path()).is_empty());
        }

        #[test]
        fn backs_up_the_original_file_before_resetting_a_field() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, with_unreadable_proxy_port);
            let original = fs::read(store.path()).unwrap();

            let outcome = load_with_recovery(&store);

            assert!(outcome.writable);
            assert_eq!(fs::read(&backups(root.path())[0]).unwrap(), original);
        }

        #[test]
        fn names_the_reset_fields_in_the_notice() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, with_unreadable_proxy_port);

            let notice = load_with_recovery(&store).notice.unwrap();

            assert!(notice.contains("proxy port"), "{notice}");
        }

        #[test]
        fn points_to_the_backup_in_the_notice() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            write_settings_json(&store, with_unreadable_proxy_port);

            let notice = load_with_recovery(&store).notice.unwrap();

            let backup = backups(root.path()).remove(0);
            assert!(notice.contains(&backup.display().to_string()), "{notice}");
        }

        #[test]
        fn copies_a_file_that_is_not_a_database_aside() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            fs::write(store.path(), b"{\"theme\":\"light\"}").unwrap();

            let outcome = load_with_recovery(&store);

            assert!(outcome.notice.is_some());
            assert_eq!(
                fs::read(&backups(root.path())[0]).unwrap(),
                b"{\"theme\":\"light\"}"
            );
        }

        #[test]
        fn saves_to_a_fresh_file_after_one_that_is_not_a_database() {
            let root = tempfile::tempdir().unwrap();
            let store = store_in(root.path());
            fs::write(store.path(), b"{\"theme\":\"light\"}").unwrap();
            let outcome = load_with_recovery(&store);

            store.save(&SettingsState::default()).unwrap();

            assert!(outcome.writable);
            assert!(store.load_lenient().unwrap().is_clean());
        }

        #[cfg(unix)]
        #[test]
        fn stops_saving_when_the_original_cannot_be_backed_up() {
            use std::os::unix::fs::PermissionsExt;
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("config");
            fs::create_dir(&directory).unwrap();
            let store = store_in(&directory);
            write_settings_json(&store, with_unreadable_proxy_port);
            let original = fs::read(store.path()).unwrap();
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).unwrap();

            let outcome = load_with_recovery(&store);

            fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(!outcome.writable);
            assert_eq!(fs::read(store.path()).unwrap(), original);
        }
    }
}
