//! Reopens the project that was open when an update restarted the app.
//!
//! Before installing an update, the app records what is open. A saved project is
//! saved to its archive first. A temporary session is left in its working copy,
//! which the restart keeps. After the restart, the new instance takes the record
//! and reopens the same project or session, so updating never asks the user to
//! save or discard their work.

use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "update-resume.json";

/// A record older than this is ignored, so an update that never finished does not
/// reopen a project long after the user has moved on.
pub const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpdateResume {
    /// A temporary session, reopened from its working copy as a temporary session.
    #[serde(rename_all = "camelCase")]
    Temporary { working_copy_id: String },
    /// A saved project, reopened from its archive.
    #[serde(rename_all = "camelCase")]
    Project { path: PathBuf },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    resume: UpdateResume,
    written_at_unix_secs: u64,
}

fn unix_secs(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(not(test))]
pub fn record_path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|root| root.join("witness").join(FILE_NAME))
}

#[cfg(test)]
pub fn record_path() -> Option<PathBuf> {
    Some(
        std::env::temp_dir()
            .join("witness-tests")
            .join(format!("{}-{FILE_NAME}", std::process::id())),
    )
}

/// Writes the record and flushes it to disk. On Windows the installer ends the
/// process as soon as the update starts, so the record must be durable first.
pub fn write(path: &Path, resume: &UpdateResume, now: SystemTime) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let record = Record {
        resume: resume.clone(),
        written_at_unix_secs: unix_secs(now),
    };
    let contents = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    let partial = path.with_extension("json.partial");
    {
        let mut file = fs::File::create(&partial)?;
        file.write_all(&contents)?;
        file.sync_all()?;
    }
    fs::rename(&partial, path)
}

/// Removes the record. A missing record is not an error.
pub fn clear(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Reads and removes the record, so it is acted on at most once. Returns `None`
/// when there is no record, it cannot be read, or it is older than `max_age`.
pub fn take(path: &Path, now: SystemTime, max_age: Duration) -> Option<UpdateResume> {
    let contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "update_resume",
                    phase = "read",
                    path = %path.display(),
                    error = %error,
                    "could not read the project to reopen after the update"
                );
            }
            return None;
        }
    };
    if let Err(error) = clear(path) {
        tracing::warn!(
            target: "witness_lib::project",
            operation = "update_resume",
            phase = "clear",
            path = %path.display(),
            error = %error,
            "could not remove the update resume record"
        );
    }
    let record: Record = match serde_json::from_slice(&contents) {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(
                target: "witness_lib::project",
                operation = "update_resume",
                phase = "parse",
                path = %path.display(),
                error = %error,
                "ignored an unreadable update resume record"
            );
            return None;
        }
    };
    let age = unix_secs(now).saturating_sub(record.written_at_unix_secs);
    if age > max_age.as_secs() {
        tracing::info!(
            target: "witness_lib::project",
            operation = "update_resume",
            phase = "expired",
            age_secs = age,
            "ignored an update resume record that is too old"
        );
        return None;
    }
    Some(record.resume)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn temporary() -> UpdateResume {
        UpdateResume::Temporary {
            working_copy_id: ".session-0b3f1f5e-6f43-4c5e-9d55-1c1d2b7c1a10".into(),
        }
    }

    #[test]
    fn returns_what_was_written_once() {
        let root = TempDir::new().unwrap();
        let path = root.path().join("nested").join(FILE_NAME);
        let now = SystemTime::now();

        write(&path, &temporary(), now).unwrap();

        assert_eq!(take(&path, now, MAX_AGE), Some(temporary()));
        assert_eq!(take(&path, now, MAX_AGE), None);
        assert!(!path.exists());
    }

    #[test]
    fn keeps_a_saved_project_path() {
        let root = TempDir::new().unwrap();
        let path = root.path().join(FILE_NAME);
        let resume = UpdateResume::Project {
            path: root.path().join("Payments API review.wns"),
        };

        write(&path, &resume, SystemTime::now()).unwrap();

        assert_eq!(take(&path, SystemTime::now(), MAX_AGE), Some(resume));
    }

    #[test]
    fn ignores_and_removes_a_record_older_than_the_limit() {
        let root = TempDir::new().unwrap();
        let path = root.path().join(FILE_NAME);
        let written = SystemTime::now();

        write(&path, &temporary(), written).unwrap();

        let later = written + MAX_AGE + Duration::from_secs(1);
        assert_eq!(take(&path, later, MAX_AGE), None);
        assert!(!path.exists());
    }

    #[test]
    fn ignores_and_removes_an_unreadable_record() {
        let root = TempDir::new().unwrap();
        let path = root.path().join(FILE_NAME);
        fs::write(&path, b"not json").unwrap();

        assert_eq!(take(&path, SystemTime::now(), MAX_AGE), None);
        assert!(!path.exists());
    }

    #[test]
    fn clearing_removes_the_record_and_tolerates_none() {
        let root = TempDir::new().unwrap();
        let path = root.path().join(FILE_NAME);
        write(&path, &temporary(), SystemTime::now()).unwrap();

        clear(&path).unwrap();
        clear(&path).unwrap();

        assert_eq!(take(&path, SystemTime::now(), MAX_AGE), None);
    }

    #[test]
    fn serializes_for_the_frontend_in_camel_case() {
        let value = serde_json::to_value(temporary()).unwrap();

        assert_eq!(value["kind"], "temporary");
        assert!(value["workingCopyId"].is_string());
    }
}
