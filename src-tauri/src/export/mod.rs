use std::{
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use crate::error::{Result, WitnessError};

pub const WITNESS_FORMAT: &str = "witness-project";
pub const WITNESS_VERSION: u32 = 2;
const MAX_WITNESS_ENTRIES: usize = 100_000;
const MAX_WITNESS_UNCOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WitnessManifest {
    pub format: String,
    pub version: u32,
    pub project_name: String,
}

impl WitnessManifest {
    fn new(project_name: impl Into<String>) -> Self {
        Self {
            format: WITNESS_FORMAT.into(),
            version: WITNESS_VERSION,
            project_name: project_name.into(),
        }
    }
}

pub fn export_witness_archive(source: &Path, destination: &Path, project_name: &str) -> Result<()> {
    export_witness_archive_cancellable(source, destination, project_name, &CancellationToken::new())
}

pub fn export_witness_archive_cancellable(
    source: &Path,
    destination: &Path,
    project_name: &str,
    cancellation: &CancellationToken,
) -> Result<()> {
    let recovery = dirs::data_local_dir().map(|root| {
        root.join("witness").join("recovery").join(format!(
            "{}.wns",
            source
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .trim_start_matches('.')
        ))
    });
    export_with_recovery(source, destination, project_name, cancellation, recovery)
}

fn export_with_recovery(
    source: &Path,
    destination: &Path,
    project_name: &str,
    cancellation: &CancellationToken,
    recovery: Option<PathBuf>,
) -> Result<()> {
    match export_archive_once(source, destination, project_name, cancellation) {
        Ok(()) => Ok(()),
        Err(error) => {
            if cancellation.is_cancelled() {
                return Err(error);
            }
            if let Some(recovery) = recovery {
                let result = fs::create_dir_all(recovery.parent().unwrap())
                    .map_err(WitnessError::from)
                    .and_then(|_| {
                        export_archive_once(source, &recovery, project_name, cancellation)
                    });
                if result.is_ok() {
                    return Err(WitnessError::Project(format!(
                        "Could not update {}: {error}. A recovery project was saved to {}. Open that file to recover your work, or choose another save location. Your working copy remains at {}.",
                        destination.display(), recovery.display(), source.display()
                    )));
                }
                tracing::error!(path = %recovery.display(), error = ?result.err(), "recovery archive failed");
            }
            Err(WitnessError::Project(format!(
                "Could not update {}: {error}. Keep this project open and choose another save location. The working copy is retained at {}.",
                destination.display(), source.display()
            )))
        }
    }
}

fn export_archive_once(
    source: &Path,
    destination: &Path,
    project_name: &str,
    cancellation: &CancellationToken,
) -> Result<()> {
    let temporary = destination.with_file_name(format!(
        ".{}.{}.part",
        destination
            .file_name()
            .unwrap_or_default()
            .to_string_lossy(),
        Uuid::new_v4()
    ));
    tracing::info!(
        target: "witness_lib::project",
        operation = "archive_export",
        phase = "started",
        source = %source.display(),
        destination = %destination.display(),
        temporary = %temporary.display(),
        project_name,
        "project archive export started"
    );

    if let Err(error) = write_witness_archive(source, &temporary, project_name, cancellation) {
        tracing::error!(
            target: "witness_lib::project",
            operation = "archive_export",
            phase = "write_archive",
            source = %source.display(),
            destination = %destination.display(),
            temporary = %temporary.display(),
            error = %error,
            "project archive export failed while writing the temporary archive"
        );
        if let Err(cleanup_error) = fs::remove_file(&temporary) {
            if cleanup_error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "archive_export",
                    phase = "cleanup_temporary_archive",
                    path = %temporary.display(),
                    error = %cleanup_error,
                    "failed to remove the temporary project archive after export failure"
                );
            }
        }
        return Err(error);
    }

    match replace_file(temporary.clone(), destination) {
        Ok(()) => {
            tracing::info!(
                target: "witness_lib::project",
                operation = "archive_export",
                phase = "completed",
                source = %source.display(),
                destination = %destination.display(),
                "project archive export completed"
            );
            Ok(())
        }
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "archive_export",
                phase = "install_archive",
                source = %source.display(),
                destination = %destination.display(),
                temporary = %temporary.display(),
                error = %error,
                "project archive export failed while installing the archive"
            );
            if let Err(cleanup_error) = fs::remove_file(&temporary) {
                if cleanup_error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(
                        target: "witness_lib::project",
                        operation = "archive_export",
                        phase = "cleanup_temporary_archive",
                        path = %temporary.display(),
                        error = %cleanup_error,
                        "failed to remove the temporary project archive after install failure"
                    );
                }
            }
            Err(error)
        }
    }
}

fn write_witness_archive(
    source: &Path,
    destination: &Path,
    project_name: &str,
    cancellation: &CancellationToken,
) -> Result<()> {
    ensure_not_cancelled(cancellation)?;
    let file = File::options()
        .write(true)
        .create_new(true)
        .open(destination)
        .with_context(|| format!("creating temporary archive {}", destination.display()))?;
    let mut archive = ZipWriter::new(BufWriter::with_capacity(1024 * 1024, file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1))
        .unix_permissions(0o644);
    let manifest = serde_json::to_vec_pretty(&WitnessManifest::new(project_name))?;
    archive
        .start_file("manifest.json", options)
        .map_err(|error| WitnessError::Other(error.into()))?;
    archive.write_all(&manifest)?;

    let mut files = Vec::new();
    collect_files(source, &mut files, cancellation)?;
    for path in files {
        ensure_not_cancelled(cancellation)?;
        if path == destination {
            continue;
        }
        let relative = path
            .strip_prefix(source)
            .map_err(|error| WitnessError::Other(error.into()))?;
        let name = relative.to_string_lossy().replace('\\', "/");
        if name == "manifest.json"
            || name.ends_with(".part")
            || name.starts_with(".workspace.json.backup-")
        {
            continue;
        }
        let mut input = match File::open(&path) {
            Ok(input) => input,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(anyhow::Error::new(error)
                    .context(format!("reading project file {}", path.display()))
                    .into())
            }
        };
        archive
            .start_file(name, options)
            .map_err(|error| WitnessError::Other(error.into()))?;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            ensure_not_cancelled(cancellation)?;
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            archive.write_all(&buffer[..read])?;
        }
    }
    archive
        .finish()
        .map_err(|error| WitnessError::Other(error.into()))?
        .into_inner()
        .map_err(|error| WitnessError::Io(error.into_error()))?
        .sync_all()
        .with_context(|| format!("flushing temporary archive {}", destination.display()))?;
    Ok(())
}

pub(crate) fn replace_file(temporary: PathBuf, destination: &Path) -> Result<()> {
    let first_error = match fs::rename(&temporary, destination) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };

    if !destination.exists() {
        tracing::error!(
            target: "witness_lib::project",
            operation = "archive_replace",
            phase = "install_without_existing_archive",
            temporary = %temporary.display(),
            destination = %destination.display(),
            error = %first_error,
            "failed to install project archive and no previous archive exists"
        );
        return Err(first_error.into());
    }

    tracing::warn!(
        target: "witness_lib::project",
        operation = "archive_replace",
        phase = "rename_over_existing_archive",
        temporary = %temporary.display(),
        destination = %destination.display(),
        error = %first_error,
        "direct project archive replacement failed; attempting safe backup replacement"
    );

    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project.wns");
    let backup = destination.with_file_name(format!(".{file_name}.backup-{}", Uuid::new_v4()));
    if let Err(error) = fs::rename(destination, &backup) {
        tracing::error!(
            target: "witness_lib::project",
            operation = "archive_replace",
            phase = "move_existing_archive_to_backup",
            destination = %destination.display(),
            backup = %backup.display(),
            error = %error,
            "failed to move the existing project archive to a backup"
        );
        return Err(WitnessError::Other(anyhow::anyhow!(
            "unable to replace {}: {error}",
            destination.display()
        )));
    }
    tracing::info!(
        target: "witness_lib::project",
        operation = "archive_replace",
        phase = "backup_created",
        destination = %destination.display(),
        backup = %backup.display(),
        "existing project archive moved to a temporary backup"
    );

    match fs::rename(&temporary, destination) {
        Ok(()) => {
            if let Err(error) = fs::remove_file(&backup) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(
                        target: "witness_lib::project",
                        operation = "archive_replace",
                        phase = "cleanup_archive_backup",
                        path = %backup.display(),
                        error = %error,
                        "project archive installed but the previous archive backup could not be removed"
                    );
                }
            }
            Ok(())
        }
        Err(error) => {
            tracing::error!(
                target: "witness_lib::project",
                operation = "archive_replace",
                phase = "install_new_archive_after_backup",
                temporary = %temporary.display(),
                destination = %destination.display(),
                backup = %backup.display(),
                error = %error,
                "failed to install the new project archive after moving the previous archive"
            );
            let restore_result = fs::rename(&backup, destination);
            if let Err(restore_error) = restore_result {
                tracing::error!(
                    target: "witness_lib::project",
                    operation = "archive_replace",
                    phase = "restore_previous_archive",
                    destination = %destination.display(),
                    backup = %backup.display(),
                    error = %restore_error,
                    "failed to restore the previous project archive"
                );
                return Err(WitnessError::Other(anyhow::anyhow!(
                    "unable to install {}: {error}; unable to restore previous archive: {restore_error}",
                    destination.display()
                )));
            }
            tracing::info!(
                target: "witness_lib::project",
                operation = "archive_replace",
                phase = "previous_archive_restored",
                destination = %destination.display(),
                "previous project archive restored after replacement failure"
            );
            Err(error.into())
        }
    }
}

pub fn import_witness_archive(source: &Path, destination: &Path) -> Result<WitnessManifest> {
    if destination.exists() {
        return Err(WitnessError::Project(
            "the archive extraction directory already exists".into(),
        ));
    }
    fs::create_dir_all(destination)?;
    let result = (|| -> Result<WitnessManifest> {
        let file = File::open(source)?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|error| WitnessError::Other(error.into()))?;
        if archive.len() > MAX_WITNESS_ENTRIES {
            return Err(WitnessError::Project(
                "the .wns archive contains too many entries".into(),
            ));
        }
        let mut manifest = None;
        let mut total_size = 0_u64;
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|error| WitnessError::Other(error.into()))?;
            total_size = total_size.saturating_add(entry.size());
            if total_size > MAX_WITNESS_UNCOMPRESSED_BYTES {
                return Err(WitnessError::Project(
                    "the .wns archive is too large to extract".into(),
                ));
            }
            let relative = entry.enclosed_name().ok_or_else(|| {
                WitnessError::Project(format!("archive contains an unsafe path: {}", entry.name()))
            })?;
            if relative.as_os_str().is_empty() {
                continue;
            }
            if relative == Path::new("manifest.json") {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes)?;
                manifest = Some(serde_json::from_slice::<WitnessManifest>(&bytes)?);
                continue;
            }
            let target = destination.join(relative);
            if entry.is_dir() {
                fs::create_dir_all(&target)?;
                continue;
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut output = File::create(&target)?;
            std::io::copy(&mut entry, &mut output)?;
        }
        let manifest = manifest.ok_or_else(|| {
            WitnessError::Project("the .wns archive is missing its format manifest".into())
        })?;
        if manifest.format != WITNESS_FORMAT || manifest.version != WITNESS_VERSION {
            return Err(WitnessError::Project(format!(
                "unsupported .wns archive format {} version {}",
                manifest.format, manifest.version
            )));
        }
        Ok(manifest)
    })();
    if result.is_err() {
        if let Err(error) = fs::remove_dir_all(destination) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    target: "witness_lib::project",
                    operation = "archive_import",
                    phase = "cleanup_failed_extraction",
                    destination = %destination.display(),
                    error = %error,
                    "failed to remove the partial .wns extraction after import failed"
                );
            }
        }
    }
    result
}

fn collect_files(
    directory: &Path,
    output: &mut Vec<PathBuf>,
    cancellation: &CancellationToken,
) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        ensure_not_cancelled(cancellation)?;
        let path = entry?.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_files(&path, output, cancellation)?;
        } else if metadata.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.ends_with("-wal") || name.ends_with("-shm") || name.ends_with("-journal") {
                    continue;
                }
            }
            output.push(path);
        }
    }
    Ok(())
}

fn ensure_not_cancelled(cancellation: &CancellationToken) -> Result<()> {
    if cancellation.is_cancelled() {
        Err(WitnessError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT_NAME: &str = "Payments API review";
    const WORKSPACE: &[u8] = br#"{"activeView":"history"}"#;

    fn project_folder(root: &Path) -> PathBuf {
        let source = root.join("working");
        fs::create_dir_all(source.join("bodies/requests")).unwrap();
        fs::create_dir_all(source.join("bodies/responses")).unwrap();
        fs::write(source.join(".witness-project"), PROJECT_NAME).unwrap();
        fs::write(source.join("workspace.json"), WORKSPACE).unwrap();
        source
    }

    fn manifest(format: &str, version: u32) -> Vec<u8> {
        serde_json::to_vec(&WitnessManifest {
            format: format.into(),
            version,
            project_name: PROJECT_NAME.into(),
        })
        .unwrap()
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = ZipWriter::new(File::create(path).unwrap());
        for (name, contents) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(contents).unwrap();
        }
        writer.finish().unwrap();
    }

    fn unpack(archive: &Path, root: &Path) -> PathBuf {
        let destination = root.join("unpacked");
        import_witness_archive(archive, &destination).expect("import archive");
        destination
    }

    mod export_witness_archive {
        use super::*;

        #[test]
        fn archives_every_project_file_for_import() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let body = br#"{"accounts":[]}"#;
            fs::write(source.join("bodies/responses/response-1.bin"), body).unwrap();
            let archive = root.path().join("review.wns");

            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();

            let unpacked = unpack(&archive, root.path());
            assert_eq!(
                fs::read(unpacked.join("workspace.json")).unwrap(),
                WORKSPACE
            );
            assert_eq!(
                fs::read(unpacked.join("bodies/responses/response-1.bin")).unwrap(),
                body
            );
        }

        #[test]
        fn records_the_project_name_in_the_manifest() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let archive = root.path().join("review.wns");

            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();

            let manifest = import_witness_archive(&archive, &root.path().join("unpacked")).unwrap();
            assert_eq!(manifest.project_name, PROJECT_NAME);
        }

        #[test]
        fn leaves_out_sqlite_sidecar_files() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let sidecars = [
                "witness.sqlite3-wal",
                "witness.sqlite3-shm",
                "witness.sqlite3-journal",
            ];
            for name in sidecars {
                fs::write(source.join(name), b"sqlite sidecar").unwrap();
            }
            let archive = root.path().join("review.wns");

            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();

            let unpacked = unpack(&archive, root.path());
            for name in sidecars {
                assert!(!unpacked.join(name).exists(), "{name} was archived");
            }
        }

        #[test]
        fn leaves_out_files_from_interrupted_writes() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let leftovers = [
                "workspace.json.part".to_owned(),
                format!(".workspace.json.backup-{}", Uuid::new_v4()),
            ];
            for name in &leftovers {
                fs::write(source.join(name), WORKSPACE).unwrap();
            }
            let archive = root.path().join("review.wns");

            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();

            let unpacked = unpack(&archive, root.path());
            for name in &leftovers {
                assert!(!unpacked.join(name).exists(), "{name} was archived");
            }
        }

        #[cfg(unix)]
        #[test]
        fn does_not_follow_symbolic_links_out_of_the_project() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let private = root.path().join("id_ed25519");
            fs::write(&private, b"private key").unwrap();
            std::os::unix::fs::symlink(&private, source.join("linked-key")).unwrap();
            let archive = root.path().join("review.wns");

            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();

            let unpacked = unpack(&archive, root.path());
            assert!(!unpacked.join("linked-key").exists());
        }

        #[test]
        fn replaces_an_existing_archive() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let archive = root.path().join("review.wns");
            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();
            let updated = br#"{"activeView":"replay"}"#;
            fs::write(source.join("workspace.json"), updated).unwrap();

            export_witness_archive(&source, &archive, PROJECT_NAME).unwrap();

            let unpacked = unpack(&archive, root.path());
            assert_eq!(fs::read(unpacked.join("workspace.json")).unwrap(), updated);
        }

        #[test]
        fn keeps_the_previous_archive_when_cancelled() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let archive = root.path().join("review.wns");
            fs::write(&archive, b"previous archive").unwrap();
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result =
                export_witness_archive_cancellable(&source, &archive, PROJECT_NAME, &cancellation);

            assert!(matches!(result, Err(WitnessError::Cancelled)));
            assert_eq!(fs::read(&archive).unwrap(), b"previous archive");
        }
    }

    mod export_with_recovery {
        use super::*;

        fn unwritable_destination(root: &Path) -> PathBuf {
            root.join("unmounted-volume/review.wns")
        }

        #[test]
        fn keeps_the_previous_archive_when_the_project_cannot_be_read() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            fs::write(&archive, b"previous archive").unwrap();

            let result = export_with_recovery(
                &root.path().join("missing"),
                &archive,
                PROJECT_NAME,
                &CancellationToken::new(),
                None,
            );

            assert!(result.is_err());
            assert_eq!(fs::read(&archive).unwrap(), b"previous archive");
        }

        #[test]
        fn removes_its_temporary_file_when_the_export_fails() {
            let root = tempfile::tempdir().unwrap();
            let destination = tempfile::tempdir().unwrap();

            let result = export_with_recovery(
                &root.path().join("missing"),
                &destination.path().join("review.wns"),
                PROJECT_NAME,
                &CancellationToken::new(),
                None,
            );

            assert!(result.is_err());
            assert!(fs::read_dir(destination.path()).unwrap().next().is_none());
        }

        #[test]
        fn saves_the_work_to_the_recovery_archive_when_the_destination_fails() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let recovery = root.path().join("recovery/review.wns");

            let result = export_with_recovery(
                &source,
                &unwritable_destination(root.path()),
                PROJECT_NAME,
                &CancellationToken::new(),
                Some(recovery.clone()),
            );

            assert!(result.is_err());
            let unpacked = unpack(&recovery, root.path());
            assert_eq!(
                fs::read(unpacked.join("workspace.json")).unwrap(),
                WORKSPACE
            );
        }

        #[test]
        fn tells_the_user_where_the_recovery_archive_was_saved() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let recovery = root.path().join("recovery/review.wns");

            let error = export_with_recovery(
                &source,
                &unwritable_destination(root.path()),
                PROJECT_NAME,
                &CancellationToken::new(),
                Some(recovery.clone()),
            )
            .unwrap_err();

            assert!(error.to_string().contains(&recovery.display().to_string()));
        }

        #[test]
        fn does_not_write_a_recovery_archive_after_cancellation() {
            let root = tempfile::tempdir().unwrap();
            let source = project_folder(root.path());
            let recovery = root.path().join("recovery/review.wns");
            let cancellation = CancellationToken::new();
            cancellation.cancel();

            let result = export_with_recovery(
                &source,
                &unwritable_destination(root.path()),
                PROJECT_NAME,
                &cancellation,
                Some(recovery.clone()),
            );

            assert!(matches!(result, Err(WitnessError::Cancelled)));
            assert!(!recovery.exists());
        }
    }

    mod import_witness_archive {
        use super::*;

        #[test]
        fn refuses_to_extract_into_an_existing_folder() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            write_zip(
                &archive,
                &[("manifest.json", &manifest(WITNESS_FORMAT, WITNESS_VERSION))],
            );
            let existing = root.path().join("documents");
            fs::create_dir(&existing).unwrap();
            fs::write(existing.join("report.md"), b"# Findings").unwrap();

            let result = import_witness_archive(&archive, &existing);

            assert!(result.is_err());
            assert_eq!(fs::read(existing.join("report.md")).unwrap(), b"# Findings");
        }

        #[test]
        fn rejects_a_file_that_is_not_a_zip_archive() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            fs::write(&archive, b"SQLite format 3\0").unwrap();

            let result = import_witness_archive(&archive, &root.path().join("unpacked"));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_an_archive_without_a_manifest() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            write_zip(&archive, &[(".witness-project", PROJECT_NAME.as_bytes())]);

            let result = import_witness_archive(&archive, &root.path().join("unpacked"));

            assert!(matches!(result, Err(WitnessError::Project(_))));
        }

        #[test]
        fn rejects_an_unsupported_format_or_version() {
            let cases = [
                (
                    "previous version",
                    manifest(WITNESS_FORMAT, WITNESS_VERSION - 1),
                ),
                (
                    "newer version",
                    manifest(WITNESS_FORMAT, WITNESS_VERSION + 1),
                ),
                (
                    "other format",
                    manifest("witness-settings", WITNESS_VERSION),
                ),
            ];

            for (name, manifest) in cases {
                let root = tempfile::tempdir().unwrap();
                let archive = root.path().join("review.wns");
                write_zip(&archive, &[("manifest.json", &manifest)]);

                let result = import_witness_archive(&archive, &root.path().join("unpacked"));

                assert!(matches!(result, Err(WitnessError::Project(_))), "{name}");
            }
        }

        #[test]
        fn rejects_an_entry_that_escapes_the_destination() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            write_zip(
                &archive,
                &[
                    ("manifest.json", &manifest(WITNESS_FORMAT, WITNESS_VERSION)),
                    ("../escaped.txt", b"written outside the project"),
                ],
            );

            let result = import_witness_archive(&archive, &root.path().join("unpacked"));

            assert!(matches!(result, Err(WitnessError::Project(_))));
            assert!(!root.path().join("escaped.txt").exists());
        }

        #[test]
        fn removes_the_extracted_files_when_the_import_fails() {
            let root = tempfile::tempdir().unwrap();
            let archive = root.path().join("review.wns");
            write_zip(&archive, &[("workspace.json", WORKSPACE)]);
            let destination = root.path().join("unpacked");

            let result = import_witness_archive(&archive, &destination);

            assert!(result.is_err());
            assert!(!destination.exists());
        }
    }

    mod replace_file {
        use super::*;

        #[test]
        fn installs_the_new_file_over_the_destination() {
            let root = tempfile::tempdir().unwrap();
            let temporary = root.path().join(".review.wns.part");
            let destination = root.path().join("review.wns");
            fs::write(&temporary, b"new archive").unwrap();
            fs::write(&destination, b"previous archive").unwrap();

            replace_file(temporary, &destination).unwrap();

            assert_eq!(fs::read(&destination).unwrap(), b"new archive");
        }

        #[test]
        fn restores_the_destination_when_the_new_file_cannot_be_installed() {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join("review.wns");
            fs::write(&destination, b"previous archive").unwrap();

            let result = replace_file(root.path().join(".review.wns.part"), &destination);

            assert!(result.is_err());
            assert_eq!(fs::read(&destination).unwrap(), b"previous archive");
        }
    }
}
