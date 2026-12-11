use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::replay_history::{search_snippet, ReplayIdentityResponseRecord, ReplaySendHistoryEntry};
use super::Database;
use crate::error::{Result, WitnessError};

pub(super) const MIGRATION_REPLAY_TAB_CONTENT: &str = r#"
CREATE TABLE IF NOT EXISTS replay_tab_content (
    tab_key TEXT PRIMARY KEY,
    request BLOB NOT NULL,
    response BLOB NOT NULL,
    identity_responses TEXT NOT NULL DEFAULT '[]',
    active_identity_response_id TEXT,
    updated_at TEXT NOT NULL
);
"#;

const MAX_TAB_KEY_LEN: usize = 128;
const MAX_IMPORT_TABS: usize = 100_000;

pub type ReplayTabContent = ReplaySendHistoryEntry;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayTabContentImport {
    pub tab_key: String,
    pub content: ReplayTabContent,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayTabContentMatch {
    pub tab_key: String,
    pub snippet: String,
}

fn validate_key(tab_key: &str) -> Result<()> {
    if tab_key.trim().is_empty() || tab_key.len() > MAX_TAB_KEY_LEN {
        return Err(WitnessError::Project(
            "Replay tab key is empty or too long".into(),
        ));
    }
    Ok(())
}

fn encode_identity_responses(responses: &[ReplayIdentityResponseRecord]) -> Result<String> {
    Ok(serde_json::to_string(responses)?)
}

fn decode_identity_responses(stored: &str) -> Vec<ReplayIdentityResponseRecord> {
    serde_json::from_str(stored).unwrap_or_default()
}

const UPSERT: &str = "INSERT INTO replay_tab_content
         (tab_key, request, response, identity_responses, active_identity_response_id, updated_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
     ON CONFLICT(tab_key) DO UPDATE SET
         request = excluded.request,
         response = excluded.response,
         identity_responses = excluded.identity_responses,
         active_identity_response_id = excluded.active_identity_response_id,
         updated_at = excluded.updated_at";

impl Database {
    pub fn put_replay_tab_content(&self, tab_key: &str, content: &ReplayTabContent) -> Result<()> {
        validate_key(tab_key)?;
        self.connection.execute(
            UPSERT,
            params![
                tab_key,
                content.request,
                content.response,
                encode_identity_responses(&content.identity_responses)?,
                content.active_identity_response_id,
                chrono::Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn import_replay_tab_contents(&self, tabs: &[ReplayTabContentImport]) -> Result<usize> {
        if tabs.len() > MAX_IMPORT_TABS {
            return Err(WitnessError::Project(
                "Too many Replay tabs to import".into(),
            ));
        }
        for tab in tabs {
            validate_key(&tab.tab_key)?;
        }
        let now = chrono::Utc::now().to_rfc3339();
        let transaction = self.connection.unchecked_transaction()?;
        {
            let mut insert = transaction.prepare(UPSERT)?;
            for tab in tabs {
                insert.execute(params![
                    tab.tab_key,
                    tab.content.request,
                    tab.content.response,
                    encode_identity_responses(&tab.content.identity_responses)?,
                    tab.content.active_identity_response_id,
                    now,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(tabs.len())
    }

    pub fn replay_tab_content(&self, tab_key: &str) -> Result<Option<ReplayTabContent>> {
        self.connection
            .query_row(
                "SELECT request, response, identity_responses, active_identity_response_id
                 FROM replay_tab_content WHERE tab_key = ?1",
                params![tab_key],
                |row| {
                    let stored: String = row.get(2)?;
                    Ok(ReplayTabContent {
                        request: row.get(0)?,
                        response: row.get(1)?,
                        identity_responses: decode_identity_responses(&stored),
                        active_identity_response_id: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn delete_replay_tab_contents(&self, tab_keys: &[String]) -> Result<usize> {
        let transaction = self.connection.unchecked_transaction()?;
        let mut deleted = 0;
        for key in tab_keys {
            deleted += transaction.execute(
                "DELETE FROM replay_tab_content WHERE tab_key = ?1",
                params![key],
            )?;
        }
        transaction.commit()?;
        Ok(deleted)
    }

    pub fn copy_replay_tab_content(&self, from_key: &str, to_key: &str) -> Result<bool> {
        validate_key(to_key)?;
        if from_key == to_key {
            return Err(WitnessError::Project(
                "Replay tab content cannot be copied onto itself".into(),
            ));
        }
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM replay_tab_content WHERE tab_key = ?1",
            params![to_key],
        )?;
        let copied = transaction.execute(
            "INSERT INTO replay_tab_content
                 (tab_key, request, response, identity_responses, active_identity_response_id, updated_at)
             SELECT ?2, request, response, identity_responses, active_identity_response_id, ?3
             FROM replay_tab_content WHERE tab_key = ?1",
            params![from_key, to_key, chrono::Utc::now().to_rfc3339()],
        )?;
        transaction.commit()?;
        Ok(copied > 0)
    }

    pub fn prune_replay_tab_contents(&self, keep_keys: &[String]) -> Result<usize> {
        let keep: HashSet<&str> = keep_keys.iter().map(String::as_str).collect();
        let stale: Vec<String> = {
            let mut statement = self
                .connection
                .prepare("SELECT tab_key FROM replay_tab_content")?;
            let keys = statement.query_map([], |row| row.get::<_, String>(0))?;
            keys.collect::<std::result::Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|key| !keep.contains(key.as_str()))
                .collect()
        };
        self.delete_replay_tab_contents(&stale)
    }

    pub fn search_replay_tab_contents(
        &self,
        tab_keys: &[String],
        query: &str,
    ) -> Result<Vec<ReplayTabContentMatch>> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT request, response, identity_responses
             FROM replay_tab_content WHERE tab_key = ?1",
        )?;
        let mut matches = Vec::new();
        for key in tab_keys {
            let row = statement
                .query_row(params![key], |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .optional()?;
            let Some((request, response, identities)) = row else {
                continue;
            };
            let mut text = String::from_utf8_lossy(&request).into_owned();
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&response));
            for identity in decode_identity_responses(&identities) {
                text.push('\n');
                text.push_str(&identity.name);
                text.push('\n');
                text.push_str(&String::from_utf8_lossy(&identity.raw));
                if let Some(error) = identity.error {
                    text.push('\n');
                    text.push_str(&error);
                }
            }
            if let Some(snippet) = search_snippet(&text, &needle) {
                matches.push(ReplayTabContentMatch {
                    tab_key: key.clone(),
                    snippet,
                });
            }
        }
        Ok(matches)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_database;

    fn content(path: &str) -> ReplayTabContent {
        ReplayTabContent {
            request: format!("GET {path} HTTP/1.1\r\nHost: api.example.com\r\n\r\n").into_bytes(),
            response: b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{}".to_vec(),
            identity_responses: Vec::new(),
            active_identity_response_id: None,
        }
    }

    fn imported(tab_key: &str, path: &str) -> ReplayTabContentImport {
        ReplayTabContentImport {
            tab_key: tab_key.into(),
            content: content(path),
        }
    }

    fn keys(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn stored_keys(database: &Database, candidates: &[&str]) -> Vec<String> {
        candidates
            .iter()
            .filter(|key| database.replay_tab_content(key).unwrap().is_some())
            .map(|key| key.to_string())
            .collect()
    }

    mod put_replay_tab_content {
        use super::*;

        #[test]
        fn stores_the_content_with_its_identity_responses() {
            let (_dir, database) = temp_database();
            let mut tab = content("/api/orders/7");
            tab.identity_responses = vec![ReplayIdentityResponseRecord {
                execution_id: "execution-bob".into(),
                identity_id: "identity-bob".into(),
                name: "Bob".into(),
                color: String::new(),
                raw: b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec(),
                status: Some(403.0),
                duration_ms: None,
                size: None,
                error: None,
            }];

            database.put_replay_tab_content("tab-1", &tab).unwrap();

            assert_eq!(database.replay_tab_content("tab-1").unwrap(), Some(tab));
        }

        #[test]
        fn replaces_the_previous_content_of_the_tab() {
            let (_dir, database) = temp_database();
            database
                .put_replay_tab_content("tab-1", &content("/api/orders/7"))
                .unwrap();

            database
                .put_replay_tab_content("tab-1", &content("/api/orders/8"))
                .unwrap();

            assert_eq!(
                database.replay_tab_content("tab-1").unwrap(),
                Some(content("/api/orders/8"))
            );
        }

        #[test]
        fn rejects_a_blank_or_overlong_key() {
            let (_dir, database) = temp_database();

            for key in ["  ".to_string(), "k".repeat(129)] {
                let result = database.put_replay_tab_content(&key, &content("/"));

                assert!(result.is_err(), "{key:?}");
            }
        }
    }

    mod import_replay_tab_contents {
        use super::*;

        #[test]
        fn writes_every_tab() {
            let (_dir, database) = temp_database();

            database
                .import_replay_tab_contents(&[
                    imported("tab-1", "/api/orders/7"),
                    imported("tab-2", "/api/orders/8"),
                ])
                .unwrap();

            assert_eq!(
                stored_keys(&database, &["tab-1", "tab-2"]),
                ["tab-1", "tab-2"]
            );
        }

        #[test]
        fn writes_nothing_when_any_key_is_invalid() {
            let (_dir, database) = temp_database();

            let result = database.import_replay_tab_contents(&[
                imported("tab-1", "/api/orders/7"),
                imported(" ", "/api/orders/8"),
            ]);

            assert!(result.is_err());
            assert!(stored_keys(&database, &["tab-1"]).is_empty());
        }
    }

    mod delete_copy_and_prune {
        use super::*;

        fn tabs(database: &Database, tab_keys: &[&str]) {
            for key in tab_keys {
                database
                    .put_replay_tab_content(key, &content(&format!("/{key}")))
                    .unwrap();
            }
        }

        #[test]
        fn delete_removes_only_the_given_tabs() {
            let (_dir, database) = temp_database();
            tabs(&database, &["tab-1", "tab-2"]);

            let deleted = database
                .delete_replay_tab_contents(&keys(&["tab-1", "unknown"]))
                .unwrap();

            assert_eq!(deleted, 1);
            assert_eq!(stored_keys(&database, &["tab-1", "tab-2"]), ["tab-2"]);
        }

        #[test]
        fn copy_replaces_the_content_of_the_destination_tab() {
            let (_dir, database) = temp_database();
            database
                .put_replay_tab_content("source", &content("/api/orders/7"))
                .unwrap();
            database
                .put_replay_tab_content("copy", &content("/api/orders/8"))
                .unwrap();

            assert!(database.copy_replay_tab_content("source", "copy").unwrap());

            assert_eq!(
                database.replay_tab_content("copy").unwrap(),
                Some(content("/api/orders/7"))
            );
        }

        #[test]
        fn copy_onto_the_same_tab_is_rejected() {
            let (_dir, database) = temp_database();
            tabs(&database, &["tab-1"]);

            assert!(database.copy_replay_tab_content("tab-1", "tab-1").is_err());
            assert_eq!(stored_keys(&database, &["tab-1"]), ["tab-1"]);
        }

        #[test]
        fn prune_keeps_only_the_listed_tabs() {
            let (_dir, database) = temp_database();
            tabs(&database, &["open", "closed-1", "closed-2"]);

            let removed = database
                .prune_replay_tab_contents(&keys(&["open"]))
                .unwrap();

            assert_eq!(removed, 2);
            assert_eq!(
                stored_keys(&database, &["open", "closed-1", "closed-2"]),
                ["open"]
            );
        }
    }

    mod search_replay_tab_contents {
        use super::*;

        #[test]
        fn reports_each_matching_tab_with_a_snippet() {
            let (_dir, database) = temp_database();
            database
                .put_replay_tab_content("orders", &content("/api/orders/7"))
                .unwrap();
            database
                .put_replay_tab_content("profile", &content("/api/profile"))
                .unwrap();

            let matches = database
                .search_replay_tab_contents(&keys(&["orders", "profile"]), "ORDERS/7")
                .unwrap();

            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].tab_key, "orders");
            assert!(
                matches[0].snippet.contains("GET /api/orders/7"),
                "{}",
                matches[0].snippet
            );
        }

        #[test]
        fn searches_only_the_requested_tabs() {
            let (_dir, database) = temp_database();
            database
                .put_replay_tab_content("orders", &content("/api/orders/7"))
                .unwrap();

            let matches = database
                .search_replay_tab_contents(&keys(&["profile"]), "orders")
                .unwrap();

            assert!(matches.is_empty());
        }
    }
}
