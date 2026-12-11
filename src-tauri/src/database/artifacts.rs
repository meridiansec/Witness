use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{LazyLock, Mutex},
    time::{Duration, SystemTime},
};

use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Database;
use crate::error::{Result, WitnessError};

const MAX_ARTIFACTS: i64 = 100;
const MAX_FOLDERS: i64 = 100;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_NAME_CHARS: usize = 64;
const MAX_TAGS: usize = 12;
const MAX_TAG_CHARS: usize = 32;
const MAX_FOLDER_DEPTH: usize = 8;
const LOCK_TTL: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactActor {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactLockView {
    pub chat_id: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactFolderRecord {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub created_at: String,
    pub created_by: ArtifactActor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactSummary {
    pub id: String,
    pub folder_id: Option<String>,
    pub name: String,
    pub tags: Vec<String>,
    pub bytes: usize,
    pub created_at: String,
    pub created_by: ArtifactActor,
    pub updated_at: String,
    pub updated_by: ArtifactActor,
    pub lock: Option<ArtifactLockView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDocument {
    pub id: String,
    pub folder_id: Option<String>,
    pub name: String,
    pub body: String,
    pub tags: Vec<String>,
    pub created_at: String,
    pub created_by: ArtifactActor,
    pub updated_at: String,
    pub updated_by: ArtifactActor,
    pub lock: Option<ArtifactLockView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactLibrary {
    pub folders: Vec<ArtifactFolderRecord>,
    pub artifacts: Vec<ArtifactSummary>,
}

#[derive(Clone)]
struct WriteLock {
    chat_id: String,
    expires_at: SystemTime,
}

static LOCKS: LazyLock<Mutex<HashMap<String, WriteLock>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static WRITE_GATE: Mutex<()> = Mutex::new(());

impl ArtifactDocument {
    fn summary(&self) -> ArtifactSummary {
        ArtifactSummary {
            id: self.id.clone(),
            folder_id: self.folder_id.clone(),
            name: self.name.clone(),
            tags: self.tags.clone(),
            bytes: self.body.len(),
            created_at: self.created_at.clone(),
            created_by: self.created_by.clone(),
            updated_at: self.updated_at.clone(),
            updated_by: self.updated_by.clone(),
            lock: self.lock.clone(),
        }
    }
}

impl Database {
    pub fn clear_artifact_locks(&self) {
        let prefix = lock_prefix(&self.project_path);
        let mut locks = LOCKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.retain(|key, _| !key.starts_with(&prefix));
    }

    pub fn list_artifacts(&self) -> Result<ArtifactLibrary> {
        let mut folders = self.connection.prepare(
            "SELECT id, parent_id, name, created_at, created_by_kind, created_by_chat_id \
             FROM artifact_folders ORDER BY name COLLATE NOCASE",
        )?;
        let folders = folders
            .query_map([], map_folder)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut artifacts = self
            .connection
            .prepare(
                "SELECT id, folder_id, name, body, tags, created_at, created_by_kind, created_by_chat_id, \
                 updated_at, updated_by_kind, updated_by_chat_id FROM artifacts ORDER BY name COLLATE NOCASE",
            )?;
        let artifacts = artifacts
            .query_map([], |row| Ok(map_document(row)?.summary()))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(ArtifactLibrary {
            folders,
            artifacts: artifacts
                .into_iter()
                .map(|mut summary| {
                    summary.lock = self.lock_view(&summary.id);
                    summary
                })
                .collect(),
        })
    }

    pub fn read_artifact(&self, id: &str) -> Result<ArtifactDocument> {
        let mut document = self.artifact_by_id(id)?;
        document.lock = self.lock_view(id);
        Ok(document)
    }

    pub fn create_artifact(
        &self,
        name: &str,
        folder_id: Option<&str>,
        tags: &[String],
        body: &str,
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            let id = self.insert_artifact(name, folder_id, tags, body, actor)?;
            if let Some(chat_id) = lock_chat_id {
                self.reserve_lock(&id, chat_id, LOCK_TTL)?;
            }
            self.read_artifact(&id)
        })
    }

    pub fn replace_artifact_body(
        &self,
        id: &str,
        body: &str,
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            self.prepare_write(id, lock_chat_id)?;
            let body = normalize_body(body)?;
            self.update_column(id, "body", &body, actor)?;
            self.read_artifact(id)
        })
    }

    pub fn patch_artifact_body(
        &self,
        id: &str,
        find: &str,
        replace: &str,
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            self.prepare_write(id, lock_chat_id)?;
            if find.is_empty() {
                return Err(invalid("patch text must not be empty"));
            }
            let current = self.artifact_by_id(id)?;
            let count = current.body.matches(find).count();
            if count == 0 {
                return Err(invalid("patch text was not found"));
            }
            if count > 1 {
                return Err(invalid("patch text matches more than once"));
            }
            let body = normalize_body(&current.body.replacen(find, replace, 1))?;
            self.update_column(id, "body", &body, actor)?;
            self.read_artifact(id)
        })
    }

    pub fn rename_artifact(
        &self,
        id: &str,
        name: &str,
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            self.prepare_write(id, lock_chat_id)?;
            let name = normalize_name(name)?;
            let current = self.artifact_by_id(id)?;
            self.ensure_artifact_name(&name, current.folder_id.as_deref(), Some(id))?;
            self.update_column(id, "name", &name, actor)?;
            self.read_artifact(id)
        })
    }

    pub fn move_artifact(
        &self,
        id: &str,
        folder_id: Option<&str>,
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            self.prepare_write(id, lock_chat_id)?;
            self.ensure_folder(folder_id)?;
            let current = self.artifact_by_id(id)?;
            self.ensure_artifact_name(&current.name, folder_id, Some(id))?;
            self.update_column(id, "folder_id", &folder_id.map(str::to_string), actor)?;
            self.read_artifact(id)
        })
    }

    pub fn set_artifact_tags(
        &self,
        id: &str,
        tags: &[String],
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            self.prepare_write(id, lock_chat_id)?;
            let tags = normalize_tags(tags)?;
            let stored = serde_json::to_string(&tags)?;
            self.update_column(id, "tags", &stored, actor)?;
            self.read_artifact(id)
        })
    }

    pub fn duplicate_artifact(
        &self,
        id: &str,
        name: Option<&str>,
        actor: &ArtifactActor,
        lock_chat_id: Option<&str>,
    ) -> Result<ArtifactDocument> {
        with_gate(|| {
            let source = self.artifact_by_id(id)?;
            let copy_name = match name {
                Some(name) => normalize_name(name)?,
                None => self.unused_copy_name(&source.name, source.folder_id.as_deref())?,
            };
            let created = self.insert_artifact(
                &copy_name,
                source.folder_id.as_deref(),
                &source.tags,
                &source.body,
                actor,
            )?;
            if let Some(chat_id) = lock_chat_id {
                self.reserve_lock(&created, chat_id, LOCK_TTL)?;
            }
            self.read_artifact(&created)
        })
    }

    pub fn delete_artifact(&self, id: &str, lock_chat_id: Option<&str>) -> Result<bool> {
        with_gate(|| {
            if self.artifact_by_id(id).is_err() {
                return Ok(false);
            }
            self.prepare_write(id, lock_chat_id)?;
            let deleted = self
                .connection
                .execute("DELETE FROM artifacts WHERE id = ?1", [id])?;
            self.clear_one_lock(id);
            Ok(deleted > 0)
        })
    }

    pub fn create_artifact_folder(
        &self,
        name: &str,
        parent_id: Option<&str>,
        actor: &ArtifactActor,
    ) -> Result<ArtifactFolderRecord> {
        with_gate(|| {
            let actor = normalize_actor(actor)?;
            let name = normalize_name(name)?;
            self.ensure_folder(parent_id)?;
            self.ensure_folder_depth(parent_id)?;
            self.ensure_folder_capacity()?;
            self.ensure_folder_name(&name, parent_id, None)?;
            let id = Uuid::new_v4().to_string();
            let now = chrono::Utc::now().to_rfc3339();
            self.connection.execute(
                "INSERT INTO artifact_folders (id, parent_id, name, created_at, created_by_kind, created_by_chat_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, parent_id, name, now, actor.kind, actor.chat_id],
            )?;
            self.folder_by_id(&id)
        })
    }

    pub fn rename_artifact_folder(&self, id: &str, name: &str) -> Result<ArtifactFolderRecord> {
        with_gate(|| {
            let name = normalize_name(name)?;
            let current = self.folder_by_id(id)?;
            self.ensure_folder_name(&name, current.parent_id.as_deref(), Some(id))?;
            let updated = self.connection.execute(
                "UPDATE artifact_folders SET name = ?2 WHERE id = ?1",
                params![id, name],
            )?;
            if updated == 0 {
                return Err(missing_folder());
            }
            self.folder_by_id(id)
        })
    }

    pub fn move_artifact_folder(
        &self,
        id: &str,
        parent_id: Option<&str>,
    ) -> Result<ArtifactFolderRecord> {
        with_gate(|| {
            let current = self.folder_by_id(id)?;
            if parent_id == Some(id) {
                return Err(invalid("a folder cannot contain itself"));
            }
            self.ensure_folder(parent_id)?;
            self.ensure_not_descendant(id, parent_id)?;
            self.ensure_folder_depth(parent_id)?;
            self.ensure_folder_name(&current.name, parent_id, Some(id))?;
            self.connection.execute(
                "UPDATE artifact_folders SET parent_id = ?2 WHERE id = ?1",
                params![id, parent_id],
            )?;
            self.folder_by_id(id)
        })
    }

    pub fn delete_artifact_folder(&self, id: &str) -> Result<Vec<String>> {
        with_gate(|| {
            let _ = self.folder_by_id(id)?;
            let folder_ids = self.descendant_folder_ids(id)?;
            let mut artifact_ids = Vec::new();
            for folder_id in &folder_ids {
                let mut statement = self
                    .connection
                    .prepare("SELECT id FROM artifacts WHERE folder_id = ?1")?;
                let ids =
                    statement.query_map([folder_id.as_str()], |row| row.get::<_, String>(0))?;
                artifact_ids.extend(ids.collect::<std::result::Result<Vec<_>, _>>()?);
            }
            for artifact_id in &artifact_ids {
                if self.lock_view(artifact_id).is_some() {
                    return Err(invalid("a chat is writing an artifact in this folder"));
                }
            }
            self.connection
                .execute("DELETE FROM artifact_folders WHERE id = ?1", [id])?;
            for artifact_id in &artifact_ids {
                self.clear_one_lock(artifact_id);
            }
            Ok(artifact_ids)
        })
    }

    pub fn release_artifact_locks(&self, chat_id: &str) {
        let prefix = lock_prefix(&self.project_path);
        let mut locks = LOCKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.retain(|key, lock| !(key.starts_with(&prefix) && lock.chat_id == chat_id));
    }

    #[cfg(test)]
    fn reserve_for_test(&self, id: &str, chat_id: &str, ttl: Duration) -> Result<()> {
        self.reserve_lock(id, chat_id, ttl)
    }

    fn insert_artifact(
        &self,
        name: &str,
        folder_id: Option<&str>,
        tags: &[String],
        body: &str,
        actor: &ArtifactActor,
    ) -> Result<String> {
        let actor = normalize_actor(actor)?;
        let name = normalize_name(name)?;
        let tags = normalize_tags(tags)?;
        let body = normalize_body(body)?;
        self.ensure_folder(folder_id)?;
        self.ensure_artifact_capacity()?;
        self.ensure_artifact_name(&name, folder_id, None)?;
        let id = Uuid::new_v4().to_string();
        let now = chrono::Utc::now().to_rfc3339();
        let stored_tags = serde_json::to_string(&tags)?;
        self.connection.execute(
            "INSERT INTO artifacts (
                id, folder_id, name, body, tags, created_at, created_by_kind, created_by_chat_id,
                updated_at, updated_by_kind, updated_by_chat_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?6, ?7, ?8)",
            params![
                id,
                folder_id,
                name,
                body,
                stored_tags,
                now,
                actor.kind,
                actor.chat_id
            ],
        )?;
        Ok(id)
    }

    fn update_column(
        &self,
        id: &str,
        column: &str,
        value: &dyn rusqlite::types::ToSql,
        actor: &ArtifactActor,
    ) -> Result<()> {
        let actor = normalize_actor(actor)?;
        let now = chrono::Utc::now().to_rfc3339();
        let sql = format!(
            "UPDATE artifacts SET {column} = ?2, updated_at = ?3, updated_by_kind = ?4, updated_by_chat_id = ?5 WHERE id = ?1"
        );
        let updated = self
            .connection
            .execute(&sql, params![id, value, now, actor.kind, actor.chat_id])?;
        if updated == 0 {
            return Err(missing());
        }
        Ok(())
    }

    fn prepare_write(&self, id: &str, lock_chat_id: Option<&str>) -> Result<()> {
        let _ = self.artifact_by_id(id)?;
        if let Some(chat_id) = lock_chat_id {
            self.reserve_lock(id, chat_id, LOCK_TTL)?;
        } else if self.lock_view(id).is_some() {
            return Err(invalid(
                "this artifact is locked while a chat is writing it",
            ));
        }
        Ok(())
    }

    fn reserve_lock(&self, id: &str, chat_id: &str, ttl: Duration) -> Result<()> {
        let key = lock_key(&self.project_path, id);
        let mut locks = LOCKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = locks.get(&key) {
            if existing.expires_at > SystemTime::now() && existing.chat_id != chat_id {
                return Err(invalid("this artifact is locked by another chat"));
            }
        }
        locks.insert(
            key,
            WriteLock {
                chat_id: chat_id.to_string(),
                expires_at: SystemTime::now() + ttl,
            },
        );
        Ok(())
    }

    fn lock_view(&self, id: &str) -> Option<ArtifactLockView> {
        let key = lock_key(&self.project_path, id);
        let mut locks = LOCKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let existing = locks.get(&key)?.clone();
        if existing.expires_at <= SystemTime::now() {
            locks.remove(&key);
            return None;
        }
        Some(ArtifactLockView {
            chat_id: existing.chat_id,
            expires_at: chrono::DateTime::<chrono::Utc>::from(existing.expires_at).to_rfc3339(),
        })
    }

    fn clear_one_lock(&self, id: &str) {
        let key = lock_key(&self.project_path, id);
        let mut locks = LOCKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.remove(&key);
    }

    fn artifact_by_id(&self, id: &str) -> Result<ArtifactDocument> {
        self.connection
            .query_row(
                "SELECT id, folder_id, name, body, tags, created_at, created_by_kind, created_by_chat_id, \
                 updated_at, updated_by_kind, updated_by_chat_id FROM artifacts WHERE id = ?1",
                [id],
                map_document,
            )
            .optional()?
            .ok_or_else(missing)
    }

    fn folder_by_id(&self, id: &str) -> Result<ArtifactFolderRecord> {
        self.connection
            .query_row(
                "SELECT id, parent_id, name, created_at, created_by_kind, created_by_chat_id \
                 FROM artifact_folders WHERE id = ?1",
                [id],
                map_folder,
            )
            .optional()?
            .ok_or_else(missing_folder)
    }

    fn ensure_folder(&self, id: Option<&str>) -> Result<()> {
        let Some(id) = id else { return Ok(()) };
        if self.folder_by_id(id).is_err() {
            return Err(missing_folder());
        }
        Ok(())
    }

    fn ensure_artifact_capacity(&self) -> Result<()> {
        let count: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))?;
        if count >= MAX_ARTIFACTS {
            return Err(invalid(format!(
                "a project can hold at most {MAX_ARTIFACTS} artifacts"
            )));
        }
        Ok(())
    }

    fn ensure_folder_capacity(&self) -> Result<()> {
        let count: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM artifact_folders", [], |row| {
                    row.get(0)
                })?;
        if count >= MAX_FOLDERS {
            return Err(invalid(format!(
                "a project can hold at most {MAX_FOLDERS} artifact folders"
            )));
        }
        Ok(())
    }

    fn ensure_artifact_name(
        &self,
        name: &str,
        folder_id: Option<&str>,
        except: Option<&str>,
    ) -> Result<()> {
        let taken: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM artifacts WHERE name = ?1 COLLATE NOCASE AND ifnull(folder_id, '') = ifnull(?2, '') AND id != ifnull(?3, '')",
            params![name, folder_id, except],
            |row| row.get(0),
        )?;
        if taken > 0 {
            return Err(invalid(format!(
                "an artifact named {name} already exists in this folder"
            )));
        }
        Ok(())
    }

    fn ensure_folder_name(
        &self,
        name: &str,
        parent_id: Option<&str>,
        except: Option<&str>,
    ) -> Result<()> {
        let taken: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM artifact_folders WHERE name = ?1 COLLATE NOCASE AND ifnull(parent_id, '') = ifnull(?2, '') AND id != ifnull(?3, '')",
            params![name, parent_id, except],
            |row| row.get(0),
        )?;
        if taken > 0 {
            return Err(invalid(format!(
                "a folder named {name} already exists here"
            )));
        }
        Ok(())
    }

    fn ensure_folder_depth(&self, parent_id: Option<&str>) -> Result<()> {
        let Some(parent_id) = parent_id else {
            return Ok(());
        };
        if self.folder_depth(parent_id)? >= MAX_FOLDER_DEPTH {
            return Err(invalid(format!(
                "folders can be nested at most {MAX_FOLDER_DEPTH} levels"
            )));
        }
        Ok(())
    }

    fn folder_depth(&self, id: &str) -> Result<usize> {
        let mut depth = 0;
        let mut current = Some(id.to_string());
        let mut seen = HashSet::new();
        while let Some(id) = current {
            if !seen.insert(id.clone()) {
                return Err(invalid("folder cycle"));
            }
            depth += 1;
            current = self.connection.query_row(
                "SELECT parent_id FROM artifact_folders WHERE id = ?1",
                [&id],
                |row| row.get(0),
            )?;
        }
        Ok(depth)
    }

    fn ensure_not_descendant(&self, id: &str, parent_id: Option<&str>) -> Result<()> {
        let Some(mut current) = parent_id.map(str::to_string) else {
            return Ok(());
        };
        let mut seen = HashSet::new();
        loop {
            if current == id {
                return Err(invalid("a folder cannot be moved into itself"));
            }
            if !seen.insert(current.clone()) {
                return Err(invalid("folder cycle"));
            }
            let parent: Option<String> = self.connection.query_row(
                "SELECT parent_id FROM artifact_folders WHERE id = ?1",
                [&current],
                |row| row.get(0),
            )?;
            let Some(parent) = parent else { return Ok(()) };
            current = parent;
        }
    }

    fn descendant_folder_ids(&self, id: &str) -> Result<Vec<String>> {
        let mut pending = vec![id.to_string()];
        let mut all = Vec::new();
        while let Some(current) = pending.pop() {
            all.push(current.clone());
            let mut statement = self
                .connection
                .prepare("SELECT id FROM artifact_folders WHERE parent_id = ?1")?;
            let children = statement.query_map([&current], |row| row.get::<_, String>(0))?;
            pending.extend(children.collect::<std::result::Result<Vec<_>, _>>()?);
        }
        Ok(all)
    }

    fn unused_copy_name(&self, name: &str, folder_id: Option<&str>) -> Result<String> {
        let mut candidate = format!("{name} copy");
        let mut suffix = 2;
        while self
            .ensure_artifact_name(&candidate, folder_id, None)
            .is_err()
        {
            candidate = format!("{name} copy {suffix}");
            suffix += 1;
            if suffix > 100 {
                return Err(invalid("could not find a name for the copy"));
            }
            if candidate.chars().count() > MAX_NAME_CHARS {
                return Err(invalid("the copy name is too long"));
            }
        }
        Ok(candidate)
    }
}

fn with_gate<T>(body: impl FnOnce() -> Result<T>) -> Result<T> {
    let _guard = WRITE_GATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    body()
}

fn lock_prefix(path: &Path) -> String {
    format!("{}::", path.display())
}

fn lock_key(path: &Path, id: &str) -> String {
    format!("{}{id}", lock_prefix(path))
}

fn map_folder(row: &Row<'_>) -> rusqlite::Result<ArtifactFolderRecord> {
    Ok(ArtifactFolderRecord {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        name: row.get(2)?,
        created_at: row.get(3)?,
        created_by: actor_from(row.get(4)?, row.get(5)?),
    })
}

fn map_document(row: &Row<'_>) -> rusqlite::Result<ArtifactDocument> {
    let tags: String = row.get(4)?;
    Ok(ArtifactDocument {
        id: row.get(0)?,
        folder_id: row.get(1)?,
        name: row.get(2)?,
        body: row.get(3)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        created_at: row.get(5)?,
        created_by: actor_from(row.get(6)?, row.get(7)?),
        updated_at: row.get(8)?,
        updated_by: actor_from(row.get(9)?, row.get(10)?),
        lock: None,
    })
}

fn actor_from(kind: String, chat_id: Option<String>) -> ArtifactActor {
    ArtifactActor { kind, chat_id }
}

fn normalize_actor(actor: &ArtifactActor) -> Result<ArtifactActor> {
    match actor.kind.as_str() {
        "user" => Ok(ArtifactActor {
            kind: "user".into(),
            chat_id: None,
        }),
        "chat" => {
            let chat_id = actor
                .chat_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let Some(chat_id) = chat_id else {
                return Err(invalid("a chat actor needs a chat id"));
            };
            Ok(ArtifactActor {
                kind: "chat".into(),
                chat_id: Some(chat_id.to_string()),
            })
        }
        _ => Err(invalid("artifact actor must be user or chat")),
    }
}

fn normalize_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("a name is required"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(invalid(format!(
            "a name must be {MAX_NAME_CHARS} characters or fewer"
        )));
    }
    if name
        .chars()
        .any(|character| character.is_control() || character == '/' || character == '\\')
    {
        return Err(invalid(
            "a name cannot contain slashes or control characters",
        ));
    }
    Ok(name.to_string())
}

fn normalize_body(body: &str) -> Result<String> {
    if body.len() > MAX_BODY_BYTES {
        return Err(invalid(format!(
            "an artifact must be {MAX_BODY_BYTES} bytes or fewer"
        )));
    }
    Ok(body.to_string())
}

fn normalize_tags(tags: &[String]) -> Result<Vec<String>> {
    let mut clean = Vec::new();
    let mut seen = HashSet::new();
    for tag in tags {
        let tag = tag.trim();
        if tag.is_empty() {
            continue;
        }
        if tag.chars().count() > MAX_TAG_CHARS || tag.chars().any(char::is_control) {
            return Err(invalid(format!(
                "a tag must be {MAX_TAG_CHARS} characters or fewer"
            )));
        }
        let key = tag.to_lowercase();
        if seen.insert(key) {
            clean.push(tag.to_string());
        }
    }
    if clean.len() > MAX_TAGS {
        return Err(invalid(format!(
            "an artifact can have at most {MAX_TAGS} tags"
        )));
    }
    Ok(clean)
}

fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Project(message.into())
}

fn missing() -> WitnessError {
    invalid("artifact was not found")
}

fn missing_folder() -> WitnessError {
    invalid("artifact folder was not found")
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_database;

    const FINDING: &str = "# Stored XSS in profile bio\n\nThe bio field renders HTML unescaped.\n";

    fn user() -> ArtifactActor {
        ArtifactActor {
            kind: "user".into(),
            chat_id: None,
        }
    }

    fn chat(chat_id: &str) -> ArtifactActor {
        ArtifactActor {
            kind: "chat".into(),
            chat_id: Some(chat_id.into()),
        }
    }

    fn create(database: &Database, name: &str, folder_id: Option<&str>) -> ArtifactDocument {
        database
            .create_artifact(name, folder_id, &[], FINDING, &user(), None)
            .expect("create artifact")
    }

    fn folder(database: &Database, name: &str, parent_id: Option<&str>) -> ArtifactFolderRecord {
        database
            .create_artifact_folder(name, parent_id, &user())
            .expect("create folder")
    }

    fn tags(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    mod create_artifact {
        use super::*;

        #[test]
        fn records_the_creator_as_the_last_editor() {
            let (_dir, database) = temp_database();

            let document = database
                .create_artifact("XSS finding", None, &[], FINDING, &chat("chat-1"), None)
                .unwrap();

            assert_eq!(document.created_by, chat("chat-1"));
            assert_eq!(document.updated_by, chat("chat-1"));
        }

        #[test]
        fn validates_the_name() {
            let longest = "n".repeat(64);
            let too_long = "n".repeat(65);
            let cases = [
                ("longest name", longest.as_str(), true),
                ("blank", "   ", false),
                ("over 64 characters", too_long.as_str(), false),
                ("slash", "xss/profile", false),
                ("backslash", "xss\\profile", false),
                ("control character", "xss\tprofile", false),
            ];
            let (_dir, database) = temp_database();

            for (name, artifact_name, valid) in cases {
                let result =
                    database.create_artifact(artifact_name, None, &[], FINDING, &user(), None);

                assert_eq!(result.is_ok(), valid, "{name}");
            }
        }

        #[test]
        fn rejects_a_name_already_used_in_the_folder_ignoring_case() {
            let (_dir, database) = temp_database();
            create(&database, "XSS finding", None);

            let result = database.create_artifact("xss FINDING", None, &[], FINDING, &user(), None);

            assert!(result.is_err());
        }

        #[test]
        fn allows_the_same_name_in_another_folder() {
            let (_dir, database) = temp_database();
            let archive = folder(&database, "Archive", None);
            create(&database, "XSS finding", None);

            let result = database.create_artifact(
                "XSS finding",
                Some(&archive.id),
                &[],
                FINDING,
                &user(),
                None,
            );

            assert!(result.is_ok());
        }

        #[test]
        fn accepts_a_body_of_at_most_64_kib() {
            let (_dir, database) = temp_database();
            let largest = "a".repeat(MAX_BODY_BYTES);
            let too_large = "a".repeat(MAX_BODY_BYTES + 1);

            let accepted = database.create_artifact("Largest", None, &[], &largest, &user(), None);
            let rejected =
                database.create_artifact("Too large", None, &[], &too_large, &user(), None);

            assert!(accepted.is_ok());
            assert!(rejected.is_err());
        }

        #[test]
        fn trims_tags_and_drops_duplicates_ignoring_case() {
            let (_dir, database) = temp_database();

            let document = database
                .create_artifact(
                    "XSS finding",
                    None,
                    &tags(&[" xss ", "XSS", "", "profile"]),
                    FINDING,
                    &user(),
                    None,
                )
                .unwrap();

            assert_eq!(document.tags, ["xss", "profile"]);
        }

        #[test]
        fn rejects_invalid_tags() {
            let too_many: Vec<String> = (1..=13).map(|number| format!("tag-{number}")).collect();
            let cases = [
                ("more than 12 tags", too_many),
                ("tag over 32 characters", vec!["t".repeat(33)]),
                ("control character", vec!["stored\nxss".into()]),
            ];
            let (_dir, database) = temp_database();

            for (name, tags) in cases {
                let result =
                    database.create_artifact("XSS finding", None, &tags, FINDING, &user(), None);

                assert!(result.is_err(), "{name}");
            }
        }

        #[test]
        fn rejects_an_invalid_actor() {
            let cases = [
                (
                    "chat without id",
                    ArtifactActor {
                        kind: "chat".into(),
                        chat_id: Some("  ".into()),
                    },
                ),
                (
                    "unknown kind",
                    ArtifactActor {
                        kind: "plugin".into(),
                        chat_id: None,
                    },
                ),
            ];
            let (_dir, database) = temp_database();

            for (name, actor) in cases {
                let result =
                    database.create_artifact("XSS finding", None, &[], FINDING, &actor, None);

                assert!(result.is_err(), "{name}");
            }
        }

        #[test]
        fn rejects_an_unknown_folder() {
            let (_dir, database) = temp_database();

            let result = database.create_artifact(
                "XSS finding",
                Some("unknown"),
                &[],
                FINDING,
                &user(),
                None,
            );

            assert!(result.is_err());
        }

        #[test]
        fn allows_at_most_100_artifacts_per_project() {
            let (_dir, database) = temp_database();
            for number in 1..=100 {
                create(&database, &format!("Finding {number}"), None);
            }

            let result = database.create_artifact("Finding 101", None, &[], FINDING, &user(), None);

            assert!(result.is_err());
        }
    }

    mod edits {
        use super::*;

        #[test]
        fn replacing_the_body_records_the_new_editor_and_keeps_the_creator() {
            let (_dir, database) = temp_database();
            let document = database
                .create_artifact("XSS finding", None, &[], FINDING, &chat("chat-1"), None)
                .unwrap();

            let edited = database
                .replace_artifact_body(&document.id, "# Fixed in release 2.4\n", &user(), None)
                .unwrap();

            assert_eq!(edited.created_by, chat("chat-1"));
            assert_eq!(edited.updated_by, user());
        }

        #[test]
        fn patch_replaces_the_single_occurrence_of_the_text() {
            let (_dir, database) = temp_database();
            let document = create(&database, "XSS finding", None);

            let patched = database
                .patch_artifact_body(
                    &document.id,
                    "renders HTML unescaped",
                    "escapes HTML since 2.4",
                    &user(),
                    None,
                )
                .unwrap();

            assert_eq!(
                patched.body,
                "# Stored XSS in profile bio\n\nThe bio field escapes HTML since 2.4.\n"
            );
        }

        #[test]
        fn patch_rejects_text_that_does_not_match_exactly_once() {
            let cases = [
                ("empty", ""),
                ("missing", "SQL injection"),
                ("ambiguous", "bio"),
            ];
            let (_dir, database) = temp_database();
            let document = create(&database, "XSS finding", None);

            for (name, find) in cases {
                let result =
                    database.patch_artifact_body(&document.id, find, "redacted", &user(), None);

                assert!(result.is_err(), "{name}");
            }
        }

        #[test]
        fn rename_allows_changing_only_the_case_of_its_own_name() {
            let (_dir, database) = temp_database();
            let document = create(&database, "xss finding", None);

            let renamed = database
                .rename_artifact(&document.id, "XSS Finding", &user(), None)
                .unwrap();

            assert_eq!(renamed.name, "XSS Finding");
        }

        #[test]
        fn rename_rejects_the_name_of_a_sibling() {
            let (_dir, database) = temp_database();
            create(&database, "XSS finding", None);
            let other = create(&database, "IDOR finding", None);

            assert!(database
                .rename_artifact(&other.id, "XSS finding", &user(), None)
                .is_err());
        }

        #[test]
        fn move_rejects_a_folder_that_already_holds_the_name() {
            let (_dir, database) = temp_database();
            let archive = folder(&database, "Archive", None);
            create(&database, "XSS finding", Some(&archive.id));
            let document = create(&database, "XSS finding", None);

            assert!(database
                .move_artifact(&document.id, Some(&archive.id), &user(), None)
                .is_err());
        }

        #[test]
        fn set_tags_replaces_every_tag() {
            let (_dir, database) = temp_database();
            let document = database
                .create_artifact(
                    "XSS finding",
                    None,
                    &tags(&["xss", "draft"]),
                    FINDING,
                    &user(),
                    None,
                )
                .unwrap();

            let tagged = database
                .set_artifact_tags(&document.id, &tags(&["xss", "reported"]), &user(), None)
                .unwrap();

            assert_eq!(tagged.tags, ["xss", "reported"]);
        }

        #[test]
        fn edits_reject_an_unknown_artifact() {
            let (_dir, database) = temp_database();

            assert!(database
                .replace_artifact_body("unknown", FINDING, &user(), None)
                .is_err());
        }
    }

    mod duplicate_artifact {
        use super::*;

        #[test]
        fn names_copies_after_the_original_without_clashing() {
            let (_dir, database) = temp_database();
            let original = create(&database, "XSS finding", None);

            let first = database
                .duplicate_artifact(&original.id, None, &user(), None)
                .unwrap();
            let second = database
                .duplicate_artifact(&original.id, None, &user(), None)
                .unwrap();

            assert_eq!(first.name, "XSS finding copy");
            assert_eq!(second.name, "XSS finding copy 2");
        }

        #[test]
        fn copies_the_body_and_tags_into_the_same_folder() {
            let (_dir, database) = temp_database();
            let reports = folder(&database, "Reports", None);
            let original = database
                .create_artifact(
                    "XSS finding",
                    Some(&reports.id),
                    &tags(&["xss"]),
                    FINDING,
                    &user(),
                    None,
                )
                .unwrap();

            let copy = database
                .duplicate_artifact(&original.id, Some("XSS finding (retest)"), &user(), None)
                .unwrap();

            assert_eq!(
                (copy.folder_id, copy.body, copy.tags),
                (original.folder_id, original.body, original.tags)
            );
        }
    }

    mod delete_artifact {
        use super::*;

        #[test]
        fn removes_the_artifact_from_the_library() {
            let (_dir, database) = temp_database();
            let document = create(&database, "XSS finding", None);

            assert!(database.delete_artifact(&document.id, None).unwrap());

            assert!(database.list_artifacts().unwrap().artifacts.is_empty());
        }

        #[test]
        fn returns_false_for_an_unknown_artifact() {
            let (_dir, database) = temp_database();

            assert!(!database.delete_artifact("unknown", None).unwrap());
        }
    }

    mod list_artifacts {
        use super::*;

        #[test]
        fn sorts_artifacts_by_name_ignoring_case() {
            let (_dir, database) = temp_database();
            for name in ["xss finding", "IDOR finding", "Auth notes"] {
                create(&database, name, None);
            }

            let names: Vec<String> = database
                .list_artifacts()
                .unwrap()
                .artifacts
                .into_iter()
                .map(|artifact| artifact.name)
                .collect();

            assert_eq!(names, ["Auth notes", "IDOR finding", "xss finding"]);
        }
    }

    mod write_locks {
        use super::*;

        fn locked_by_chat(database: &Database, chat_id: &str) -> ArtifactDocument {
            database
                .create_artifact(
                    "XSS finding",
                    None,
                    &[],
                    FINDING,
                    &chat(chat_id),
                    Some(chat_id),
                )
                .unwrap()
        }

        #[test]
        fn creating_with_a_lock_reserves_the_artifact_for_the_chat() {
            let (_dir, database) = temp_database();

            let document = locked_by_chat(&database, "chat-1");

            assert_eq!(
                document.lock.map(|lock| lock.chat_id).as_deref(),
                Some("chat-1")
            );
        }

        #[test]
        fn a_lock_blocks_writes_from_another_chat() {
            let (_dir, database) = temp_database();
            let document = locked_by_chat(&database, "chat-1");

            let result = database.replace_artifact_body(
                &document.id,
                FINDING,
                &chat("chat-2"),
                Some("chat-2"),
            );

            assert!(result.is_err());
        }

        #[test]
        fn a_lock_blocks_writes_from_the_user() {
            let (_dir, database) = temp_database();
            let document = locked_by_chat(&database, "chat-1");

            let result = database.replace_artifact_body(&document.id, FINDING, &user(), None);

            assert!(result.is_err());
        }

        #[test]
        fn the_lock_holder_can_keep_writing() {
            let (_dir, database) = temp_database();
            let document = locked_by_chat(&database, "chat-1");

            let result = database.replace_artifact_body(
                &document.id,
                FINDING,
                &chat("chat-1"),
                Some("chat-1"),
            );

            assert!(result.is_ok());
        }

        #[test]
        fn an_expired_lock_no_longer_blocks_the_user() {
            let (_dir, database) = temp_database();
            let document = create(&database, "XSS finding", None);
            database
                .reserve_for_test(&document.id, "chat-1", Duration::ZERO)
                .unwrap();

            let result = database.replace_artifact_body(&document.id, FINDING, &user(), None);

            assert!(result.is_ok());
        }

        #[test]
        fn releasing_a_chats_locks_lets_the_user_write() {
            let (_dir, database) = temp_database();
            let document = locked_by_chat(&database, "chat-1");

            database.release_artifact_locks("chat-1");

            assert!(database
                .replace_artifact_body(&document.id, FINDING, &user(), None)
                .is_ok());
        }

        #[test]
        fn reopening_the_project_clears_its_locks() {
            let (dir, database) = temp_database();
            let document = locked_by_chat(&database, "chat-1");
            drop(database);

            let reopened = Database::open(dir.path()).unwrap();

            assert!(reopened
                .replace_artifact_body(&document.id, FINDING, &user(), None)
                .is_ok());
        }

        #[test]
        fn a_folder_cannot_be_deleted_while_a_chat_writes_an_artifact_inside_it() {
            let (_dir, database) = temp_database();
            let reports = folder(&database, "Reports", None);
            let drafts = folder(&database, "Drafts", Some(&reports.id));
            database
                .create_artifact(
                    "XSS finding",
                    Some(&drafts.id),
                    &[],
                    FINDING,
                    &chat("chat-1"),
                    Some("chat-1"),
                )
                .unwrap();

            assert!(database.delete_artifact_folder(&reports.id).is_err());
        }
    }

    mod folders {
        use super::*;

        #[test]
        fn create_rejects_a_name_already_used_under_the_same_parent() {
            let (_dir, database) = temp_database();
            folder(&database, "Reports", None);

            assert!(database
                .create_artifact_folder("reports", None, &user())
                .is_err());
        }

        #[test]
        fn create_allows_eight_levels_of_nesting_but_not_nine() {
            let (_dir, database) = temp_database();
            let mut parent: Option<String> = None;
            for level in 1..=8 {
                let created = folder(&database, &format!("Level {level}"), parent.as_deref());
                parent = Some(created.id);
            }

            let ninth = database.create_artifact_folder("Level 9", parent.as_deref(), &user());

            assert!(ninth.is_err());
        }

        #[test]
        fn rename_rejects_the_name_of_a_sibling() {
            let (_dir, database) = temp_database();
            folder(&database, "Reports", None);
            let drafts = folder(&database, "Drafts", None);

            assert!(database
                .rename_artifact_folder(&drafts.id, "Reports")
                .is_err());
        }

        #[test]
        fn move_rejects_the_folder_itself_or_one_of_its_descendants() {
            let (_dir, database) = temp_database();
            let reports = folder(&database, "Reports", None);
            let drafts = folder(&database, "Drafts", Some(&reports.id));

            for target in [&reports.id, &drafts.id] {
                assert!(database
                    .move_artifact_folder(&reports.id, Some(target))
                    .is_err());
            }
        }

        #[test]
        fn delete_removes_every_artifact_beneath_the_folder() {
            let (_dir, database) = temp_database();
            let reports = folder(&database, "Reports", None);
            let drafts = folder(&database, "Drafts", Some(&reports.id));
            let top = create(&database, "Summary", Some(&reports.id));
            let nested = create(&database, "XSS finding", Some(&drafts.id));
            create(&database, "Scope notes", None);

            let mut removed = database.delete_artifact_folder(&reports.id).unwrap();

            removed.sort();
            let mut expected = vec![top.id, nested.id];
            expected.sort();
            assert_eq!(removed, expected);
            let remaining: Vec<String> = database
                .list_artifacts()
                .unwrap()
                .artifacts
                .into_iter()
                .map(|artifact| artifact.name)
                .collect();
            assert_eq!(remaining, ["Scope notes"]);
        }
    }
}
