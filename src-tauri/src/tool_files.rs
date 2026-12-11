use std::path::{Component, Path, PathBuf};

const WITNESS_FOLDER: &str = "WitnessProjects";
const EXPORTS_FOLDER: &str = "Exports";

pub fn witness_folder() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(WITNESS_FOLDER))
}

#[derive(Debug, Clone)]
pub struct ToolRoots {
    roots: Vec<PathBuf>,
    exports: Option<PathBuf>,
}

impl ToolRoots {
    pub fn for_project(project_archive: Option<&Path>) -> Self {
        Self::new(project_archive, witness_folder(), dirs::home_dir())
    }

    pub fn new(
        project_archive: Option<&Path>,
        witness_folder: Option<PathBuf>,
        home: Option<PathBuf>,
    ) -> Self {
        let home = home.and_then(|home| home.canonicalize().ok());
        let mut roots = Vec::new();
        if let Some(folder) = project_archive
            .and_then(Path::parent)
            .and_then(|folder| folder.canonicalize().ok())
        {
            let covers_home = home.as_ref().is_some_and(|home| home.starts_with(&folder));
            if !covers_home && folder.parent().is_some() {
                roots.push(folder);
            }
        }
        let exports = witness_folder
            .as_ref()
            .map(|folder| folder.join(EXPORTS_FOLDER));
        if let Some(folder) = witness_folder {
            roots.push(folder);
        }
        Self { roots, exports }
    }

    fn describe(&self) -> String {
        let names: Vec<String> = self
            .roots
            .iter()
            .map(|root| root.display().to_string())
            .collect();
        if names.is_empty() {
            "no folder is available".into()
        } else {
            names.join(" or ")
        }
    }

    fn outside(&self, path: &Path) -> String {
        format!(
            "Witness tools can only use files in the open project's folder or ~/{WITNESS_FOLDER} ({}). {} is outside them. Use the Witness window to pick other files.",
            self.describe(),
            path.display()
        )
    }

    fn absolute(&self, raw: &str) -> Result<PathBuf, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("path is required".into());
        }
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            return Ok(path);
        }
        let exports = self
            .exports
            .as_ref()
            .ok_or_else(|| "the home folder is unavailable".to_string())?;
        Ok(exports.join(path))
    }

    fn root_of(&self, path: &Path) -> Option<PathBuf> {
        self.roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .find(|root| path.starts_with(root))
    }

    fn check_inside(&self, canonical: &Path, shown: &Path) -> Result<(), String> {
        let root = self.root_of(canonical).ok_or_else(|| self.outside(shown))?;
        let hidden = canonical
            .strip_prefix(&root)
            .unwrap_or(canonical)
            .components()
            .any(|component| {
                matches!(component, Component::Normal(name) if name.to_string_lossy().starts_with('.'))
            });
        if hidden {
            return Err(format!(
                "Witness tools cannot use hidden files or folders: {}",
                shown.display()
            ));
        }
        Ok(())
    }

    pub fn existing_file(&self, raw: &str) -> Result<PathBuf, String> {
        let path = self.absolute(raw)?;
        let canonical = path
            .canonicalize()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        self.check_inside(&canonical, &path)?;
        if !canonical.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        Ok(canonical)
    }

    pub fn new_path(&self, raw: &str) -> Result<PathBuf, String> {
        let path = self.absolute(raw)?;
        let name = match path.components().next_back() {
            Some(Component::Normal(name)) => name.to_os_string(),
            _ => return Err(format!("{} is not a file name", path.display())),
        };
        let parent = path
            .parent()
            .ok_or_else(|| format!("{} has no parent folder", path.display()))?;
        if !parent.exists() && self.exports.as_deref() == Some(parent) {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        let parent = parent.canonicalize().map_err(|error| {
            format!(
                "{}: {error}. Witness tools do not create folders; choose an existing folder.",
                parent.display()
            )
        })?;
        let canonical = parent.join(name);
        self.check_inside(&canonical, &path)?;
        if std::fs::symlink_metadata(&canonical).is_ok() {
            return Err(format!(
                "{} already exists. Witness tools do not overwrite files; choose a new name.",
                path.display()
            ));
        }
        Ok(canonical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home folder holding the Witness folder, a project folder with one saved
    /// request, and a private folder no tool may reach.
    struct Home {
        _temp: tempfile::TempDir,
        home: PathBuf,
        witness: PathBuf,
        project: PathBuf,
        private: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            // Canonical, so expected paths match on systems where the temporary
            // directory is behind a symlink (macOS /var -> /private/var).
            let home = temp.path().canonicalize().unwrap().join("home");
            let witness = home.join(WITNESS_FOLDER);
            let project = home.join("engagements/payments");
            let private = home.join(".ssh");
            for folder in [&witness, &project, &private] {
                std::fs::create_dir_all(folder).unwrap();
            }
            std::fs::write(project.join("review.wns"), b"saved project").unwrap();
            std::fs::write(project.join("login.http"), b"POST /login HTTP/1.1\r\n\r\n").unwrap();
            std::fs::write(private.join("id_ed25519"), b"private key").unwrap();
            Self {
                _temp: temp,
                home,
                witness,
                project,
                private,
            }
        }

        fn roots(&self) -> ToolRoots {
            self.roots_for(Some(&self.project.join("review.wns")))
        }

        fn roots_for(&self, archive: Option<&Path>) -> ToolRoots {
            ToolRoots::new(archive, Some(self.witness.clone()), Some(self.home.clone()))
        }
    }

    fn text(path: &Path) -> String {
        path.display().to_string()
    }

    mod existing_file {
        use super::*;

        #[test]
        fn returns_a_file_in_the_project_folder() {
            let home = Home::new();
            let request = home.project.join("login.http");

            let resolved = home.roots().existing_file(&text(&request));

            assert_eq!(resolved.unwrap(), request);
        }

        #[test]
        fn returns_a_file_in_the_witness_folder_without_an_open_project() {
            let home = Home::new();
            let payloads = home.witness.join("payloads.txt");
            std::fs::write(&payloads, b"' OR 1=1 --").unwrap();

            let resolved = home.roots_for(None).existing_file(&text(&payloads));

            assert_eq!(resolved.unwrap(), payloads);
        }

        #[test]
        fn resolves_a_relative_path_inside_the_exports_folder() {
            let home = Home::new();
            let exports = home.witness.join(EXPORTS_FOLDER);
            std::fs::create_dir(&exports).unwrap();
            std::fs::write(exports.join("history.har"), b"{}").unwrap();

            let resolved = home.roots().existing_file("history.har");

            assert_eq!(resolved.unwrap(), exports.join("history.har"));
        }

        #[test]
        fn rejects_a_file_outside_every_allowed_folder() {
            let home = Home::new();
            let notes = home.home.join("notes.txt");
            std::fs::write(&notes, b"meeting notes").unwrap();

            let result = home.roots().existing_file(&text(&notes));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_path_that_climbs_out_of_the_project_folder() {
            let home = Home::new();
            let climbing = home.project.join("../../.ssh/id_ed25519");

            let result = home.roots().existing_file(&text(&climbing));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_relative_path_that_climbs_out_of_the_exports_folder() {
            let home = Home::new();
            std::fs::create_dir(home.witness.join(EXPORTS_FOLDER)).unwrap();

            let result = home.roots().existing_file("../../.ssh/id_ed25519");

            assert!(result.is_err());
        }

        #[test]
        fn rejects_project_files_when_no_project_is_open() {
            let home = Home::new();

            let result = home
                .roots_for(None)
                .existing_file(&text(&home.project.join("login.http")));

            assert!(result.is_err());
        }

        #[test]
        fn does_not_open_the_home_folder_for_a_project_saved_directly_in_it() {
            let home = Home::new();
            let archive = home.home.join("review.wns");
            std::fs::write(&archive, b"saved project").unwrap();

            let result = home
                .roots_for(Some(&archive))
                .existing_file(&text(&home.project.join("login.http")));

            assert!(result.is_err());
        }

        #[cfg(unix)]
        #[test]
        fn rejects_a_symlink_that_points_outside_the_allowed_folders() {
            let home = Home::new();
            let link = home.project.join("key.txt");
            std::os::unix::fs::symlink(home.private.join("id_ed25519"), &link).unwrap();

            let result = home.roots().existing_file(&text(&link));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_hidden_files_and_folders() {
            let home = Home::new();
            let hidden_file = home.project.join(".env");
            let hidden_folder = home.project.join(".git");
            std::fs::write(&hidden_file, b"API_TOKEN=redacted").unwrap();
            std::fs::create_dir(&hidden_folder).unwrap();
            std::fs::write(hidden_folder.join("config"), b"[core]").unwrap();

            for path in [hidden_file, hidden_folder.join("config")] {
                let result = home.roots().existing_file(&text(&path));

                assert!(result.is_err(), "{}", path.display());
            }
        }

        #[test]
        fn rejects_a_folder() {
            let home = Home::new();

            let result = home.roots().existing_file(&text(&home.project));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_blank_path() {
            let home = Home::new();

            assert!(home.roots().existing_file("  ").is_err());
        }
    }

    mod new_path {
        use super::*;

        #[test]
        fn accepts_a_new_file_in_the_project_folder() {
            let home = Home::new();
            let export = home.project.join("history.har");

            let resolved = home.roots().new_path(&text(&export));

            assert_eq!(resolved.unwrap(), export);
        }

        #[test]
        fn places_a_relative_path_in_the_exports_folder() {
            let home = Home::new();

            let resolved = home.roots().new_path("history.har");

            assert_eq!(
                resolved.unwrap(),
                home.witness.join(EXPORTS_FOLDER).join("history.har")
            );
        }

        #[test]
        fn creates_the_exports_folder_when_it_is_missing() {
            let home = Home::new();

            home.roots().new_path("history.har").unwrap();

            assert!(home.witness.join(EXPORTS_FOLDER).is_dir());
        }

        #[test]
        fn refuses_to_overwrite_an_existing_file() {
            let home = Home::new();

            let result = home
                .roots()
                .new_path(&text(&home.project.join("login.http")));

            assert!(result.is_err());
        }

        #[cfg(unix)]
        #[test]
        fn refuses_to_write_through_a_dangling_symlink() {
            let home = Home::new();
            let link = home.project.join("history.har");
            std::os::unix::fs::symlink(home.private.join("authorized_keys"), &link).unwrap();

            let result = home.roots().new_path(&text(&link));

            assert!(result.is_err());
        }

        #[test]
        fn does_not_create_missing_folders_outside_the_exports_folder() {
            let home = Home::new();
            let nested = home.project.join("reports/history.har");

            let result = home.roots().new_path(&text(&nested));

            assert!(result.is_err());
            assert!(!home.project.join("reports").exists());
        }

        #[test]
        fn rejects_a_file_outside_every_allowed_folder() {
            let home = Home::new();

            let result = home.roots().new_path(&text(&home.home.join("history.har")));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_relative_path_that_climbs_out_of_the_exports_folder() {
            let home = Home::new();

            let result = home.roots().new_path("../../.ssh/authorized_keys");

            assert!(result.is_err());
        }

        #[cfg(unix)]
        #[test]
        fn rejects_a_folder_symlinked_outside_the_allowed_folders() {
            let home = Home::new();
            let link = home.project.join("exports");
            std::os::unix::fs::symlink(&home.private, &link).unwrap();

            let result = home.roots().new_path(&text(&link.join("authorized_keys")));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_hidden_file_name() {
            let home = Home::new();

            let result = home.roots().new_path(&text(&home.project.join(".env")));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_path_without_a_file_name() {
            let home = Home::new();
            let parent = home.project.join("..");

            let result = home.roots().new_path(&text(&parent));

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_relative_path_when_the_home_folder_is_unknown() {
            let home = Home::new();
            let roots = ToolRoots::new(Some(&home.project.join("review.wns")), None, None);

            assert!(roots.new_path("history.har").is_err());
        }
    }
}
