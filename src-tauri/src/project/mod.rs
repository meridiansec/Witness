use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::sync::MutexGuard;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    database::Database,
    error::{Result, WitnessError},
    event_bus::{Event, ProjectEvent},
    state::{AppState, ProjectState},
    worker::{check_cancelled, Task},
};

pub mod update_resume;
mod working_copy;
pub use update_resume::UpdateResume;
pub use working_copy::{
    mark_dirty as mark_working_copy_dirty, ArchiveStatus, RecoverableCopy, DEMO_MARKER,
    STALE_RETENTION,
};

const PROJECT_MARKER: &str = ".witness-project";
const TRASH_PREFIX: &str = ".witness-trash-";
pub const PROJECT_EXTENSION: &str = "wns";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub name: String,
    pub path: PathBuf,
    pub display_path: PathBuf,
    pub archive_path: Option<PathBuf>,
    pub owned_path: bool,
}

#[derive(Debug, Clone)]
pub struct Recovery {
    pub info: ProjectInfo,
    pub temporary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecentProject {
    pub name: String,
    pub path: String,
    pub last_opened: String,
}

const CHECKPOINT_ATTEMPTS: u32 = 3;
const CHECKPOINT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

pub async fn checkpoint_for_archive(state: &AppState) -> Result<MutexGuard<'_, Option<Database>>> {
    let mut attempt = 1;
    loop {
        let guard = state.database.lock().await;
        let result = guard.as_ref().map_or(Ok(()), Database::checkpoint);
        match result {
            Ok(()) => return Ok(guard),
            Err(error @ WitnessError::CheckpointIncomplete { .. }) => {
                drop(guard);
                if attempt >= CHECKPOINT_ATTEMPTS {
                    return Err(WitnessError::Project(format!(
                        "the project database is busy with another read, so its newest changes could not be written out ({error}). Nothing was saved; try again in a moment."
                    )));
                }
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "checkpoint",
                    phase = "retry",
                    attempt,
                    error = %error,
                    "database checkpoint incomplete; retrying"
                );
                attempt += 1;
                tokio::time::sleep(CHECKPOINT_RETRY_DELAY).await;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn mark_saved(
    project: &mut ProjectState,
    working: &Path,
    archive: Option<&Path>,
    saved_generation: u64,
) -> bool {
    if project.save_generation != saved_generation
        || project.current_project_path.as_deref() != Some(working)
        || project.archive_path.as_deref() != archive
    {
        return false;
    }
    project.dirty = false;
    if let Some(archive) = archive {
        working_copy::mark_clean(working, archive);
    }
    true
}

pub async fn start_autosave(state: AppState) {
    if let Some(previous) = state.project_autosave_cancellation.lock().await.take() {
        previous.cancel();
        tracing::info!(
            target: "witness_lib::project",
            operation = "autosave",
            phase = "previous_loop_cancelled",
            "previous project autosave loop cancelled"
        );
    }
    let cancellation = CancellationToken::new();
    *state.project_autosave_cancellation.lock().await = Some(cancellation.clone());
    let configured_interval = state.project.read().await.autosave_interval_seconds.max(1);
    tracing::info!(
        target: "witness_lib::project",
        operation = "autosave",
        phase = "started",
        interval_seconds = configured_interval,
        "project autosave loop started"
    );
    tauri::async_runtime::spawn(async move {
        loop {
            let seconds = state.project.read().await.autosave_interval_seconds.max(1);
            tokio::select! {
                _ = cancellation.cancelled() => {
                    tracing::info!(
                        target: "witness_lib::project",
                        operation = "autosave",
                        phase = "stopped",
                        "project autosave loop stopped"
                    );
                    break;
                },
                _ = tokio::time::sleep(std::time::Duration::from_secs(seconds)) => {}
            }
            if cancellation.is_cancelled() {
                tracing::info!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "cancelled_before_save_lock",
                    "project autosave loop stopped before starting a cancelled tick"
                );
                break;
            }
            let project = state.project.read().await.clone();
            let Some(path) = project.current_project_path.clone() else {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "skipped_no_working_copy",
                    "project autosave tick skipped because no working copy is open"
                );
                continue;
            };
            if !project.dirty {
                tracing::debug!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "skipped_clean",
                    working_path = %path.display(),
                    "project autosave tick skipped because the project is clean"
                );
                continue;
            }
            tracing::info!(
                target: "witness_lib::project",
                operation = "autosave",
                phase = "tick",
                interval_seconds = seconds,
                working_path = %path.display(),
                archive_path = ?project.archive_path,
                dirty = project.dirty,
                "project autosave tick started"
            );
            let response = match state
                .task_queue
                .enqueue(
                    Task::SaveProject { path: path.clone() },
                    cancellation.child_token(),
                )
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    tracing::error!(
                        target: "witness_lib::project",
                        operation = "autosave",
                        phase = "enqueue",
                        working_path = %path.display(),
                        error = %error,
                        "project autosave failed to enqueue its working-copy task"
                    );
                    continue;
                }
            };
            let task_result = match response.await {
                Ok(result) => result,
                Err(error) => {
                    tracing::error!(
                        target: "witness_lib::project",
                        operation = "autosave",
                        phase = "worker_response",
                        working_path = %path.display(),
                        error = %error,
                        "project autosave worker did not return a result"
                    );
                    continue;
                }
            };
            if let Err(error) = task_result {
                tracing::error!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "working_copy_task",
                    working_path = %path.display(),
                    error = %error,
                    "project autosave working-copy task failed"
                );
                continue;
            }

            if cancellation.is_cancelled() {
                tracing::info!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "cancelled_before_save",
                    working_path = %path.display(),
                    "project autosave tick cancelled before acquiring the save lock"
                );
                break;
            }

            let _export_guard = tokio::select! {
                _ = cancellation.cancelled() => {
                    tracing::info!(
                        target: "witness_lib::project",
                        operation = "autosave",
                        phase = "cancelled_waiting_for_export_lock",
                        working_path = %path.display(),
                        "project autosave tick cancelled while another export ran"
                    );
                    break;
                }
                guard = state.project_export_lock.lock() => guard,
            };

            let mut auto_checkpoint_paused = false;
            let (save_generation, archive_path, project_name) = {
                let _save_guard = state.project_save_lock.lock().await;
                let current_project = state.project.read().await.clone();
                if current_project.current_project_path.as_ref() != Some(&path) {
                    tracing::info!(
                        target: "witness_lib::project",
                        operation = "autosave",
                        phase = "stale_working_copy",
                        working_path = %path.display(),
                        "project autosave tick skipped because the working copy changed"
                    );
                    continue;
                }
                if !current_project.dirty {
                    tracing::debug!(
                        target: "witness_lib::project",
                        operation = "autosave",
                        phase = "skipped_clean",
                        working_path = %path.display(),
                        "project autosave tick skipped because a save finished first"
                    );
                    continue;
                }
                {
                    let database_guard = state.database.lock().await;
                    if cancellation.is_cancelled() {
                        tracing::info!(
                            target: "witness_lib::project",
                            operation = "autosave",
                            phase = "cancelled_after_save_lock",
                            working_path = %path.display(),
                            "project autosave tick cancelled after acquiring the save lock"
                        );
                        break;
                    }
                    if let Some(database) = database_guard.as_ref() {
                        match database.checkpoint() {
                            Ok(()) => {}
                            Err(error @ WitnessError::CheckpointIncomplete { .. }) => {
                                tracing::warn!(
                                    target: "witness_lib::project",
                                    operation = "autosave",
                                    phase = "checkpoint_incomplete",
                                    working_path = %path.display(),
                                    error = %error,
                                    "project autosave skipped this tick because a reader held the checkpoint back"
                                );
                                continue;
                            }
                            Err(error) => {
                                tracing::error!(
                                    target: "witness_lib::project",
                                    operation = "autosave",
                                    phase = "checkpoint",
                                    working_path = %path.display(),
                                    error = %error,
                                    "project autosave failed while checkpointing the database"
                                );
                                continue;
                            }
                        }
                        tracing::info!(
                            target: "witness_lib::project",
                            operation = "autosave",
                            phase = "checkpoint_completed",
                            working_path = %path.display(),
                            "project autosave database checkpoint completed"
                        );
                        if let Err(error) = database.pause_auto_checkpoint() {
                            tracing::error!(
                                target: "witness_lib::project",
                                operation = "autosave",
                                phase = "pause_auto_checkpoint",
                                working_path = %path.display(),
                                error = %error,
                                "project autosave failed to pause automatic checkpoints"
                            );
                            continue;
                        }
                        auto_checkpoint_paused = true;
                    } else {
                        tracing::warn!(
                            target: "witness_lib::project",
                            operation = "autosave",
                            phase = "checkpoint_skipped",
                            working_path = %path.display(),
                            "project autosave is proceeding without an open database"
                        );
                    }
                }
                (
                    current_project.save_generation,
                    current_project.archive_path.clone(),
                    current_project.name.clone(),
                )
            };

            let archive_saved = if let Some(destination) = archive_path.clone() {
                let source = path.clone();
                let destination_for_task = destination.clone();
                let name = project_name.unwrap_or_else(|| "Witness Project".into());
                let cancellation = cancellation.child_token();
                match tokio::task::spawn_blocking(move || {
                    crate::export::export_witness_archive_cancellable(
                        &source,
                        &destination_for_task,
                        &name,
                        &cancellation,
                    )
                })
                .await
                {
                    Ok(Ok(())) => true,
                    Ok(Err(error)) => {
                        state
                            .event_bus
                            .publish(Event::Project(ProjectEvent::SaveFailed {
                                message: error.to_string(),
                            }));
                        tracing::error!(
                            target: "witness_lib::project",
                            operation = "autosave",
                            phase = "archive_export",
                            working_path = %path.display(),
                            destination = %destination.display(),
                            error = %error,
                            "project autosave failed while exporting the .wns archive"
                        );
                        false
                    }
                    Err(error) => {
                        tracing::error!(
                            target: "witness_lib::project",
                            operation = "autosave",
                            phase = "archive_task",
                            working_path = %path.display(),
                            destination = %destination.display(),
                            error = %error,
                            "project autosave archive task failed to complete"
                        );
                        false
                    }
                }
            } else {
                tracing::info!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "archive_skipped",
                    working_path = %path.display(),
                    "project autosave has no .wns destination yet"
                );
                true
            };
            if auto_checkpoint_paused {
                if let Some(database) = state.database.lock().await.as_ref() {
                    if let Err(error) = database.resume_auto_checkpoint() {
                        tracing::warn!(
                            target: "witness_lib::project",
                            operation = "autosave",
                            phase = "resume_auto_checkpoint",
                            working_path = %path.display(),
                            error = %error,
                            "project autosave failed to resume automatic checkpoints"
                        );
                    }
                }
            }
            if cancellation.is_cancelled() {
                tracing::info!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "cancelled_after_archive",
                    working_path = %path.display(),
                    "project autosave tick cancelled before publishing its result"
                );
                break;
            }
            if archive_saved {
                mark_saved(
                    &mut *state.project.write().await,
                    &path,
                    archive_path.as_deref(),
                    save_generation,
                );
                state.event_bus.publish(Event::Project(ProjectEvent::Saved {
                    path: archive_path
                        .clone()
                        .unwrap_or(path.clone())
                        .display()
                        .to_string(),
                }));
                tracing::info!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "completed",
                    working_path = %path.display(),
                    archive_path = ?archive_path,
                    "project autosave completed"
                );
            } else {
                tracing::error!(
                    target: "witness_lib::project",
                    operation = "autosave",
                    phase = "failed",
                    working_path = %path.display(),
                    archive_path = ?archive_path,
                    "project autosave did not produce a saved archive"
                );
            }
        }
    });
}

#[derive(Default)]
pub struct ProjectManager;

impl ProjectManager {
    pub async fn create_project(name: &str, path: &Path) -> Result<ProjectInfo> {
        if name.trim().is_empty() {
            return Err(WitnessError::Project("project name is required".into()));
        }
        if !is_witness_path(path) {
            return Err(WitnessError::Project(
                "Witness projects must use the .wns extension".into(),
            ));
        }
        Self::create_archive_project(name, path).await
    }

    async fn initialize_materialized_project(name: &str, path: &Path) -> Result<()> {
        if path.exists() && std::fs::read_dir(path)?.next().transpose()?.is_some() {
            return Err(WitnessError::Project(
                "the working directory must be empty".into(),
            ));
        }
        ensure_bodies_dirs(path).await?;
        tokio::fs::write(path.join(PROJECT_MARKER), name.as_bytes()).await?;
        Ok(())
    }

    async fn create_archive_project(name: &str, destination: &Path) -> Result<ProjectInfo> {
        if destination.exists() {
            return Err(WitnessError::Project(
                "the .wns project file already exists".into(),
            ));
        }
        let working_path =
            Self::new_materialized_path(working_copy::NEW_PREFIX, destination).await?;
        if let Err(error) = Self::initialize_materialized_project(name, &working_path).await {
            cleanup_materialized_path(&working_path).await;
            return Err(error);
        }
        let database = match crate::database::Database::open(&working_path) {
            Ok(database) => database,
            Err(error) => {
                cleanup_materialized_path(&working_path).await;
                return Err(error);
            }
        };
        if let Err(error) = database
            .register_project(name)
            .and_then(|_| database.checkpoint())
        {
            cleanup_materialized_path(&working_path).await;
            return Err(error);
        }
        if let Some(parent) = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            if let Err(error) = tokio::fs::create_dir_all(parent).await {
                cleanup_materialized_path(&working_path).await;
                return Err(error.into());
            }
        }
        let source = working_path.clone();
        let target = destination.to_path_buf();
        let project_name = name.to_string();
        let archive_result = tokio::task::spawn_blocking(move || {
            crate::export::export_witness_archive(&source, &target, &project_name)
        })
        .await
        .map_err(|error| WitnessError::Project(error.to_string()));
        let archive_result = match archive_result {
            Ok(result) => result,
            Err(error) => {
                cleanup_materialized_path(&working_path).await;
                return Err(error);
            }
        };
        if let Err(error) = archive_result {
            cleanup_materialized_path(&working_path).await;
            return Err(error);
        }
        working_copy::mark_clean(&working_path, destination);
        Ok(ProjectInfo {
            name: name.into(),
            path: working_path,
            display_path: destination.to_path_buf(),
            archive_path: Some(destination.to_path_buf()),
            owned_path: true,
        })
    }

    pub async fn load(path: &Path, cancellation: &CancellationToken) -> Result<ProjectInfo> {
        check_cancelled(cancellation)?;
        if !is_witness_path(path) {
            return Err(WitnessError::Project(
                "Witness projects must use the .wns extension".into(),
            ));
        }
        let working_path = Self::new_materialized_path(working_copy::OPEN_PREFIX, path).await?;
        let archive_path = path.to_path_buf();
        let destination = working_path.clone();
        let import_result = tokio::task::spawn_blocking(move || {
            crate::export::import_witness_archive(&archive_path, &destination)
        })
        .await
        .map_err(|error| WitnessError::Project(error.to_string()));
        let manifest = match import_result {
            Ok(Ok(manifest)) => manifest,
            Ok(Err(error)) => {
                cleanup_materialized_path(&working_path).await;
                return Err(error);
            }
            Err(error) => {
                cleanup_materialized_path(&working_path).await;
                return Err(error);
            }
        };
        if cancellation.is_cancelled() {
            cleanup_materialized_path(&working_path).await;
            return Err(WitnessError::Cancelled);
        }
        if !working_path.join(PROJECT_MARKER).is_file() {
            cleanup_materialized_path(&working_path).await;
            return Err(WitnessError::Project(
                "the .wns archive is missing its project marker".into(),
            ));
        }
        let manifest_name = manifest.project_name;
        let marker_content = tokio::fs::read_to_string(working_path.join(PROJECT_MARKER))
            .await
            .ok();
        let name = match marker_content.as_deref().map(str::trim) {
            Some(value) if !value.is_empty() => value.to_owned(),
            _ if !manifest_name.trim().is_empty() => manifest_name.clone(),
            _ => "Imported project".into(),
        };
        if let Err(error) = ensure_bodies_dirs(&working_path).await {
            cleanup_materialized_path(&working_path).await;
            return Err(error);
        }
        Ok(ProjectInfo {
            name,
            path: working_path,
            display_path: path.to_path_buf(),
            archive_path: Some(path.to_path_buf()),
            owned_path: true,
        })
    }

    pub async fn delete_project(path: &Path) -> Result<()> {
        if !is_witness_path(path) {
            return Err(WitnessError::Project(
                "Witness projects must use the .wns extension".into(),
            ));
        }
        if !path.is_file() {
            return Err(WitnessError::Project(
                "the project archive file does not exist".into(),
            ));
        }
        tokio::fs::remove_file(path).await?;
        Ok(())
    }

    pub async fn delete_materialized_project(path: &Path) -> Result<()> {
        if !path.join(PROJECT_MARKER).is_file() {
            tracing::error!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "validate_marker",
                working_path = %path.display(),
                marker = %path.join(PROJECT_MARKER).display(),
                error = "the working project marker is missing",
                "refusing to remove a working copy without its project marker"
            );
            return Err(WitnessError::Project(
                "refusing to delete a working directory without an Witness project marker".into(),
            ));
        }
        tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "remove_directory",
            working_path = %path.display(),
            "removing materialized project working copy"
        );
        let trash = path.with_file_name(format!("{TRASH_PREFIX}{}", Uuid::new_v4()));
        match tokio::fs::rename(path, &trash).await {
            Ok(()) => {
                working_copy::release(path);
                tokio::task::spawn_blocking(move || {
                    if let Err(error) = std::fs::remove_dir_all(&trash) {
                        tracing::warn!(
                            target: "witness_lib::project",
                            operation = "working_copy_cleanup",
                            phase = "remove_trashed_directory",
                            path = %trash.display(),
                            error = %error,
                            "failed to remove a trashed working copy; it is retried at startup"
                        );
                    }
                });
                tracing::info!(
                    target: "witness_lib::project",
                    operation = "working_copy_cleanup",
                    phase = "completed",
                    working_path = %path.display(),
                    "materialized project working copy moved aside for background removal"
                );
                return Ok(());
            }
            Err(error) => tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "rename_to_trash",
                working_path = %path.display(),
                error = %error,
                "could not move the working copy aside; removing it in place"
            ),
        }
        if let Err(error) = tokio::fs::remove_dir_all(path).await {
            tracing::error!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "remove_directory",
                working_path = %path.display(),
                error = %error,
                "failed to remove materialized project working copy"
            );
            return Err(error.into());
        }
        working_copy::release(path);
        tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "completed",
            working_path = %path.display(),
            "materialized project working copy removed"
        );
        Ok(())
    }

    pub fn sweep_stale_working_copies() {
        static SWEPT: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
        let mut swept = SWEPT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *swept {
            return;
        }
        for root in working_copy_roots() {
            working_copy::sweep_root(&root, STALE_RETENTION);
        }
        *swept = true;
    }

    pub fn list_recoverable_working_copies() -> Vec<RecoverableCopy> {
        Self::sweep_stale_working_copies();
        working_copy::list_recoverable(&working_copy_roots())
    }

    pub fn claim_recoverable_copy(id: &str, destination: Option<&Path>) -> Result<Recovery> {
        Self::sweep_stale_working_copies();
        claim_recoverable_in(&working_copy_roots(), id, destination)
    }

    pub fn relinquish_working_copy(path: &Path) {
        working_copy::relinquish(path);
    }

    pub fn discard_recoverable_copy(id: &str) -> Result<()> {
        Self::sweep_stale_working_copies();
        let path = working_copy::find_copy(&working_copy_roots(), id)?;
        working_copy::describe(&path)?;
        working_copy::discard(&path)
    }

    /// What to reopen after an update restarts the app, or `None` when the open
    /// project cannot be reopened (the guided tour's demo, or a project without an
    /// archive or session working copy).
    pub fn update_resume_for(project: &ProjectState) -> Option<UpdateResume> {
        let working = project.current_project_path.as_deref()?;
        if project.temporary {
            return working_copy::session_id(working)
                .map(|working_copy_id| UpdateResume::Temporary { working_copy_id });
        }
        project
            .archive_path
            .clone()
            .map(|path| UpdateResume::Project { path })
    }

    /// Waits until the previous instance has exited and released the working copy
    /// `id`, so it can be claimed. Returns false when it is still unavailable after
    /// `timeout`.
    pub fn wait_until_claimable(id: &str, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if working_copy::is_claimable(&working_copy_roots(), id) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    pub fn mark_working_copy_clean(path: &Path, archive: &Path) {
        working_copy::mark_clean(path, archive);
    }

    pub fn release_working_copy_lock(path: &Path) {
        working_copy::release(path);
    }

    /// Removes a working copy this instance created but could not finish preparing.
    pub async fn discard_unfinished_working_copy(path: &Path) {
        cleanup_materialized_path(path).await;
    }

    pub async fn rename_materialized_project(path: &Path, name: &str) -> Result<()> {
        if name.trim().is_empty() {
            return Err(WitnessError::Project("project name is required".into()));
        }
        if !path.join(PROJECT_MARKER).is_file() {
            return Err(WitnessError::Project(
                "the working project marker is missing".into(),
            ));
        }
        tokio::fs::write(path.join(PROJECT_MARKER), name.as_bytes()).await?;
        Ok(())
    }

    pub fn is_project(path: &Path) -> bool {
        is_witness_path(path) && path.is_file()
    }

    pub async fn create_temporary_project() -> Result<ProjectInfo> {
        let root = working_copy::sessions_root();
        tokio::fs::create_dir_all(&root).await?;
        let path = root.join(format!(
            "{}-{}",
            working_copy::SESSION_PREFIX,
            Uuid::new_v4()
        ));
        working_copy::acquire(&path, None, true)?;
        if let Err(error) = Self::initialize_materialized_project("Temporary session", &path).await
        {
            cleanup_materialized_path(&path).await;
            return Err(error);
        }
        Ok(ProjectInfo {
            name: "Temporary session".into(),
            path: path.clone(),
            display_path: path,
            archive_path: None,
            owned_path: true,
        })
    }

    async fn new_materialized_path(prefix: &str, archive: &Path) -> Result<PathBuf> {
        let root = working_copy::projects_root().ok_or_else(|| {
            WitnessError::Project("application data directory is unavailable".into())
        })?;
        tokio::fs::create_dir_all(&root).await?;
        let path = root.join(format!("{prefix}-{}", Uuid::new_v4()));
        working_copy::acquire(&path, Some(archive), false)?;
        Ok(path)
    }
}

fn working_copy_roots() -> Vec<PathBuf> {
    working_copy::projects_root()
        .into_iter()
        .chain(std::iter::once(working_copy::sessions_root()))
        .collect()
}

fn claim_recoverable_in(
    roots: &[PathBuf],
    id: &str,
    destination: Option<&Path>,
) -> Result<Recovery> {
    let working = working_copy::find_copy(roots, id)?;
    let copy = working_copy::describe(&working)?;
    if let Some(destination) = destination {
        if !is_witness_path(destination) {
            return Err(WitnessError::Project(
                "Witness projects must use the .wns extension".into(),
            ));
        }
        if destination.is_dir() || destination.starts_with(&working) {
            return Err(WitnessError::Project(
                "choose a .wns file path outside the working copy".into(),
            ));
        }
    }
    let (archive, temporary) = match destination {
        Some(destination) => (Some(destination.to_path_buf()), false),
        None if copy.temporary => (None, true),
        None if copy.archive_status.safe_to_write_back() => (copy.archive_path.clone(), false),
        None if copy.archive_status == ArchiveStatus::Changed => {
            return Err(WitnessError::Project(
                "the original project file changed after this work was last saved; use Save as… to keep both versions".into(),
            ));
        }
        None => {
            return Err(WitnessError::Project(
                "Witness cannot confirm the original project file is unchanged; use Save as… to keep both versions".into(),
            ));
        }
    };
    let Some(archive_or_session) = archive
        .clone()
        .or_else(|| temporary.then(|| working.clone()))
    else {
        return Err(WitnessError::Project(
            "choose where to save the recovered project".into(),
        ));
    };
    working_copy::claim(&working, archive.as_deref())?;
    let name = match (copy.temporary, archive.as_deref()) {
        (true, Some(archive)) => {
            let name = archive
                .file_stem()
                .map(|stem| stem.to_string_lossy().trim().to_owned())
                .filter(|stem| !stem.is_empty())
                .unwrap_or_else(|| "Recovered project".into());
            if let Err(error) = std::fs::write(working.join(PROJECT_MARKER), name.as_bytes()) {
                working_copy::relinquish(&working);
                return Err(error.into());
            }
            name
        }
        _ => copy.name,
    };
    tracing::info!(
        target: "witness_lib::project",
        operation = "working_copy_recovery",
        phase = "claimed",
        working_path = %working.display(),
        archive_path = ?archive,
        archive_status = ?copy.archive_status,
        temporary,
        "claimed an abandoned working copy for recovery"
    );
    Ok(Recovery {
        info: ProjectInfo {
            name,
            path: working,
            display_path: archive_or_session,
            archive_path: archive,
            owned_path: true,
        },
        temporary,
    })
}

pub fn track_saved_archives(state: AppState) {
    let mut events = state
        .event_bus
        .subscribe(Some(crate::event_bus::EventCategory::Project));
    tauri::async_runtime::spawn(async move {
        loop {
            let path = match events.recv().await {
                Ok(Event::Project(ProjectEvent::Saved { path })) => path,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let project = state.project.read().await;
            if project.dirty {
                continue;
            }
            if let (Some(working), Some(archive)) = (
                project.current_project_path.as_deref(),
                project.archive_path.as_deref(),
            ) {
                if archive.display().to_string() == path {
                    working_copy::mark_clean(working, archive);
                }
            }
        }
    });
}

fn is_witness_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION))
}

async fn ensure_bodies_dirs(path: &Path) -> Result<()> {
    tokio::fs::create_dir_all(path.join("bodies/requests")).await?;
    tokio::fs::create_dir_all(path.join("bodies/responses")).await?;
    Ok(())
}

async fn cleanup_materialized_path(path: &Path) {
    let result = tokio::fs::remove_dir_all(path).await;
    working_copy::release(path);
    if let Err(error) = result {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "materialization_failure",
                working_path = %path.display(),
                error = %error,
                "failed to remove a partial materialized project after an earlier operation failed"
            );
        }
    }
}

pub fn discard_clean_working_copy_on_exit(state: &AppState) {
    let Ok(_export_guard) = state.project_export_lock.try_lock() else {
        tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "exit_skipped_export",
            "exit cleanup skipped because a project save is in progress"
        );
        return;
    };
    let Ok(project) = state.project.try_read() else {
        tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "exit_skipped_busy",
            "exit cleanup skipped because the project state is busy"
        );
        return;
    };
    let Some(path) = project.current_project_path.clone() else {
        return;
    };
    let archive_up_to_date = !project.temporary
        && project.working_path_owned
        && !project.dirty
        && project
            .archive_path
            .as_ref()
            .is_some_and(|archive| archive.is_file());
    drop(project);
    if !archive_up_to_date {
        tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "exit_kept",
            working_path = %path.display(),
            "exit kept the working copy because it may hold unsaved work"
        );
        return;
    }
    match state.database.try_lock() {
        Ok(mut database) if state.database_reader.try_close() => *database = None,
        _ => {
            tracing::info!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "exit_skipped_busy",
                working_path = %path.display(),
                "exit cleanup skipped because the database is busy"
            );
            return;
        }
    }
    match working_copy::trash_without_waiting(&path) {
        Ok(()) => tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "exit_trashed",
            working_path = %path.display(),
            "exit moved the saved working copy to the trash"
        ),
        Err(error) => tracing::warn!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "exit_trash",
            working_path = %path.display(),
            error = %error,
            "exit could not move the working copy to the trash"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{BodyKind, DatabaseReaders, RequestMeta, ResponseMeta};
    use working_copy::tests::{
        abandoned_copy, copy_id, copy_without_lock, owner_exits, saved_archive, PROJECT_NAME,
    };

    /// A working copy materialized under the shared test projects root. Dropping it
    /// removes the directory, so a failing test does not leave copies behind.
    struct Materialized(ProjectInfo);

    impl Drop for Materialized {
        fn drop(&mut self) {
            working_copy::release(&self.0.path);
            let _ = std::fs::remove_dir_all(&self.0.path);
        }
    }

    async fn create(archive: &Path) -> Materialized {
        Materialized(
            ProjectManager::create_project(PROJECT_NAME, archive)
                .await
                .expect("create project"),
        )
    }

    async fn open(archive: &Path) -> Materialized {
        Materialized(
            ProjectManager::load(archive, &CancellationToken::new())
                .await
                .expect("open project"),
        )
    }

    fn save(working: &Path, archive: &Path) {
        crate::export::export_witness_archive(working, archive, PROJECT_NAME)
            .expect("save project archive");
    }

    mod create_project {
        use super::*;

        #[tokio::test]
        async fn writes_an_archive_that_reopens_under_the_project_name() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let _created = create(&archive).await;

            let opened = open(&archive).await;

            assert_eq!(opened.0.name, PROJECT_NAME);
        }

        #[tokio::test]
        async fn rejects_a_blank_name() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");

            let result = ProjectManager::create_project("   ", &archive).await;

            assert!(matches!(result, Err(WitnessError::Project(_))));
            assert!(!archive.exists());
        }

        #[tokio::test]
        async fn rejects_a_path_without_the_wns_extension() {
            let root = tempfile::tempdir().unwrap();

            for name in ["review.zip", "review.witness", "review"] {
                let path = root.path().join(name);

                let result = ProjectManager::create_project(PROJECT_NAME, &path).await;

                assert!(matches!(result, Err(WitnessError::Project(_))), "{name}");
            }
        }

        #[tokio::test]
        async fn refuses_to_overwrite_an_existing_file() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());

            let result = ProjectManager::create_project(PROJECT_NAME, &archive).await;

            assert!(result.is_err());
            assert_eq!(std::fs::read(&archive).unwrap(), b"saved project");
        }

        #[tokio::test]
        async fn creates_missing_parent_folders() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("engagements/payments/review.wns");

            let _created = create(&archive).await;

            assert!(archive.is_file());
        }

        #[tokio::test]
        async fn can_be_recovered_to_its_archive_after_a_crash() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let created = create(&archive).await;
            mark_working_copy_dirty(&created.0.path);
            owner_exits(&created.0.path);
            let roots = [created.0.path.parent().unwrap().to_path_buf()];

            let recovery = claim_recoverable_in(&roots, &copy_id(&created.0.path), None).unwrap();

            assert_eq!(recovery.info.archive_path, Some(archive));
        }
    }

    mod load {
        use super::*;

        fn record_exchange(database: &mut Database, response_body: &[u8]) {
            let request_path = database
                .body_store()
                .write_body(BodyKind::Request, "request-1", b"")
                .unwrap();
            let response_path = database
                .body_store()
                .write_body(BodyKind::Response, "response-1", response_body)
                .unwrap();
            database
                .insert_exchange(
                    &RequestMeta {
                        id: "request-1".into(),
                        url: "https://api.example.com/v1/accounts".into(),
                        method: "GET".into(),
                        host: "api.example.com".into(),
                        path: "/v1/accounts".into(),
                        ip: None,
                        timestamp: chrono::Utc::now().to_rfc3339(),
                        headers: b"GET /v1/accounts HTTP/1.1\r\nHost: api.example.com\r\n\r\n"
                            .to_vec(),
                        body_path: request_path,
                        scoped: true,
                    },
                    &ResponseMeta {
                        id: "response-1".into(),
                        request_id: "request-1".into(),
                        status: 200,
                        mime_type: "application/json".into(),
                        duration_ms: 42,
                        size: response_body.len(),
                        headers: b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n"
                            .to_vec(),
                        body_path: response_path,
                    },
                )
                .unwrap();
        }

        #[tokio::test]
        async fn opens_the_archive_in_its_own_working_copy() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let created = create(&archive).await;

            let opened = open(&archive).await;

            assert_ne!(opened.0.path, created.0.path);
            assert!(opened.0.path.join(PROJECT_MARKER).is_file());
        }

        #[tokio::test]
        async fn restores_files_saved_from_the_working_copy() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let created = create(&archive).await;
            let workspace = br#"{"activeView":"history"}"#;
            std::fs::write(created.0.path.join("workspace.json"), workspace).unwrap();
            save(&created.0.path, &archive);

            let opened = open(&archive).await;

            assert_eq!(
                std::fs::read(opened.0.path.join("workspace.json")).unwrap(),
                workspace
            );
        }

        #[tokio::test]
        async fn restores_captured_exchanges_with_their_bodies() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let created = create(&archive).await;
            let response_body = br#"{"accounts":[]}"#;
            {
                let mut database = Database::open(&created.0.path).unwrap();
                record_exchange(&mut database, response_body);
                database.checkpoint().unwrap();
            }
            save(&created.0.path, &archive);
            // Removing the original copy proves the bodies are read from the archive.
            drop(created);

            let opened = open(&archive).await;
            let database = Database::open(&opened.0.path).unwrap();
            database.rebase_body_paths_to_project().unwrap();

            let detail = database.get_detail("request-1").unwrap().unwrap();
            assert!(detail.response.ends_with(response_body));
        }

        #[tokio::test]
        async fn names_the_project_from_the_manifest_when_the_marker_is_blank() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let created = create(&archive).await;
            std::fs::write(created.0.path.join(PROJECT_MARKER), "").unwrap();
            crate::export::export_witness_archive(&created.0.path, &archive, "Payments API")
                .unwrap();

            let opened = open(&archive).await;

            assert_eq!(opened.0.name, "Payments API");
        }

        #[tokio::test]
        async fn rejects_an_archive_without_a_project_marker() {
            let root = tempfile::tempdir().unwrap();
            let source = root.path().join("not-a-project");
            std::fs::create_dir(&source).unwrap();
            std::fs::write(source.join("workspace.json"), b"{}").unwrap();
            let archive = root.path().join("review.wns");
            save(&source, &archive);

            let result = ProjectManager::load(&archive, &CancellationToken::new()).await;

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[tokio::test]
        async fn rejects_a_path_without_the_wns_extension() {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("review.zip");
            std::fs::write(&path, b"saved project").unwrap();

            let result = ProjectManager::load(&path, &CancellationToken::new()).await;

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[tokio::test]
        async fn stops_when_cancelled_before_opening() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let _created = create(&archive).await;
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result = ProjectManager::load(&archive, &cancellation).await;

            assert!(matches!(result, Err(WitnessError::Cancelled)));
        }
    }

    mod delete_project {
        use super::*;

        #[tokio::test]
        async fn removes_the_archive() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());

            ProjectManager::delete_project(&archive).await.unwrap();

            assert!(!archive.exists());
        }

        #[tokio::test]
        async fn refuses_a_file_without_the_wns_extension() {
            let root = tempfile::tempdir().unwrap();
            let other = root.path().join("notes.txt");
            std::fs::write(&other, b"meeting notes").unwrap();

            let result = ProjectManager::delete_project(&other).await;

            assert!(result.is_err());
            assert!(other.exists());
        }

        #[tokio::test]
        async fn reports_a_missing_archive() {
            let root = tempfile::tempdir().unwrap();

            let result = ProjectManager::delete_project(&root.path().join("review.wns")).await;

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }
    }

    mod delete_materialized_project {
        use super::*;

        #[tokio::test]
        async fn removes_the_working_copy() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), working_copy::OPEN_PREFIX);

            ProjectManager::delete_materialized_project(&working)
                .await
                .unwrap();

            assert!(!working.exists());
        }

        #[tokio::test]
        async fn refuses_a_directory_without_a_project_marker() {
            let root = tempfile::tempdir().unwrap();
            let folder = root.path().join("documents");
            std::fs::create_dir(&folder).unwrap();

            let result = ProjectManager::delete_materialized_project(&folder).await;

            assert!(result.is_err());
            assert!(folder.exists());
        }
    }

    mod rename_materialized_project {
        use super::*;

        #[tokio::test]
        async fn a_renamed_project_reopens_under_its_new_name() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            let created = create(&archive).await;

            ProjectManager::rename_materialized_project(&created.0.path, "Payments API retest")
                .await
                .unwrap();
            save(&created.0.path, &archive);

            assert_eq!(open(&archive).await.0.name, "Payments API retest");
        }

        #[tokio::test]
        async fn rejects_a_blank_name() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), working_copy::OPEN_PREFIX);

            let result = ProjectManager::rename_materialized_project(&working, " ").await;

            assert!(result.is_err());
            assert_eq!(
                std::fs::read_to_string(working.join(PROJECT_MARKER)).unwrap(),
                PROJECT_NAME
            );
        }
    }

    mod is_project {
        use super::*;

        #[test]
        fn accepts_only_existing_files_with_the_wns_extension() {
            let root = tempfile::tempdir().unwrap();
            for file in ["review.wns", "upper.WNS", "review.zip"] {
                std::fs::write(root.path().join(file), b"saved project").unwrap();
            }
            std::fs::create_dir(root.path().join("folder.wns")).unwrap();
            let cases = [
                ("review.wns", true),
                ("upper.WNS", true),
                ("missing.wns", false),
                ("review.zip", false),
                ("folder.wns", false),
            ];

            for (name, expected) in cases {
                assert_eq!(
                    ProjectManager::is_project(&root.path().join(name)),
                    expected,
                    "{name}"
                );
            }
        }
    }

    mod create_temporary_project {
        use super::*;

        #[tokio::test]
        async fn starts_a_session_that_has_no_archive() {
            let session = Materialized(ProjectManager::create_temporary_project().await.unwrap());

            assert_eq!(session.0.archive_path, None);
            assert!(session.0.path.join(PROJECT_MARKER).is_file());
        }
    }

    mod update_resume_for {
        use super::*;

        fn open(working: &Path, archive: Option<&Path>, temporary: bool) -> ProjectState {
            ProjectState {
                current_project_path: Some(working.to_path_buf()),
                archive_path: archive.map(Path::to_path_buf),
                temporary,
                ..ProjectState::default()
            }
        }

        #[test]
        fn reopens_a_temporary_session_from_its_working_copy() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), working_copy::SESSION_PREFIX);

            let resume = ProjectManager::update_resume_for(&open(&working, None, true));

            assert_eq!(
                resume,
                Some(UpdateResume::Temporary {
                    working_copy_id: copy_id(&working)
                })
            );
        }

        #[test]
        fn reopens_a_saved_project_from_its_archive() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = copy_without_lock(root.path(), working_copy::OPEN_PREFIX);

            let resume = ProjectManager::update_resume_for(&open(&working, Some(&archive), false));

            assert_eq!(resume, Some(UpdateResume::Project { path: archive }));
        }

        #[test]
        fn reopens_a_temporary_session_saved_to_an_archive_as_that_project() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = copy_without_lock(root.path(), working_copy::SESSION_PREFIX);

            let resume = ProjectManager::update_resume_for(&open(&working, Some(&archive), false));

            assert_eq!(resume, Some(UpdateResume::Project { path: archive }));
        }

        #[test]
        fn does_not_reopen_the_guided_tour_demo() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), working_copy::SESSION_PREFIX);
            std::fs::write(working.join(DEMO_MARKER), b"").unwrap();

            assert_eq!(
                ProjectManager::update_resume_for(&open(&working, None, true)),
                None
            );
        }

        #[test]
        fn has_nothing_to_reopen_without_a_project() {
            assert_eq!(
                ProjectManager::update_resume_for(&ProjectState::default()),
                None
            );
        }
    }

    mod claim_recoverable_in {
        use super::*;

        fn recover(root: &Path, working: &Path, destination: Option<&Path>) -> Result<Recovery> {
            claim_recoverable_in(&[root.to_path_buf()], &copy_id(working), destination)
        }

        #[test]
        fn writes_back_to_an_archive_nobody_replaced() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), working_copy::OPEN_PREFIX, Some(&archive));

            let recovery = recover(root.path(), &working, None).unwrap();

            assert_eq!(recovery.info.archive_path, Some(archive));
            working_copy::relinquish(&working);
        }

        #[test]
        fn refuses_to_write_back_over_an_archive_saved_elsewhere() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), working_copy::OPEN_PREFIX, Some(&archive));
            std::fs::write(&archive, b"saved project with newer work").unwrap();

            let result = recover(root.path(), &working, None);

            assert!(matches!(result, Err(WitnessError::Project(_))));
            assert!(working.exists());
        }

        #[test]
        fn saves_to_a_chosen_destination_instead_of_the_original_archive() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), working_copy::OPEN_PREFIX, Some(&archive));
            let destination = root.path().join("review-recovered.wns");

            let recovery = recover(root.path(), &working, Some(&destination)).unwrap();

            assert_eq!(recovery.info.archive_path, Some(destination));
            working_copy::relinquish(&working);
        }

        #[test]
        fn requires_a_destination_when_the_original_archive_is_unknown() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), working_copy::OPEN_PREFIX);

            let result = recover(root.path(), &working, None);

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[test]
        fn reopens_an_unsaved_session_as_temporary() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), working_copy::SESSION_PREFIX, None);

            let recovery = recover(root.path(), &working, None).unwrap();

            assert!(recovery.temporary);
            assert_eq!(recovery.info.archive_path, None);
            working_copy::relinquish(&working);
        }

        #[test]
        fn names_a_recovered_session_after_its_new_file() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), working_copy::SESSION_PREFIX, None);
            let destination = root.path().join("Checkout flow.wns");

            let recovery = recover(root.path(), &working, Some(&destination)).unwrap();

            assert_eq!(recovery.info.name, "Checkout flow");
            working_copy::relinquish(&working);
        }

        #[test]
        fn rejects_a_destination_without_the_wns_extension() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), working_copy::SESSION_PREFIX, None);

            let result = recover(root.path(), &working, Some(&root.path().join("review.zip")));

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[test]
        fn rejects_a_destination_inside_the_working_copy() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), working_copy::SESSION_PREFIX, None);

            let result = recover(root.path(), &working, Some(&working.join("review.wns")));

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }
    }

    mod mark_saved {
        use super::*;

        const GENERATION_AT_SAVE: u64 = 1;

        fn dirty_project(working: &Path, archive: &Path) -> ProjectState {
            ProjectState {
                current_project_path: Some(working.to_path_buf()),
                archive_path: Some(archive.to_path_buf()),
                dirty: true,
                save_generation: GENERATION_AT_SAVE,
                ..ProjectState::default()
            }
        }

        #[test]
        fn clears_the_dirty_flag_when_nothing_changed_during_the_save() {
            let working = Path::new("/projects/.witness-open-copy");
            let archive = Path::new("/projects/review.wns");
            let mut project = dirty_project(working, archive);

            mark_saved(&mut project, working, Some(archive), GENERATION_AT_SAVE);

            assert!(!project.dirty);
        }

        #[test]
        fn keeps_the_project_dirty_after_an_edit_during_the_save() {
            let working = Path::new("/projects/.witness-open-copy");
            let archive = Path::new("/projects/review.wns");
            let mut project = dirty_project(working, archive);
            project.save_generation += 1;

            mark_saved(&mut project, working, Some(archive), GENERATION_AT_SAVE);

            assert!(project.dirty);
        }

        #[test]
        fn keeps_the_project_dirty_when_it_was_saved_as_another_file_meanwhile() {
            let working = Path::new("/projects/.witness-open-copy");
            let archive = Path::new("/projects/review.wns");
            let mut project = dirty_project(working, archive);
            project.archive_path = Some(PathBuf::from("/projects/review-copy.wns"));

            mark_saved(&mut project, working, Some(archive), GENERATION_AT_SAVE);

            assert!(project.dirty);
        }
    }

    mod discard_clean_working_copy_on_exit {
        use super::*;

        async fn saved_project_state(root: &Path) -> (AppState, PathBuf) {
            let archive = saved_archive(root);
            let working = copy_without_lock(root, working_copy::OPEN_PREFIX);
            let state = AppState::new();
            *state.project.write().await = ProjectState {
                current_project_path: Some(working.clone()),
                archive_path: Some(archive),
                working_path_owned: true,
                ..ProjectState::default()
            };
            *state.database.lock().await = Some(Database::open(&working).unwrap());
            state
                .database_reader
                .install(DatabaseReaders::open_connections(&working).unwrap())
                .await;
            (state, working)
        }

        #[tokio::test]
        async fn trashes_a_working_copy_whose_archive_is_up_to_date() {
            let root = tempfile::tempdir().unwrap();
            let (state, working) = saved_project_state(root.path()).await;

            discard_clean_working_copy_on_exit(&state);

            assert!(!working.exists());
        }

        #[tokio::test]
        async fn keeps_a_working_copy_that_may_hold_unsaved_work() {
            let cases: [(&str, fn(&mut ProjectState)); 4] = [
                ("unsaved changes", |project| project.dirty = true),
                ("temporary session", |project| project.temporary = true),
                ("folder not owned by Witness", |project| {
                    project.working_path_owned = false
                }),
                ("archive deleted", |project| {
                    std::fs::remove_file(project.archive_path.as_ref().unwrap()).unwrap()
                }),
            ];

            for (name, change) in cases {
                let root = tempfile::tempdir().unwrap();
                let (state, working) = saved_project_state(root.path()).await;
                change(&mut *state.project.write().await);

                discard_clean_working_copy_on_exit(&state);

                assert!(working.exists(), "{name}");
            }
        }

        #[tokio::test]
        async fn keeps_the_working_copy_while_a_read_is_in_flight() {
            let root = tempfile::tempdir().unwrap();
            let (state, working) = saved_project_state(root.path()).await;
            let _reader = state.database_reader.acquire().await;

            discard_clean_working_copy_on_exit(&state);

            assert!(working.exists());
        }
    }
}
