//! Fixtures shared by unit tests in more than one module.

use tempfile::TempDir;

use crate::database::Database;

/// Opens a project database in a new temporary directory.
///
/// Keep the returned directory alive for as long as the database is used; the
/// directory and everything in it are removed when it is dropped.
pub fn temp_database() -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("create temporary project directory");
    let database = Database::open(dir.path()).expect("open project database");
    (dir, database)
}
