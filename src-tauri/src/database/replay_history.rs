use std::collections::{HashMap, HashSet};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::Database;
use crate::error::{Result, WitnessError};

const MAX_TAB_KEY_LEN: usize = 128;
const MAX_HISTORY_INDEX: u32 = 1_000_000;
const SNIPPET_BEFORE: usize = 48;
const SNIPPET_AFTER: usize = 92;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayIdentityResponseRecord {
    pub execution_id: String,
    #[serde(default)]
    pub identity_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default, with = "crate::http::base64_bytes")]
    pub raw: Vec<u8>,
    #[serde(default)]
    pub status: Option<f64>,
    #[serde(default)]
    pub duration_ms: Option<f64>,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaySendHistoryEntry {
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(default, with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
    #[serde(default)]
    pub identity_responses: Vec<ReplayIdentityResponseRecord>,
    #[serde(default)]
    pub active_identity_response_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaySendHistoryMeta {
    pub index: u32,
    pub request_size: i64,
    pub response_size: i64,
    pub created_at: String,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "crate::http::base64_bytes::option"
    )]
    pub request: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaySendHistoryMatch {
    pub tab_key: String,
    pub index: u32,
    pub snippet: String,
}

fn validate_key(tab_key: &str) -> Result<()> {
    if tab_key.trim().is_empty() || tab_key.len() > MAX_TAB_KEY_LEN {
        return Err(WitnessError::Project(
            "Replay history key is empty or too long".into(),
        ));
    }
    Ok(())
}

fn validate_index(index: u32) -> Result<()> {
    if index > MAX_HISTORY_INDEX {
        return Err(WitnessError::Project(format!(
            "Replay history index {index} is out of range"
        )));
    }
    Ok(())
}

fn encode_identity_responses(responses: &[ReplayIdentityResponseRecord]) -> Result<String> {
    Ok(serde_json::to_string(responses)?)
}

fn decode_identity_responses(stored: &str) -> Vec<ReplayIdentityResponseRecord> {
    serde_json::from_str(stored).unwrap_or_default()
}

impl Database {
    pub fn put_replay_history_entry(
        &self,
        tab_key: &str,
        index: u32,
        entry: &ReplaySendHistoryEntry,
    ) -> Result<()> {
        validate_key(tab_key)?;
        validate_index(index)?;
        let identity_responses = encode_identity_responses(&entry.identity_responses)?;
        self.connection.execute(
            "INSERT INTO replay_send_history
                 (tab_key, idx, request, response, identity_responses, active_identity_response_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(tab_key, idx) DO UPDATE SET
                 request = excluded.request,
                 response = excluded.response,
                 identity_responses = excluded.identity_responses,
                 active_identity_response_id = excluded.active_identity_response_id",
            params![
                tab_key,
                index,
                entry.request,
                entry.response,
                identity_responses,
                entry.active_identity_response_id,
                chrono::Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn import_replay_history(
        &self,
        tab_key: &str,
        entries: &[ReplaySendHistoryEntry],
    ) -> Result<usize> {
        validate_key(tab_key)?;
        if entries.len() > MAX_HISTORY_INDEX as usize {
            return Err(WitnessError::Project(
                "Too many Replay history entries to import".into(),
            ));
        }
        let now = chrono::Utc::now().to_rfc3339();
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM replay_send_history WHERE tab_key = ?1",
            params![tab_key],
        )?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO replay_send_history
                     (tab_key, idx, request, response, identity_responses, active_identity_response_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (index, entry) in entries.iter().enumerate() {
                insert.execute(params![
                    tab_key,
                    index as u32,
                    entry.request,
                    entry.response,
                    encode_identity_responses(&entry.identity_responses)?,
                    entry.active_identity_response_id,
                    now,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(entries.len())
    }

    pub fn replay_history_entry(
        &self,
        tab_key: &str,
        index: u32,
    ) -> Result<Option<ReplaySendHistoryEntry>> {
        self.connection
            .query_row(
                "SELECT request, response, identity_responses, active_identity_response_id
                 FROM replay_send_history WHERE tab_key = ?1 AND idx = ?2",
                params![tab_key, index],
                |row| {
                    let stored: String = row.get(2)?;
                    Ok(ReplaySendHistoryEntry {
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

    pub fn list_replay_history(
        &self,
        tab_key: &str,
        include_requests: bool,
    ) -> Result<Vec<ReplaySendHistoryMeta>> {
        let mut statement = self.connection.prepare(
            "SELECT idx, length(request), length(response), created_at,
                    CASE WHEN ?2 THEN request ELSE NULL END
             FROM replay_send_history WHERE tab_key = ?1 ORDER BY idx",
        )?;
        let rows = statement.query_map(params![tab_key, include_requests], |row| {
            Ok(ReplaySendHistoryMeta {
                index: row.get(0)?,
                request_size: row.get(1)?,
                response_size: row.get(2)?,
                created_at: row.get(3)?,
                request: row.get(4)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn replay_history_counts(&self, tab_keys: &[String]) -> Result<HashMap<String, u32>> {
        let mut statement = self
            .connection
            .prepare("SELECT MAX(idx) FROM replay_send_history WHERE tab_key = ?1")?;
        let mut counts = HashMap::with_capacity(tab_keys.len());
        for key in tab_keys {
            let max: Option<u32> = statement.query_row(params![key], |row| row.get(0))?;
            counts.insert(key.clone(), max.map_or(0, |max| max + 1));
        }
        Ok(counts)
    }

    pub fn delete_replay_history(&self, tab_keys: &[String]) -> Result<usize> {
        let transaction = self.connection.unchecked_transaction()?;
        let mut deleted = 0;
        for key in tab_keys {
            deleted += transaction.execute(
                "DELETE FROM replay_send_history WHERE tab_key = ?1",
                params![key],
            )?;
        }
        transaction.commit()?;
        Ok(deleted)
    }

    pub fn copy_replay_history(&self, from_key: &str, to_key: &str) -> Result<usize> {
        validate_key(to_key)?;
        if from_key == to_key {
            return Err(WitnessError::Project(
                "Replay history cannot be copied onto itself".into(),
            ));
        }
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM replay_send_history WHERE tab_key = ?1",
            params![to_key],
        )?;
        let copied = transaction.execute(
            "INSERT INTO replay_send_history
                 (tab_key, idx, request, response, identity_responses, active_identity_response_id, created_at)
             SELECT ?2, idx, request, response, identity_responses, active_identity_response_id, created_at
             FROM replay_send_history WHERE tab_key = ?1",
            params![from_key, to_key],
        )?;
        transaction.commit()?;
        Ok(copied)
    }

    pub fn prune_replay_history(&self, keep_keys: &[String]) -> Result<usize> {
        let keep: HashSet<&str> = keep_keys.iter().map(String::as_str).collect();
        let stale: Vec<String> = {
            let mut statement = self
                .connection
                .prepare("SELECT DISTINCT tab_key FROM replay_send_history")?;
            let keys = statement.query_map([], |row| row.get::<_, String>(0))?;
            keys.collect::<std::result::Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|key| !keep.contains(key.as_str()))
                .collect()
        };
        self.delete_replay_history(&stale)
    }

    pub fn search_replay_history(
        &self,
        tab_keys: &[String],
        query: &str,
    ) -> Result<Vec<ReplaySendHistoryMatch>> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT idx, request, response, identity_responses
             FROM replay_send_history WHERE tab_key = ?1 ORDER BY idx",
        )?;
        let mut matches = Vec::new();
        for key in tab_keys {
            let mut rows = statement.query(params![key])?;
            while let Some(row) = rows.next()? {
                let request: Vec<u8> = row.get(1)?;
                let response: Vec<u8> = row.get(2)?;
                let identities: String = row.get(3)?;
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
                    matches.push(ReplaySendHistoryMatch {
                        tab_key: key.clone(),
                        index: row.get(0)?,
                        snippet,
                    });
                    break;
                }
            }
        }
        Ok(matches)
    }
}

pub(super) fn search_snippet(text: &str, needle: &str) -> Option<String> {
    let position = text.to_ascii_lowercase().find(needle)?;
    let mut start = position;
    for _ in 0..SNIPPET_BEFORE {
        match text[..start].chars().next_back() {
            Some(character) => start -= character.len_utf8(),
            None => break,
        }
    }
    let mut end = position + needle.len();
    for _ in 0..SNIPPET_AFTER {
        match text[end..].chars().next() {
            Some(character) => end += character.len_utf8(),
            None => break,
        }
    }
    let body = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        body,
        if end < text.len() { "…" } else { "" }
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_database;

    const PROFILE_REQUEST: &str = "GET /api/profile HTTP/1.1\r\nHost: api.example.com\r\n\r\n";

    fn sent(request: &str, response: &str) -> ReplaySendHistoryEntry {
        ReplaySendHistoryEntry {
            request: request.as_bytes().to_vec(),
            response: response.as_bytes().to_vec(),
            identity_responses: Vec::new(),
            active_identity_response_id: None,
        }
    }

    fn profile(user: &str) -> ReplaySendHistoryEntry {
        sent(
            PROFILE_REQUEST,
            &format!("HTTP/1.1 200 OK\r\n\r\n{{\"user\":\"{user}\"}}"),
        )
    }

    fn identity_response(
        name: &str,
        raw: &str,
        error: Option<&str>,
    ) -> ReplayIdentityResponseRecord {
        ReplayIdentityResponseRecord {
            execution_id: format!("execution-{name}"),
            identity_id: format!("identity-{name}"),
            name: name.into(),
            color: String::new(),
            raw: raw.as_bytes().to_vec(),
            status: Some(200.0),
            duration_ms: None,
            size: None,
            error: error.map(str::to_owned),
        }
    }

    fn keys(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn stored_entries(database: &Database, tab_key: &str) -> Vec<ReplaySendHistoryEntry> {
        let count = database.replay_history_counts(&keys(&[tab_key])).unwrap()[tab_key];
        (0..count)
            .map(|index| {
                database
                    .replay_history_entry(tab_key, index)
                    .unwrap()
                    .expect("stored entry")
            })
            .collect()
    }

    mod put_replay_history_entry {
        use super::*;

        #[test]
        fn stores_the_entry_with_its_identity_responses() {
            let (_dir, database) = temp_database();
            let mut entry = profile("alice");
            entry.identity_responses = vec![identity_response(
                "bob",
                "HTTP/1.1 403 Forbidden\r\n\r\n",
                None,
            )];
            entry.active_identity_response_id = Some("execution-bob".into());

            database
                .put_replay_history_entry("tab-1", 0, &entry)
                .unwrap();

            assert_eq!(
                database.replay_history_entry("tab-1", 0).unwrap(),
                Some(entry)
            );
        }

        #[test]
        fn replaces_the_entry_at_an_existing_index() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("tab-1", 0, &profile("alice"))
                .unwrap();

            database
                .put_replay_history_entry("tab-1", 0, &profile("bob"))
                .unwrap();

            assert_eq!(stored_entries(&database, "tab-1"), [profile("bob")]);
        }

        #[test]
        fn rejects_invalid_keys_and_indexes() {
            let (_dir, database) = temp_database();
            let longest_key = "k".repeat(128);
            let too_long_key = "k".repeat(129);
            let cases = [
                ("blank key", "  ", 0, false),
                ("longest key", longest_key.as_str(), 0, true),
                ("key over 128 bytes", too_long_key.as_str(), 0, false),
                ("largest index", "tab-1", 1_000_000, true),
                ("index past the largest", "tab-1", 1_000_001, false),
            ];

            for (name, key, index, valid) in cases {
                let result = database.put_replay_history_entry(key, index, &profile("alice"));

                assert_eq!(result.is_ok(), valid, "{name}");
            }
        }
    }

    mod replay_history_entry {
        use super::*;

        #[test]
        fn reads_corrupt_identity_responses_as_empty() {
            let (_dir, database) = temp_database();
            let mut entry = profile("alice");
            entry.identity_responses =
                vec![identity_response("bob", "HTTP/1.1 200 OK\r\n\r\n", None)];
            database
                .put_replay_history_entry("tab-1", 0, &entry)
                .unwrap();
            database
                .connection
                .execute(
                    "UPDATE replay_send_history SET identity_responses = '[{'",
                    [],
                )
                .unwrap();

            let stored = database.replay_history_entry("tab-1", 0).unwrap().unwrap();

            assert!(stored.identity_responses.is_empty());
        }
    }

    mod import_replay_history {
        use super::*;

        #[test]
        fn replaces_the_whole_history_of_the_tab() {
            let (_dir, database) = temp_database();
            for (index, user) in ["alice", "bob", "carol"].into_iter().enumerate() {
                database
                    .put_replay_history_entry("tab-1", index as u32, &profile(user))
                    .unwrap();
            }

            database
                .import_replay_history("tab-1", &[profile("dave"), profile("erin")])
                .unwrap();

            assert_eq!(
                stored_entries(&database, "tab-1"),
                [profile("dave"), profile("erin")]
            );
        }
    }

    mod list_replay_history {
        use super::*;

        #[test]
        fn reports_message_sizes_in_index_order() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("tab-1", 1, &profile("bob"))
                .unwrap();
            database
                .put_replay_history_entry("tab-1", 0, &sent(PROFILE_REQUEST, ""))
                .unwrap();

            let listed = database.list_replay_history("tab-1", false).unwrap();

            let sizes: Vec<(u32, i64)> = listed
                .iter()
                .map(|meta| (meta.index, meta.response_size))
                .collect();
            assert_eq!(sizes, [(0, 0), (1, profile("bob").response.len() as i64)]);
        }

        #[test]
        fn includes_requests_only_when_asked() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("tab-1", 0, &profile("alice"))
                .unwrap();

            let without = database.list_replay_history("tab-1", false).unwrap();
            let with = database.list_replay_history("tab-1", true).unwrap();

            assert_eq!(without[0].request, None);
            assert_eq!(with[0].request.as_deref(), Some(PROFILE_REQUEST.as_bytes()));
        }
    }

    mod replay_history_counts {
        use super::*;

        #[test]
        fn reports_the_next_free_index_for_every_requested_tab() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("tab-1", 0, &profile("alice"))
                .unwrap();
            database
                .put_replay_history_entry("tab-1", 4, &profile("bob"))
                .unwrap();

            let counts = database
                .replay_history_counts(&keys(&["tab-1", "tab-2"]))
                .unwrap();

            assert_eq!(
                counts,
                HashMap::from([("tab-1".to_string(), 5), ("tab-2".to_string(), 0)])
            );
        }
    }

    mod delete_copy_and_prune {
        use super::*;

        fn tabs_with_history(database: &Database, tab_keys: &[&str]) {
            for key in tab_keys {
                database
                    .put_replay_history_entry(key, 0, &profile(key))
                    .unwrap();
            }
        }

        fn tabs_left(database: &Database, tab_keys: &[&str]) -> Vec<String> {
            let counts = database.replay_history_counts(&keys(tab_keys)).unwrap();
            let mut left: Vec<String> = counts
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(key, _)| key)
                .collect();
            left.sort();
            left
        }

        #[test]
        fn delete_removes_only_the_given_tabs() {
            let (_dir, database) = temp_database();
            tabs_with_history(&database, &["tab-1", "tab-2"]);

            database.delete_replay_history(&keys(&["tab-1"])).unwrap();

            assert_eq!(tabs_left(&database, &["tab-1", "tab-2"]), ["tab-2"]);
        }

        #[test]
        fn copy_replaces_the_history_of_the_destination_tab() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("source", 0, &profile("alice"))
                .unwrap();
            database
                .put_replay_history_entry("source", 1, &profile("bob"))
                .unwrap();
            database
                .put_replay_history_entry("copy", 0, &profile("carol"))
                .unwrap();

            let copied = database.copy_replay_history("source", "copy").unwrap();

            assert_eq!(copied, 2);
            assert_eq!(
                stored_entries(&database, "copy"),
                [profile("alice"), profile("bob")]
            );
        }

        #[test]
        fn copy_onto_the_same_tab_is_rejected() {
            let (_dir, database) = temp_database();
            tabs_with_history(&database, &["tab-1"]);

            assert!(database.copy_replay_history("tab-1", "tab-1").is_err());
            assert_eq!(tabs_left(&database, &["tab-1"]), ["tab-1"]);
        }

        #[test]
        fn prune_keeps_only_the_listed_tabs() {
            let (_dir, database) = temp_database();
            tabs_with_history(&database, &["open", "closed-1", "closed-2"]);

            let removed = database.prune_replay_history(&keys(&["open"])).unwrap();

            assert_eq!(removed, 2);
            assert_eq!(
                tabs_left(&database, &["open", "closed-1", "closed-2"]),
                ["open"]
            );
        }
    }

    mod search_replay_history {
        use super::*;

        #[test]
        fn reports_the_first_matching_entry_of_each_tab() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("tab-1", 0, &profile("alice"))
                .unwrap();
            database
                .put_replay_history_entry("tab-1", 1, &profile("alice-admin"))
                .unwrap();
            database
                .put_replay_history_entry("tab-2", 0, &profile("bob"))
                .unwrap();
            database
                .put_replay_history_entry("tab-2", 1, &profile("alice"))
                .unwrap();

            let matches = database
                .search_replay_history(&keys(&["tab-1", "tab-2"]), "ALICE")
                .unwrap();

            let found: Vec<(&str, u32)> = matches
                .iter()
                .map(|found| (found.tab_key.as_str(), found.index))
                .collect();
            assert_eq!(found, [("tab-1", 0), ("tab-2", 1)]);
        }

        #[test]
        fn searches_identity_responses_and_their_errors() {
            let (_dir, database) = temp_database();
            for (key, record) in [
                (
                    "by-body",
                    identity_response("bob", "HTTP/1.1 200 OK\r\n\r\n{\"role\":\"admin\"}", None),
                ),
                (
                    "by-error",
                    identity_response("carol", "", Some("admin session expired")),
                ),
            ] {
                let mut entry = profile("alice");
                entry.identity_responses = vec![record];
                database.put_replay_history_entry(key, 0, &entry).unwrap();
            }

            let matches = database
                .search_replay_history(&keys(&["by-body", "by-error"]), "admin")
                .unwrap();

            assert_eq!(matches.len(), 2);
        }

        #[test]
        fn returns_nothing_for_a_blank_query() {
            let (_dir, database) = temp_database();
            database
                .put_replay_history_entry("tab-1", 0, &profile("alice"))
                .unwrap();

            assert!(database
                .search_replay_history(&keys(&["tab-1"]), "  ")
                .unwrap()
                .is_empty());
        }

        #[test]
        fn shortens_long_text_around_the_match_on_character_boundaries() {
            let (_dir, database) = temp_database();
            // Multi-byte padding on both sides makes a byte-based cut land inside a character.
            let padding = "é".repeat(200);
            let request =
                format!("POST /api/notes HTTP/1.1\r\n\r\n{padding} csrf_token=7f3a {padding}");
            database
                .put_replay_history_entry("tab-1", 0, &sent(&request, ""))
                .unwrap();

            let matches = database
                .search_replay_history(&keys(&["tab-1"]), "csrf_token")
                .unwrap();

            let snippet = &matches[0].snippet;
            assert!(
                snippet.starts_with('…') && snippet.ends_with('…'),
                "{snippet}"
            );
            assert!(snippet.contains("csrf_token=7f3a"), "{snippet}");
        }
    }

    #[test]
    fn entries_from_the_interface_carry_messages_as_base64() {
        let json = serde_json::json!({ "request": "R0VUIC8gSFRUUC8xLjENCg0K" });

        let entry: ReplaySendHistoryEntry = serde_json::from_value(json).unwrap();

        assert_eq!(entry.request, b"GET / HTTP/1.1\r\n\r\n");
    }
}
