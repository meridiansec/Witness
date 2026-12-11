use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use super::Database;
use crate::{
    error::{Result, WitnessError},
    history::HistoryEntry,
    slices::{self, normalize_clauses, normalize_name, RunnableSlice, SliceClause, SliceRecord},
};

const LIST_SQL: &str = "SELECT s.id, s.name, s.paused, s.clauses, s.created_at, \
     (SELECT COUNT(*) FROM request_slice_tags t WHERE t.slice_id = s.id) \
     FROM slices s ORDER BY s.created_at, s.name";

impl Database {
    pub fn list_slices(&self) -> Result<Vec<SliceRecord>> {
        let mut statement = self.connection.prepare(LIST_SQL)?;
        let rows = statement.query_map([], map_slice)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn running_slices(&self) -> Result<Vec<RunnableSlice>> {
        let mut statement = self
            .connection
            .prepare("SELECT id, clauses FROM slices WHERE paused = 0 ORDER BY created_at, name")?;
        let rows = statement.query_map([], |row| {
            let stored: String = row.get(1)?;
            let clauses = decode_clauses(&stored).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(RunnableSlice {
                id: row.get(0)?,
                clauses,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn create_slice(&self, name: &str, clauses: Vec<SliceClause>) -> Result<SliceRecord> {
        let name = normalize_name(name)?;
        let clauses = normalize_clauses(clauses)?;
        self.ensure_capacity()?;
        self.ensure_name_available(&name, None)?;
        let id = Uuid::new_v4().to_string();
        let now = chrono::Utc::now().to_rfc3339();
        let stored = serde_json::to_string(&clauses)?;
        self.connection.execute(
            "INSERT INTO slices (id, name, paused, clauses, created_at) VALUES (?1, ?2, 0, ?3, ?4)",
            params![id, name, stored, now],
        )?;
        self.slice_by_id(&id)
    }

    pub fn set_slice_paused(&self, id: &str, paused: bool) -> Result<SliceRecord> {
        let updated = self.connection.execute(
            "UPDATE slices SET paused = ?2 WHERE id = ?1",
            params![id, paused],
        )?;
        if updated == 0 {
            return Err(missing());
        }
        self.slice_by_id(id)
    }

    pub fn rename_slice(&self, id: &str, name: &str) -> Result<SliceRecord> {
        let name = normalize_name(name)?;
        self.ensure_name_available(&name, Some(id))?;
        let updated = self.connection.execute(
            "UPDATE slices SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        if updated == 0 {
            return Err(missing());
        }
        self.slice_by_id(id)
    }

    pub fn duplicate_slice(&self, id: &str, name: &str) -> Result<SliceRecord> {
        let clauses = self.clauses_for(id)?;
        self.create_slice(name, clauses)
    }

    pub fn delete_slice(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM slices WHERE id = ?1", [id])?
            > 0)
    }

    pub(in crate::database) fn attach_slice_tags(
        &self,
        entries: &mut [HistoryEntry],
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut sql = String::from(
            "SELECT t.request_id, s.name \
             FROM request_slice_tags t \
             JOIN slices s ON s.id = t.slice_id \
             WHERE t.request_id IN (",
        );
        for index in 0..entries.len() {
            if index > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push_str(") ORDER BY t.request_id, s.name");
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(
            rusqlite::params_from_iter(entries.iter().map(|entry| entry.id.clone())),
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        let mut tags: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for row in rows {
            let (id, name) = row?;
            tags.entry(id).or_default().push(name);
        }
        for entry in entries {
            entry.tags = tags.remove(&entry.id).unwrap_or_default();
        }
        Ok(())
    }

    fn slice_by_id(&self, id: &str) -> Result<SliceRecord> {
        self.connection
            .query_row(
                "SELECT s.id, s.name, s.paused, s.clauses, s.created_at, \
                 (SELECT COUNT(*) FROM request_slice_tags t WHERE t.slice_id = s.id) \
                 FROM slices s WHERE s.id = ?1",
                [id],
                map_slice,
            )
            .map_err(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => missing(),
                other => other.into(),
            })
    }

    fn clauses_for(&self, id: &str) -> Result<Vec<SliceClause>> {
        let stored: Option<String> = self
            .connection
            .query_row("SELECT clauses FROM slices WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(stored) = stored else {
            return Err(missing());
        };
        decode_clauses(&stored).map_err(|error| WitnessError::Project(error.to_string()))
    }

    fn ensure_capacity(&self) -> Result<()> {
        let count: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM slices", [], |row| row.get(0))?;
        if count >= slices::slice_limit() {
            return Err(WitnessError::Project(format!(
                "a project can have at most {} slices",
                slices::slice_limit()
            )));
        }
        Ok(())
    }

    fn ensure_name_available(&self, name: &str, except_id: Option<&str>) -> Result<()> {
        let taken: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM slices WHERE name = ?1 COLLATE NOCASE AND id != ?2)",
            params![name, except_id.unwrap_or("")],
            |row| row.get(0),
        )?;
        if taken {
            return Err(WitnessError::Project(format!(
                "a slice named \"{name}\" already exists"
            )));
        }
        Ok(())
    }
}

pub(super) fn tag_request(
    connection: &rusqlite::Connection,
    request_id: &str,
    slice_ids: &[String],
) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for slice_id in slice_ids {
        if !seen.insert(slice_id.clone()) {
            continue;
        }
        let name: Option<String> = connection
            .query_row(
                "SELECT name FROM slices WHERE id = ?1 AND paused = 0",
                [slice_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(name) = name else {
            continue;
        };
        connection.execute(
            "INSERT OR IGNORE INTO request_slice_tags (request_id, slice_id) VALUES (?1, ?2)",
            params![request_id, slice_id],
        )?;
        names.push((name, slice_id.clone()));
    }
    names.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(names.into_iter().map(|(name, _)| name).collect())
}

fn map_slice(row: &rusqlite::Row<'_>) -> rusqlite::Result<SliceRecord> {
    let stored: String = row.get(3)?;
    let clauses = decode_clauses(&stored).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(SliceRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        paused: row.get(2)?,
        clauses,
        created_at: row.get(4)?,
        match_count: row.get::<_, i64>(5)? as u64,
    })
}

fn decode_clauses(stored: &str) -> Result<Vec<SliceClause>> {
    Ok(serde_json::from_str(stored)?)
}

fn missing() -> WitnessError {
    WitnessError::Project("slice was not found".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::test_fixtures::{domain_clause, Exchange};
    use crate::database::HistoryFilter;
    use crate::slices::{HeaderSide, HostMode, MessageLocation, SlicePredicate};
    use crate::test_support::temp_database;

    fn slice(database: &Database, name: &str) -> SliceRecord {
        database
            .create_slice(name, vec![domain_clause("example.com")])
            .expect("create slice")
    }

    fn history_tags(database: &Database) -> Vec<(String, Vec<String>)> {
        database
            .query_history(&HistoryFilter::default(), 0, 100)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.id, entry.tags))
            .collect()
    }

    fn match_count(database: &Database, id: &str) -> u64 {
        database
            .list_slices()
            .unwrap()
            .into_iter()
            .find(|slice| slice.id == id)
            .expect("listed slice")
            .match_count
    }

    mod create_slice {
        use super::*;

        #[test]
        fn trims_the_name() {
            let (_dir, database) = temp_database();

            let created = slice(&database, "  Auth flows  ");

            assert_eq!(created.name, "Auth flows");
        }

        #[test]
        fn rejects_a_name_already_used_ignoring_case() {
            let (_dir, database) = temp_database();
            slice(&database, "Auth flows");

            let result = database.create_slice("AUTH FLOWS", vec![domain_clause("example.com")]);

            assert!(result.is_err());
        }

        #[test]
        fn allows_at_most_50_slices_per_project() {
            let (_dir, database) = temp_database();
            for number in 1..=50 {
                slice(&database, &format!("Slice {number}"));
            }

            let result = database.create_slice("Slice 51", vec![domain_clause("example.com")]);

            assert!(result.is_err());
        }

        #[test]
        fn rejects_a_slice_without_clauses() {
            let (_dir, database) = temp_database();

            assert!(database.create_slice("Auth flows", Vec::new()).is_err());
        }

        #[test]
        fn stores_every_kind_of_clause_in_normalized_form() {
            let (_dir, database) = temp_database();
            let clause = |negated, predicate| SliceClause { negated, predicate };
            let clauses = vec![
                clause(
                    false,
                    SlicePredicate::Host {
                        value: "API.Example.com:443".into(),
                        mode: HostMode::Subdomain,
                    },
                ),
                clause(
                    false,
                    SlicePredicate::Method {
                        methods: vec!["post".into(), "put".into()],
                    },
                ),
                clause(
                    true,
                    SlicePredicate::Status {
                        codes: vec![404],
                        classes: vec![5],
                    },
                ),
                clause(
                    false,
                    SlicePredicate::Substring {
                        location: MessageLocation::Response,
                        value: "\"role\":\"admin\"".into(),
                    },
                ),
                clause(
                    false,
                    SlicePredicate::Header {
                        location: HeaderSide::Either,
                        name: "Authorization".into(),
                        value: None,
                    },
                ),
            ];
            let expected = normalize_clauses(clauses.clone()).unwrap();
            database.create_slice("Admin API", clauses).unwrap();

            let stored = database.list_slices().unwrap().remove(0);

            assert_eq!(stored.clauses, expected);
        }
    }

    mod rename_slice {
        use super::*;

        #[test]
        fn allows_changing_only_the_case_of_its_own_name() {
            let (_dir, database) = temp_database();
            let created = slice(&database, "auth flows");

            let renamed = database.rename_slice(&created.id, "Auth Flows").unwrap();

            assert_eq!(renamed.name, "Auth Flows");
        }

        #[test]
        fn rejects_a_name_used_by_another_slice() {
            let (_dir, database) = temp_database();
            slice(&database, "Auth flows");
            let other = slice(&database, "Admin");

            assert!(database.rename_slice(&other.id, "auth flows").is_err());
        }
    }

    mod set_slice_paused {
        use super::*;

        #[test]
        fn removes_a_paused_slice_from_the_running_slices() {
            let (_dir, database) = temp_database();
            let paused = slice(&database, "Auth flows");
            let running = slice(&database, "Admin");

            database.set_slice_paused(&paused.id, true).unwrap();

            let ids: Vec<String> = database
                .running_slices()
                .unwrap()
                .into_iter()
                .map(|slice| slice.id)
                .collect();
            assert_eq!(ids, [running.id]);
        }

        #[test]
        fn rejects_an_unknown_slice() {
            let (_dir, database) = temp_database();

            assert!(database.set_slice_paused("unknown", true).is_err());
        }
    }

    mod duplicate_slice {
        use super::*;

        #[test]
        fn copies_the_clauses_under_the_new_name() {
            let (_dir, database) = temp_database();
            let original = slice(&database, "Auth flows");

            let copy = database
                .duplicate_slice(&original.id, "Auth flows (staging)")
                .unwrap();

            assert_ne!(copy.id, original.id);
            assert_eq!(copy.clauses, original.clauses);
        }

        #[test]
        fn rejects_an_unknown_slice() {
            let (_dir, database) = temp_database();

            assert!(database.duplicate_slice("unknown", "Copy").is_err());
        }
    }

    mod tagging {
        use super::*;

        #[test]
        fn applies_only_running_slices_that_exist() {
            let (_dir, mut database) = temp_database();
            let running = slice(&database, "Auth flows");
            let paused = slice(&database, "Admin");
            database.set_slice_paused(&paused.id, true).unwrap();

            let applied = Exchange::get("login", "example.com", "/login").insert_tagged(
                &mut database,
                &[running.id, paused.id, "deleted-slice".into()],
            );

            assert_eq!(applied, ["Auth flows"]);
        }

        #[test]
        fn returns_each_slice_name_once_in_sorted_order() {
            let (_dir, mut database) = temp_database();
            let checkout = slice(&database, "Checkout");
            let auth = slice(&database, "Auth flows");

            let applied = Exchange::get("login", "example.com", "/login")
                .insert_tagged(&mut database, &[checkout.id.clone(), auth.id, checkout.id]);

            assert_eq!(applied, ["Auth flows", "Checkout"]);
        }

        #[test]
        fn history_entries_carry_the_names_of_their_slices() {
            let (_dir, mut database) = temp_database();
            let auth = slice(&database, "Auth flows");
            Exchange::get("login", "example.com", "/login")
                .insert_tagged(&mut database, &[auth.id]);

            assert_eq!(
                history_tags(&database),
                [("login".to_string(), vec!["Auth flows".to_string()])]
            );
        }

        #[test]
        fn list_slices_counts_the_requests_each_slice_matched() {
            let (_dir, mut database) = temp_database();
            let auth = slice(&database, "Auth flows");
            Exchange::get("login", "example.com", "/login")
                .insert_tagged(&mut database, std::slice::from_ref(&auth.id));
            Exchange::get("logout", "example.com", "/logout")
                .insert_tagged(&mut database, std::slice::from_ref(&auth.id));

            assert_eq!(match_count(&database, &auth.id), 2);
        }

        #[test]
        fn deleting_a_slice_removes_its_tag_from_history() {
            let (_dir, mut database) = temp_database();
            let auth = slice(&database, "Auth flows");
            Exchange::get("login", "example.com", "/login")
                .insert_tagged(&mut database, std::slice::from_ref(&auth.id));

            database.delete_slice(&auth.id).unwrap();

            assert_eq!(history_tags(&database), [("login".to_string(), Vec::new())]);
        }

        #[test]
        fn deleting_an_exchange_lowers_the_match_count() {
            let (_dir, mut database) = temp_database();
            let auth = slice(&database, "Auth flows");
            Exchange::get("login", "example.com", "/login")
                .insert_tagged(&mut database, std::slice::from_ref(&auth.id));

            database.delete_exchange("login").unwrap();

            assert_eq!(match_count(&database, &auth.id), 0);
        }
    }

    mod list_slices {
        use super::*;

        #[test]
        fn fails_when_stored_clauses_are_corrupt() {
            let (_dir, database) = temp_database();
            slice(&database, "Auth flows");
            database
                .connection
                .execute("UPDATE slices SET clauses = '{\"truncated\":'", [])
                .unwrap();

            assert!(database.list_slices().is_err());
        }
    }
}
