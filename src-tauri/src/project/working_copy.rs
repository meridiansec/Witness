use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions, TryLockError},
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use uuid::Uuid;

use super::{PROJECT_MARKER, TRASH_PREFIX};
use crate::error::{Result, WitnessError};

pub(super) const OPEN_PREFIX: &str = ".witness-open";
pub(super) const NEW_PREFIX: &str = ".witness-new";
pub(super) const SESSION_PREFIX: &str = ".session";
const WORKING_COPY_PREFIXES: [&str; 3] = [OPEN_PREFIX, NEW_PREFIX, SESSION_PREFIX];
const LOCK_SUFFIX: &str = ".lock";

/// An empty file that marks a temporary session as the guided tour's demo project.
/// A demo session holds nothing the user made, so it is never offered for recovery
/// and is removed by the startup sweep as soon as no instance holds it.
pub const DEMO_MARKER: &str = ".witness-demo";

pub const STALE_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArchiveFingerprint {
    modified_ns: u128,
    len: u64,
}

fn fingerprint(archive: &Path) -> Option<ArchiveFingerprint> {
    let metadata = fs::metadata(archive).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let modified_ns = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(ArchiveFingerprint {
        modified_ns,
        len: metadata.len(),
    })
}

struct HeldLock {
    file: File,
    archive: Option<PathBuf>,
    fingerprint: Option<ArchiveFingerprint>,
}

static HELD_LOCKS: LazyLock<Mutex<HashMap<PathBuf, HeldLock>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn held_locks() -> MutexGuard<'static, HashMap<PathBuf, HeldLock>> {
    HELD_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(not(test))]
pub(super) fn projects_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|root| root.join("witness").join("projects"))
}

#[cfg(not(test))]
pub(super) fn sessions_root() -> PathBuf {
    dirs::cache_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("witness")
        .join("sessions")
}

#[cfg(test)]
pub(super) fn projects_root() -> Option<PathBuf> {
    Some(std::env::temp_dir().join("witness-tests").join("projects"))
}

#[cfg(test)]
pub(super) fn sessions_root() -> PathBuf {
    std::env::temp_dir().join("witness-tests").join("sessions")
}

fn lock_path(working: &Path) -> PathBuf {
    let mut name = working.file_name().unwrap_or_default().to_os_string();
    name.push(LOCK_SUFFIX);
    working.with_file_name(name)
}

fn is_working_copy_name(name: &str) -> bool {
    WORKING_COPY_PREFIXES.iter().any(|prefix| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|id| Uuid::parse_str(id).is_ok())
    })
}

fn write_state(
    file: &mut File,
    dirty: bool,
    archive: Option<&Path>,
    fingerprint: Option<ArchiveFingerprint>,
) -> std::io::Result<()> {
    let mut contents = format!(
        "pid={}\nstate={}\n",
        std::process::id(),
        if dirty { "dirty" } else { "clean" }
    );
    if let Some(archive) = archive {
        contents.push_str("archive=");
        contents.push_str(&archive.to_string_lossy());
        contents.push('\n');
        if let Some(fingerprint) = fingerprint {
            contents.push_str(&format!(
                "archive_modified_ns={}\narchive_len={}\n",
                fingerprint.modified_ns, fingerprint.len
            ));
        }
    }
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(contents.as_bytes())
}

#[derive(Debug, Default)]
struct LockState {
    pid: Option<u32>,
    clean: bool,
    archive: Option<PathBuf>,
    fingerprint: Option<ArchiveFingerprint>,
}

impl LockState {
    fn duplicate_of_archive(&self) -> bool {
        self.clean
            && self
                .archive
                .as_deref()
                .is_some_and(|archive| archive.is_file())
    }
}

fn read_state(file: &mut File) -> LockState {
    let mut contents = String::new();
    if file.seek(SeekFrom::Start(0)).is_err() || file.read_to_string(&mut contents).is_err() {
        return LockState::default();
    }
    let mut state = LockState::default();
    let mut modified_ns = None;
    let mut len = None;
    for line in contents.lines() {
        if let Some(pid) = line.strip_prefix("pid=") {
            state.pid = pid.parse().ok();
        } else if let Some(value) = line.strip_prefix("state=") {
            state.clean = value == "clean";
        } else if let Some(archive) = line.strip_prefix("archive=") {
            state.archive = Some(PathBuf::from(archive));
        } else if let Some(value) = line.strip_prefix("archive_modified_ns=") {
            modified_ns = value.parse().ok();
        } else if let Some(value) = line.strip_prefix("archive_len=") {
            len = value.parse().ok();
        }
    }
    if let (Some(modified_ns), Some(len)) = (modified_ns, len) {
        state.fingerprint = Some(ArchiveFingerprint { modified_ns, len });
    }
    state
}

pub(super) fn acquire(working: &Path, archive: Option<&Path>, dirty: bool) -> Result<()> {
    let path = lock_path(working);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(WitnessError::Project(format!(
                "working copy {} is in use by another Witness instance",
                working.display()
            )));
        }
        Err(TryLockError::Error(error)) => tracing::warn!(
            target: "witness_lib::project",
            operation = "working_copy_lock",
            phase = "acquire",
            working_path = %working.display(),
            lock_path = %path.display(),
            error = %error,
            "could not lock the working copy; it is kept by startup sweeps"
        ),
    }
    let fingerprint = if dirty {
        None
    } else {
        archive.and_then(fingerprint)
    };
    if let Err(error) = write_state(&mut file, dirty, archive, fingerprint) {
        tracing::warn!(
            target: "witness_lib::project",
            operation = "working_copy_lock",
            phase = "write_state",
            lock_path = %path.display(),
            error = %error,
            "could not record the working copy state"
        );
    }
    held_locks().insert(
        working.to_path_buf(),
        HeldLock {
            file,
            archive: archive.map(Path::to_path_buf),
            fingerprint,
        },
    );
    Ok(())
}

fn update_state(working: &Path, dirty: bool, archive: Option<&Path>) {
    let mut locks = held_locks();
    let Some(held) = locks.get_mut(working) else {
        return;
    };
    if let Some(archive) = archive {
        held.archive = Some(archive.to_path_buf());
    }
    if !dirty {
        held.fingerprint = held.archive.as_deref().and_then(fingerprint);
    }
    let archive = held.archive.clone();
    let fingerprint = held.fingerprint;
    if let Err(error) = write_state(&mut held.file, dirty, archive.as_deref(), fingerprint) {
        tracing::warn!(
            target: "witness_lib::project",
            operation = "working_copy_lock",
            phase = "write_state",
            working_path = %working.display(),
            error = %error,
            "could not record the working copy state"
        );
    }
}

pub fn mark_dirty(working: &Path) {
    update_state(working, true, None);
}

pub(super) fn mark_clean(working: &Path, archive: &Path) {
    update_state(working, false, Some(archive));
}

pub fn release(working: &Path) {
    let Some(held) = held_locks().remove(working) else {
        return;
    };
    drop(held);
    if let Err(error) = fs::remove_file(lock_path(working)) {
        if error.kind() != ErrorKind::NotFound {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_lock",
                phase = "release",
                working_path = %working.display(),
                error = %error,
                "could not remove the working copy lock file"
            );
        }
    }
}

fn is_held(working: &Path) -> bool {
    held_locks().contains_key(working)
}

/// Whether `path` is a demo session that was never saved to an archive. Once the
/// user saves it, the lock records the archive and the copy is treated like any
/// other project.
fn is_demo_session(path: &Path, state: Option<&LockState>) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(SESSION_PREFIX))
        && state.is_none_or(|state| state.archive.is_none())
        && path.join(DEMO_MARKER).is_file()
}

fn last_modified(path: &Path) -> Option<SystemTime> {
    let mut newest = fs::symlink_metadata(path).ok()?.modified().ok()?;
    let mut consider = |path: &Path| {
        if let Ok(modified) = fs::symlink_metadata(path).and_then(|meta| meta.modified()) {
            newest = newest.max(modified);
        }
    };
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            consider(&entry.path());
        }
    }
    consider(&path.join("bodies").join("requests"));
    consider(&path.join("bodies").join("responses"));
    Some(newest)
}

fn remove_dir(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[derive(Debug, Default)]
pub struct SweepReport {
    pub removed: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
}

pub fn sweep_root(root: &Path, retention: Duration) -> SweepReport {
    let mut report = SweepReport::default();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "working_copy_cleanup",
                    phase = "startup_sweep",
                    root = %root.display(),
                    error = %error,
                    "could not list working copies"
                );
            }
            return report;
        }
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && name.starts_with(TRASH_PREFIX) {
            match remove_dir(&path) {
                Ok(()) => {
                    tracing::info!(
                        target: "witness_lib::project",
                        operation = "working_copy_cleanup",
                        phase = "startup_sweep",
                        path = %path.display(),
                        reason = "trashed",
                        "removed a trashed working copy"
                    );
                    report.removed.push(path);
                }
                Err(error) => {
                    tracing::warn!(
                        target: "witness_lib::project",
                        operation = "working_copy_cleanup",
                        phase = "startup_sweep",
                        path = %path.display(),
                        error = %error,
                        "failed to remove a trashed working copy"
                    );
                    report.kept.push(path);
                }
            }
        } else if kind.is_dir() && is_working_copy_name(name) {
            sweep_working_copy(&path, retention, &mut report);
        } else if kind.is_file()
            && name
                .strip_suffix(LOCK_SUFFIX)
                .is_some_and(is_working_copy_name)
        {
            sweep_orphan_lock(&path, &mut report);
        }
    }
    tracing::info!(
        target: "witness_lib::project",
        operation = "working_copy_cleanup",
        phase = "startup_sweep_completed",
        root = %root.display(),
        removed = report.removed.len(),
        kept = report.kept.len(),
        "working copy sweep finished"
    );
    report
}

fn keep(report: &mut SweepReport, path: &Path, reason: &'static str) {
    tracing::info!(
        target: "witness_lib::project",
        operation = "working_copy_cleanup",
        phase = "startup_sweep",
        working_path = %path.display(),
        reason,
        "kept a working copy"
    );
    report.kept.push(path.to_path_buf());
}

fn sweep_working_copy(path: &Path, retention: Duration, report: &mut SweepReport) {
    if is_held(path) {
        return keep(report, path, "open_in_this_instance");
    }
    let lock_path = lock_path(path);
    let (lock, state) = match OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(mut file) => match file.try_lock() {
            Ok(()) => {
                let state = read_state(&mut file);
                (Some(file), Some(state))
            }
            Err(TryLockError::WouldBlock) => {
                return keep(report, path, "locked_by_running_instance");
            }
            Err(TryLockError::Error(error)) => {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "working_copy_cleanup",
                    phase = "startup_sweep",
                    lock_path = %lock_path.display(),
                    error = %error,
                    "could not check the working copy lock"
                );
                return keep(report, path, "lock_unavailable");
            }
        },
        Err(error) if error.kind() == ErrorKind::NotFound => (None, None),
        Err(error) => {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "startup_sweep",
                lock_path = %lock_path.display(),
                error = %error,
                "could not open the working copy lock"
            );
            return keep(report, path, "lock_unavailable");
        }
    };
    let duplicate_of_archive = state.as_ref().is_some_and(LockState::duplicate_of_archive);
    let reason = if duplicate_of_archive {
        "owner_exited_with_saved_archive"
    } else if is_demo_session(path, state.as_ref()) {
        "demo_session"
    } else {
        let age = last_modified(path)
            .and_then(|modified| SystemTime::now().duration_since(modified).ok());
        match age {
            Some(age) if age >= retention => "abandoned_past_retention",
            _ => return keep(report, path, "retained_for_recovery"),
        }
    };
    let trash = path.with_file_name(format!("{TRASH_PREFIX}{}", Uuid::new_v4()));
    let target = if fs::rename(path, &trash).is_ok() {
        trash
    } else {
        path.to_path_buf()
    };
    match remove_dir(&target) {
        Ok(()) => {
            tracing::info!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "startup_sweep",
                working_path = %path.display(),
                previous_pid = ?state.as_ref().and_then(|state| state.pid),
                reason,
                "removed a stale working copy"
            );
            drop(lock);
            if state.is_some() {
                let _ = fs::remove_file(&lock_path);
            }
            report.removed.push(path.to_path_buf());
        }
        Err(error) => {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_cleanup",
                phase = "startup_sweep",
                working_path = %path.display(),
                error = %error,
                "failed to remove a stale working copy; it is retried at the next start"
            );
            report.kept.push(path.to_path_buf());
        }
    }
}

fn sweep_orphan_lock(lock_path: &Path, report: &mut SweepReport) {
    let working = lock_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(LOCK_SUFFIX))
        .map(|name| lock_path.with_file_name(name));
    if working.is_none_or(|working| working.exists()) {
        return;
    }
    let Ok(file) = OpenOptions::new().read(true).write(true).open(lock_path) else {
        return;
    };
    if file.try_lock().is_err() {
        return;
    }
    drop(file);
    if fs::remove_file(lock_path).is_ok() {
        tracing::info!(
            target: "witness_lib::project",
            operation = "working_copy_cleanup",
            phase = "startup_sweep",
            path = %lock_path.display(),
            reason = "orphan_lock",
            "removed an orphaned working copy lock file"
        );
        report.removed.push(lock_path.to_path_buf());
    }
}

pub(super) fn trash_without_waiting(working: &Path) -> std::io::Result<()> {
    let trash = working.with_file_name(format!("{TRASH_PREFIX}{}", Uuid::new_v4()));
    fs::rename(working, &trash)?;
    release(working);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ArchiveStatus {
    None,
    Unchanged,
    Changed,
    Missing,
    Unknown,
}

impl ArchiveStatus {
    pub fn safe_to_write_back(self) -> bool {
        matches!(self, Self::Unchanged | Self::Missing)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoverableCopy {
    pub id: String,
    pub name: String,
    pub temporary: bool,
    pub archive_path: Option<PathBuf>,
    pub archive_status: ArchiveStatus,
    pub last_modified: Option<String>,
    pub size_bytes: u64,
}

fn archive_status(state: Option<&LockState>, temporary: bool) -> ArchiveStatus {
    let Some(state) = state else {
        return ArchiveStatus::Unknown;
    };
    let Some(archive) = state.archive.as_deref() else {
        return if temporary {
            ArchiveStatus::None
        } else {
            ArchiveStatus::Unknown
        };
    };
    match (fingerprint(archive), state.fingerprint) {
        (None, _) if !archive.exists() => ArchiveStatus::Missing,
        (Some(current), Some(recorded)) if current == recorded => ArchiveStatus::Unchanged,
        (Some(_), Some(_)) => ArchiveStatus::Changed,
        _ => ArchiveStatus::Unknown,
    }
}

fn directory_size(path: &Path) -> u64 {
    let mut total = 0;
    let mut pending = vec![path.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else {
                total += metadata.len();
            }
        }
    }
    total
}

fn inspect(path: &Path) -> Option<RecoverableCopy> {
    let id = path.file_name()?.to_str()?.to_owned();
    if !is_working_copy_name(&id) || is_held(path) || !path.join(PROJECT_MARKER).is_file() {
        return None;
    }
    let state = match OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path(path))
    {
        Ok(mut file) => match file.try_lock() {
            Ok(()) => Some(read_state(&mut file)),
            Err(_) => return None,
        },
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    if state.as_ref().is_some_and(LockState::duplicate_of_archive)
        || is_demo_session(path, state.as_ref())
    {
        return None;
    }
    let temporary = id.starts_with(SESSION_PREFIX)
        && state.as_ref().is_none_or(|state| state.archive.is_none());
    let name = fs::read_to_string(path.join(PROJECT_MARKER))
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            if temporary {
                "Temporary session".into()
            } else {
                "Untitled project".into()
            }
        });
    Some(RecoverableCopy {
        archive_status: archive_status(state.as_ref(), temporary),
        archive_path: state.and_then(|state| state.archive),
        id,
        name,
        temporary,
        last_modified: last_modified(path)
            .map(|modified| chrono::DateTime::<chrono::Utc>::from(modified).to_rfc3339()),
        size_bytes: directory_size(path),
    })
}

pub fn list_recoverable(roots: &[PathBuf]) -> Vec<RecoverableCopy> {
    let mut copies: Vec<RecoverableCopy> = roots
        .iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| inspect(&entry.path()))
        .collect();
    copies.sort_by(|a, b| b.last_modified.cmp(&a.last_modified));
    copies
}

pub(super) fn find_copy(roots: &[PathBuf], id: &str) -> Result<PathBuf> {
    if is_working_copy_name(id) {
        if let Some(path) = roots
            .iter()
            .map(|root| root.join(id))
            .find(|path| path.is_dir())
        {
            return Ok(path);
        }
    }
    Err(WitnessError::Project(
        "that unsaved work is no longer available".into(),
    ))
}

/// The id of the temporary session at `working`, or `None` when it is not a
/// session or is the guided tour's demo, which is never reopened.
pub(super) fn session_id(working: &Path) -> Option<String> {
    let name = working.file_name()?.to_str()?;
    (name.starts_with(SESSION_PREFIX)
        && is_working_copy_name(name)
        && !working.join(DEMO_MARKER).is_file())
    .then(|| name.to_owned())
}

/// Whether the working copy `id` can be claimed now: it exists and no running
/// instance holds it.
pub(super) fn is_claimable(roots: &[PathBuf], id: &str) -> bool {
    find_copy(roots, id)
        .ok()
        .and_then(|path| inspect(&path))
        .is_some()
}

pub(super) fn describe(path: &Path) -> Result<RecoverableCopy> {
    inspect(path).ok_or_else(|| {
        WitnessError::Project(
            "that unsaved work is open in another Witness window or no longer needs recovery"
                .into(),
        )
    })
}

pub(super) fn claim(working: &Path, archive: Option<&Path>) -> Result<()> {
    if is_held(working) {
        return Err(WitnessError::Project(
            "that project is already open in this window".into(),
        ));
    }
    let path = lock_path(working);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(WitnessError::Project(format!(
                "working copy {} is in use by another Witness instance",
                working.display()
            )));
        }
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    let previous = read_state(&mut file);
    let fingerprint = previous
        .fingerprint
        .filter(|_| archive.is_some() && previous.archive.as_deref() == archive);
    held_locks().insert(
        working.to_path_buf(),
        HeldLock {
            file,
            archive: archive.map(Path::to_path_buf),
            fingerprint,
        },
    );
    Ok(())
}

pub(super) fn relinquish(working: &Path) {
    drop(held_locks().remove(working));
}

pub(super) fn discard(working: &Path) -> Result<()> {
    if is_held(working) {
        return Err(WitnessError::Project(
            "that project is open in this window".into(),
        ));
    }
    let lock_path = lock_path(working);
    let lock = match OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(file) => {
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => {
                    return Err(WitnessError::Project(format!(
                        "working copy {} is in use by another Witness instance",
                        working.display()
                    )));
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
            Some(file)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let trash = working.with_file_name(format!("{TRASH_PREFIX}{}", Uuid::new_v4()));
    if fs::rename(working, &trash).is_ok() {
        if let Err(error) = remove_dir(&trash) {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_recovery",
                phase = "discard",
                path = %trash.display(),
                error = %error,
                "could not finish removing a discarded working copy; it is retried at startup"
            );
        }
    } else {
        remove_dir(working)?;
    }
    drop(lock);
    if let Err(error) = fs::remove_file(&lock_path) {
        if error.kind() != ErrorKind::NotFound {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "working_copy_recovery",
                phase = "discard",
                lock_path = %lock_path.display(),
                error = %error,
                "could not remove a discarded working copy's lock file"
            );
        }
    }
    tracing::info!(
        target: "witness_lib::project",
        operation = "working_copy_recovery",
        phase = "discarded",
        working_path = %working.display(),
        "discarded an abandoned working copy"
    );
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::project) const PROJECT_NAME: &str = "Payments API review";

    pub(in crate::project) fn copy_path(root: &Path, prefix: &str) -> PathBuf {
        root.join(format!("{prefix}-{}", Uuid::new_v4()))
    }

    pub(in crate::project) fn copy_id(working: &Path) -> String {
        working
            .file_name()
            .and_then(|name| name.to_str())
            .expect("working copy has a UTF-8 name")
            .to_owned()
    }

    pub(in crate::project) fn saved_archive(root: &Path) -> PathBuf {
        let archive = root.join("review.wns");
        fs::write(&archive, b"saved project").expect("write archive");
        archive
    }

    fn populate(working: &Path) {
        fs::create_dir_all(working.join("bodies/requests")).expect("create working copy");
        fs::write(working.join(PROJECT_MARKER), PROJECT_NAME).expect("write project marker");
    }

    /// Simulates the owning Witness process exiting without releasing its lock,
    /// which is what a crash or a forced quit leaves behind.
    pub(in crate::project) fn owner_exits(working: &Path) {
        drop(held_locks().remove(working));
    }

    /// A copy whose owner exited while it held edits not yet written to `archive`.
    pub(in crate::project) fn abandoned_copy(
        root: &Path,
        prefix: &str,
        archive: Option<&Path>,
    ) -> PathBuf {
        let working = copy_path(root, prefix);
        acquire(&working, archive, archive.is_none()).expect("acquire working copy");
        populate(&working);
        mark_dirty(&working);
        owner_exits(&working);
        working
    }

    /// A copy whose owner exited right after saving it to `archive`.
    fn saved_copy(root: &Path, archive: &Path) -> PathBuf {
        let working = copy_path(root, OPEN_PREFIX);
        acquire(&working, Some(archive), false).expect("acquire working copy");
        populate(&working);
        owner_exits(&working);
        working
    }

    /// A copy with no lock file, so nothing records which archive it belongs to.
    pub(in crate::project) fn copy_without_lock(root: &Path, prefix: &str) -> PathBuf {
        let working = copy_path(root, prefix);
        populate(&working);
        working
    }

    /// A guided-tour demo session whose owner exited without closing it.
    fn abandoned_demo_copy(root: &Path) -> PathBuf {
        let working = abandoned_copy(root, SESSION_PREFIX, None);
        fs::write(working.join(DEMO_MARKER), b"").expect("write demo marker");
        working
    }

    fn lock_as_other_instance(working: &Path) -> File {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path(working))
            .expect("open lock file");
        file.try_lock().expect("lock working copy");
        file
    }

    fn listed(root: &Path) -> Vec<RecoverableCopy> {
        list_recoverable(&[root.to_path_buf()])
    }

    mod sweep_root {
        use super::*;

        #[test]
        fn removes_a_saved_copy_and_its_lock_once_the_owner_exits() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = saved_copy(root.path(), &archive);

            sweep_root(root.path(), STALE_RETENTION);

            assert!(!working.exists());
            assert!(!lock_path(&working).exists());
        }

        #[test]
        fn keeps_a_copy_with_unsaved_changes_during_the_retention_period() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));

            sweep_root(root.path(), STALE_RETENTION);

            assert!(working.exists());
        }

        #[test]
        fn removes_a_copy_with_unsaved_changes_after_the_retention_period() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));

            sweep_root(root.path(), Duration::ZERO);

            assert!(!working.exists());
        }

        #[test]
        fn keeps_a_saved_copy_whose_archive_was_deleted() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = saved_copy(root.path(), &archive);
            fs::remove_file(&archive).unwrap();

            sweep_root(root.path(), STALE_RETENTION);

            assert!(working.exists());
        }

        #[test]
        fn removes_a_copy_marked_clean_by_a_later_save() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = copy_path(root.path(), NEW_PREFIX);
            acquire(&working, Some(&archive), true).unwrap();
            populate(&working);
            mark_clean(&working, &archive);
            owner_exits(&working);

            sweep_root(root.path(), STALE_RETENTION);

            assert!(!working.exists());
        }

        #[test]
        fn keeps_a_copy_open_in_this_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_path(root.path(), SESSION_PREFIX);
            acquire(&working, None, true).unwrap();
            populate(&working);

            sweep_root(root.path(), Duration::ZERO);

            assert!(working.exists());
            release(&working);
        }

        #[test]
        fn keeps_a_copy_locked_by_another_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), OPEN_PREFIX);
            let _other_instance = lock_as_other_instance(&working);

            sweep_root(root.path(), Duration::ZERO);

            assert!(working.exists());
        }

        #[test]
        fn removes_a_demo_session_before_the_retention_period_ends() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_demo_copy(root.path());

            sweep_root(root.path(), STALE_RETENTION);

            assert!(!working.exists());
        }

        #[test]
        fn keeps_a_demo_session_open_in_this_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_path(root.path(), SESSION_PREFIX);
            acquire(&working, None, true).unwrap();
            populate(&working);
            fs::write(working.join(DEMO_MARKER), b"").unwrap();

            sweep_root(root.path(), STALE_RETENTION);

            assert!(working.exists());
            release(&working);
        }

        #[test]
        fn keeps_a_demo_session_locked_by_another_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_demo_copy(root.path());
            let _other_instance = lock_as_other_instance(&working);

            sweep_root(root.path(), STALE_RETENTION);

            assert!(working.exists());
        }

        #[test]
        fn keeps_a_demo_session_with_changes_made_after_it_was_saved() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), SESSION_PREFIX, Some(&archive));
            fs::write(working.join(DEMO_MARKER), b"").unwrap();

            sweep_root(root.path(), STALE_RETENTION);

            assert!(working.exists());
        }

        #[test]
        fn removes_trashed_copies() {
            let root = tempfile::tempdir().unwrap();
            let trashed = root
                .path()
                .join(format!("{TRASH_PREFIX}{}", Uuid::new_v4()));
            fs::create_dir_all(trashed.join("bodies/requests")).unwrap();

            sweep_root(root.path(), STALE_RETENTION);

            assert!(!trashed.exists());
        }

        #[test]
        fn removes_a_lock_file_left_without_its_copy() {
            let root = tempfile::tempdir().unwrap();
            let orphan = lock_path(&copy_path(root.path(), OPEN_PREFIX));
            fs::write(&orphan, b"state=dirty\n").unwrap();

            sweep_root(root.path(), STALE_RETENTION);

            assert!(!orphan.exists());
        }

        #[test]
        fn leaves_entries_that_are_not_working_copies_alone() {
            let root = tempfile::tempdir().unwrap();
            let unrelated = [
                root.path().join("notes"),
                root.path().join(format!("{OPEN_PREFIX}-notes")),
                root.path().join(format!("{OPEN_PREFIX}{}", Uuid::new_v4())),
            ];
            for path in &unrelated {
                fs::create_dir_all(path).unwrap();
            }

            sweep_root(root.path(), Duration::ZERO);

            for path in &unrelated {
                assert!(path.exists(), "{} was removed", path.display());
            }
        }
    }

    mod acquire {
        use super::*;

        #[test]
        fn refuses_a_copy_locked_by_another_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), OPEN_PREFIX);
            let _other_instance = lock_as_other_instance(&working);

            let result = acquire(&working, None, true);

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }
    }

    mod release {
        use super::*;

        #[test]
        fn removes_the_lock_but_keeps_the_copy() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_path(root.path(), SESSION_PREFIX);
            acquire(&working, None, true).unwrap();
            populate(&working);

            release(&working);

            assert!(!lock_path(&working).exists());
            assert!(working.exists());
        }
    }

    mod trash_without_waiting {
        use super::*;

        #[test]
        fn leaves_the_copy_for_the_next_sweep_to_remove() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_path(root.path(), OPEN_PREFIX);
            acquire(&working, None, false).unwrap();
            populate(&working);

            trash_without_waiting(&working).unwrap();
            sweep_root(root.path(), STALE_RETENTION);

            assert!(fs::read_dir(root.path()).unwrap().next().is_none());
        }
    }

    mod list_recoverable {
        use super::*;

        #[test]
        fn offers_a_copy_left_with_unsaved_changes() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));

            let ids: Vec<String> = listed(root.path())
                .into_iter()
                .map(|copy| copy.id)
                .collect();

            assert_eq!(ids, [copy_id(&working)]);
        }

        #[test]
        fn names_a_copy_after_its_project() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));

            let copies = listed(root.path());

            assert_eq!(copies[0].name, PROJECT_NAME);
        }

        #[test]
        fn reports_the_archive_a_copy_belongs_to() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));

            let copies = listed(root.path());

            assert_eq!(copies[0].archive_path.as_deref(), Some(archive.as_path()));
        }

        #[test]
        fn compares_the_archive_with_the_version_the_copy_was_opened_from() {
            let cases: [(&str, fn(&Path), ArchiveStatus); 3] = [
                ("archive untouched", |_| {}, ArchiveStatus::Unchanged),
                (
                    "archive saved again by another window",
                    |archive| fs::write(archive, b"saved project with newer work").unwrap(),
                    ArchiveStatus::Changed,
                ),
                (
                    "archive deleted",
                    |archive| fs::remove_file(archive).unwrap(),
                    ArchiveStatus::Missing,
                ),
            ];

            for (name, change_archive, expected) in cases {
                let root = tempfile::tempdir().unwrap();
                let archive = saved_archive(root.path());
                abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));
                change_archive(&archive);

                let copies = listed(root.path());

                assert_eq!(copies[0].archive_status, expected, "{name}");
            }
        }

        #[test]
        fn offers_an_unsaved_temporary_session() {
            let root = tempfile::tempdir().unwrap();
            abandoned_copy(root.path(), SESSION_PREFIX, None);

            let copies = listed(root.path());

            assert!(copies[0].temporary);
            assert_eq!(copies[0].archive_status, ArchiveStatus::None);
        }

        #[test]
        fn reports_an_unknown_archive_state_for_a_copy_without_a_lock() {
            let root = tempfile::tempdir().unwrap();
            copy_without_lock(root.path(), OPEN_PREFIX);

            let copies = listed(root.path());

            assert_eq!(copies[0].archive_status, ArchiveStatus::Unknown);
        }

        #[test]
        fn does_not_offer_a_copy_saved_before_its_owner_exited() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            saved_copy(root.path(), &archive);

            assert!(listed(root.path()).is_empty());
        }

        #[test]
        fn does_not_offer_a_copy_open_in_this_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_path(root.path(), SESSION_PREFIX);
            acquire(&working, None, true).unwrap();
            populate(&working);

            let copies = listed(root.path());

            assert!(copies.is_empty());
            release(&working);
        }

        #[test]
        fn does_not_offer_a_copy_locked_by_another_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);
            let _other_instance = lock_as_other_instance(&working);

            assert!(listed(root.path()).is_empty());
        }

        #[test]
        fn does_not_offer_a_demo_session() {
            let root = tempfile::tempdir().unwrap();
            abandoned_demo_copy(root.path());

            assert!(listed(root.path()).is_empty());
        }

        #[test]
        fn offers_a_demo_session_with_changes_made_after_it_was_saved() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), SESSION_PREFIX, Some(&archive));
            fs::write(working.join(DEMO_MARKER), b"").unwrap();

            let ids: Vec<String> = listed(root.path())
                .into_iter()
                .map(|copy| copy.id)
                .collect();

            assert_eq!(ids, [copy_id(&working)]);
        }

        #[test]
        fn does_not_offer_a_directory_without_a_project_marker() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), OPEN_PREFIX);
            fs::remove_file(working.join(PROJECT_MARKER)).unwrap();

            assert!(listed(root.path()).is_empty());
        }
    }

    mod archive_status {
        use super::*;

        #[test]
        fn only_an_unchanged_or_missing_archive_is_safe_to_write_back() {
            let cases = [
                (ArchiveStatus::Unchanged, true),
                (ArchiveStatus::Missing, true),
                (ArchiveStatus::Changed, false),
                (ArchiveStatus::Unknown, false),
                (ArchiveStatus::None, false),
            ];

            for (status, expected) in cases {
                assert_eq!(status.safe_to_write_back(), expected, "{status:?}");
            }
        }
    }

    mod find_copy {
        use super::*;

        #[test]
        fn finds_a_copy_by_its_id() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), OPEN_PREFIX);

            let found = find_copy(&[root.path().to_path_buf()], &copy_id(&working));

            assert_eq!(found.unwrap(), working);
        }

        #[test]
        fn rejects_an_id_that_is_not_a_working_copy_name() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), OPEN_PREFIX);
            let id = copy_id(&working);
            let cases = [
                ("parent directory", "..".to_owned()),
                ("traversal back into a copy", format!("{id}/../{id}")),
                ("absolute path", working.display().to_string()),
                ("ordinary folder name", "notes".to_owned()),
            ];

            for (name, candidate) in cases {
                let found = find_copy(&[root.path().to_path_buf()], &candidate);

                assert!(found.is_err(), "{name}");
            }
        }

        #[test]
        fn rejects_the_id_of_a_copy_that_no_longer_exists() {
            let root = tempfile::tempdir().unwrap();
            let removed = copy_path(root.path(), OPEN_PREFIX);

            let found = find_copy(&[root.path().to_path_buf()], &copy_id(&removed));

            assert!(found.is_err());
        }
    }

    mod session_id {
        use super::*;

        #[test]
        fn names_a_temporary_session() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), SESSION_PREFIX);

            assert_eq!(session_id(&working), Some(copy_id(&working)));
        }

        #[test]
        fn skips_a_project_working_copy() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), OPEN_PREFIX);

            assert_eq!(session_id(&working), None);
        }

        #[test]
        fn skips_the_guided_tour_demo() {
            let root = tempfile::tempdir().unwrap();
            let working = copy_without_lock(root.path(), SESSION_PREFIX);
            fs::write(working.join(DEMO_MARKER), b"").unwrap();

            assert_eq!(session_id(&working), None);
        }
    }

    mod is_claimable {
        use super::*;

        #[test]
        fn accepts_a_session_whose_owner_exited() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);

            assert!(is_claimable(
                &[root.path().to_path_buf()],
                &copy_id(&working)
            ));
        }

        #[test]
        fn waits_while_another_instance_still_holds_the_session() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);
            let other_instance = lock_as_other_instance(&working);

            assert!(!is_claimable(
                &[root.path().to_path_buf()],
                &copy_id(&working)
            ));
            drop(other_instance);
            assert!(is_claimable(
                &[root.path().to_path_buf()],
                &copy_id(&working)
            ));
        }

        #[test]
        fn rejects_a_session_that_no_longer_exists() {
            let root = tempfile::tempdir().unwrap();
            let removed = copy_path(root.path(), SESSION_PREFIX);

            assert!(!is_claimable(
                &[root.path().to_path_buf()],
                &copy_id(&removed)
            ));
        }
    }

    mod claim {
        use super::*;

        #[test]
        fn hides_a_claimed_copy_from_recovery() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));

            claim(&working, Some(&archive)).unwrap();

            assert!(listed(root.path()).is_empty());
            relinquish(&working);
        }

        #[test]
        fn refuses_a_copy_already_claimed_in_this_instance() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));
            claim(&working, Some(&archive)).unwrap();

            let second = claim(&working, Some(&archive));

            assert!(second.is_err());
            relinquish(&working);
        }

        #[test]
        fn refuses_a_copy_locked_by_another_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);
            let _other_instance = lock_as_other_instance(&working);

            let result = claim(&working, None);

            assert!(result.is_err());
        }

        #[test]
        fn a_relinquished_copy_stays_recoverable_against_its_archive() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));
            claim(&working, Some(&archive)).unwrap();

            relinquish(&working);

            let copies = listed(root.path());
            assert_eq!(copies[0].archive_status, ArchiveStatus::Unchanged);
        }

        #[test]
        fn does_not_vouch_for_a_new_destination_before_it_is_saved() {
            let root = tempfile::tempdir().unwrap();
            let archive = saved_archive(root.path());
            let working = abandoned_copy(root.path(), OPEN_PREFIX, Some(&archive));
            let destination = root.path().join("review-recovered.wns");

            claim(&working, Some(&destination)).unwrap();
            fs::write(&destination, b"project saved by another window").unwrap();
            mark_dirty(&working);
            relinquish(&working);

            let copies = listed(root.path());
            assert_eq!(copies[0].archive_status, ArchiveStatus::Unknown);
        }
    }

    mod discard {
        use super::*;

        #[test]
        fn removes_the_copy_and_its_lock() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);

            discard(&working).unwrap();

            assert!(fs::read_dir(root.path()).unwrap().next().is_none());
        }

        #[test]
        fn refuses_a_copy_claimed_in_this_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);
            claim(&working, None).unwrap();

            let result = discard(&working);

            assert!(result.is_err());
            assert!(working.exists());
            relinquish(&working);
        }

        #[test]
        fn refuses_a_copy_locked_by_another_instance() {
            let root = tempfile::tempdir().unwrap();
            let working = abandoned_copy(root.path(), SESSION_PREFIX, None);
            let _other_instance = lock_as_other_instance(&working);

            let result = discard(&working);

            assert!(result.is_err());
            assert!(working.exists());
        }
    }
}
