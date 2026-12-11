use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use super::Database;
use crate::error::{Result, WitnessError};

pub(super) const MIGRATION_FORGE_CHATS: &str = r#"
CREATE TABLE IF NOT EXISTS forge_chats (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    message_count INTEGER NOT NULL DEFAULT 0,
    user_message_count INTEGER NOT NULL DEFAULT 0,
    messages TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX IF NOT EXISTS idx_forge_chats_created ON forge_chats(created_at DESC);
"#;

const MAX_ID_CHARS: usize = 128;
const MAX_TITLE_CHARS: usize = 256;
const MAX_MESSAGES_BYTES: usize = 128 * 1024 * 1024;

const SUMMARY_COLUMNS: &str =
    "id, title, created_at, updated_at, message_count, user_message_count";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ForgeChatSummary {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: i64,
    pub user_message_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeChatRecord {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub messages: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeChatInput {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub messages: serde_json::Value,
}

struct PreparedChat<'a> {
    id: &'a str,
    title: &'a str,
    created_at: i64,
    messages: String,
    message_count: i64,
    user_message_count: i64,
}

fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Project(message.into())
}

fn prepare(input: &ForgeChatInput) -> Result<PreparedChat<'_>> {
    let id = input.id.as_str();
    if id.trim().is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control)
    {
        return Err(invalid("Forge chat id is invalid"));
    }
    let title = input.title.trim();
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(invalid("Forge chat title is too long"));
    }
    let messages = input
        .messages
        .as_array()
        .ok_or_else(|| invalid("Forge chat messages must be an array"))?;
    let mut user_message_count = 0_i64;
    for message in messages {
        let role = message
            .as_object()
            .ok_or_else(|| invalid("Forge chat messages must be objects"))?
            .get("role")
            .and_then(serde_json::Value::as_str);
        if role == Some("user") {
            user_message_count += 1;
        }
    }
    let serialized = serde_json::to_string(&input.messages)?;
    if serialized.len() > MAX_MESSAGES_BYTES {
        return Err(invalid("Forge chat is too large to save"));
    }
    Ok(PreparedChat {
        id,
        title: if title.is_empty() { "New chat" } else { title },
        created_at: input.created_at,
        messages: serialized,
        message_count: messages.len() as i64,
        user_message_count,
    })
}

fn map_summary(row: &Row<'_>) -> rusqlite::Result<ForgeChatSummary> {
    Ok(ForgeChatSummary {
        id: row.get(0)?,
        title: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        message_count: row.get(4)?,
        user_message_count: row.get(5)?,
    })
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Database {
    pub fn list_forge_chats(&self) -> Result<Vec<ForgeChatSummary>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM forge_chats ORDER BY created_at DESC, id DESC"
        ))?;
        let rows = statement.query_map([], map_summary)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn forge_chat(&self, id: &str) -> Result<Option<ForgeChatRecord>> {
        let row = self
            .connection
            .query_row(
                "SELECT id, title, created_at, updated_at, messages FROM forge_chats WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, title, created_at, updated_at, messages)) = row else {
            return Ok(None);
        };
        Ok(Some(ForgeChatRecord {
            id,
            title,
            created_at,
            updated_at,
            messages: serde_json::from_str(&messages)?,
        }))
    }

    pub fn save_forge_chat(&self, input: &ForgeChatInput) -> Result<ForgeChatSummary> {
        let chat = prepare(input)?;
        self.connection.execute(
            "INSERT INTO forge_chats
                (id, title, created_at, updated_at, message_count, user_message_count, messages)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                updated_at = excluded.updated_at,
                message_count = excluded.message_count,
                user_message_count = excluded.user_message_count,
                messages = excluded.messages",
            params![
                chat.id,
                chat.title,
                chat.created_at,
                now_millis(),
                chat.message_count,
                chat.user_message_count,
                chat.messages
            ],
        )?;
        Ok(self.connection.query_row(
            &format!("SELECT {SUMMARY_COLUMNS} FROM forge_chats WHERE id = ?1"),
            params![chat.id],
            map_summary,
        )?)
    }

    pub fn delete_forge_chat(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .execute("DELETE FROM forge_chats WHERE id = ?1", params![id])?
            > 0)
    }

    pub fn import_forge_chats(&mut self, inputs: &[ForgeChatInput]) -> Result<usize> {
        let prepared = inputs.iter().map(prepare).collect::<Result<Vec<_>>>()?;
        let now = now_millis();
        let transaction = self.connection.transaction()?;
        let mut added = 0;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO forge_chats
                    (id, title, created_at, updated_at, message_count, user_message_count, messages)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO NOTHING",
            )?;
            for chat in &prepared {
                added += statement.execute(params![
                    chat.id,
                    chat.title,
                    chat.created_at,
                    now,
                    chat.message_count,
                    chat.user_message_count,
                    chat.messages
                ])?;
            }
        }
        transaction.commit()?;
        Ok(added)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_database;
    use serde_json::json;

    /// 2026-03-02T09:00:00Z in milliseconds, the time the first test chat starts.
    const MORNING: i64 = 1_772_442_000_000;
    const ONE_HOUR: i64 = 3_600_000;

    fn chat(id: &str, title: &str, created_at: i64) -> ForgeChatInput {
        ForgeChatInput {
            id: id.into(),
            title: title.into(),
            created_at,
            messages: json!([
                { "role": "user", "content": "Which endpoints accept a user id?" },
                { "role": "assistant", "content": "GET /api/users/{id} and PUT /api/users/{id}." },
                { "role": "user", "content": "Replay the PUT as another user." }
            ]),
        }
    }

    fn listed_ids(database: &Database) -> Vec<String> {
        database
            .list_forge_chats()
            .unwrap()
            .into_iter()
            .map(|chat| chat.id)
            .collect()
    }

    mod save_forge_chat {
        use super::*;

        #[test]
        fn stores_the_transcript_for_forge_chat() {
            let (_dir, database) = temp_database();
            let input = chat("idor-review", "IDOR review", MORNING);
            database.save_forge_chat(&input).unwrap();

            let stored = database
                .forge_chat("idor-review")
                .unwrap()
                .expect("saved chat");

            assert_eq!(stored.messages, input.messages);
        }

        #[test]
        fn counts_all_messages_and_user_messages() {
            let (_dir, database) = temp_database();

            let summary = database
                .save_forge_chat(&chat("idor-review", "IDOR review", MORNING))
                .unwrap();

            assert_eq!((summary.message_count, summary.user_message_count), (3, 2));
        }

        #[test]
        fn names_an_untitled_chat_new_chat() {
            let (_dir, database) = temp_database();

            let summary = database
                .save_forge_chat(&chat("idor-review", "   ", MORNING))
                .unwrap();

            assert_eq!(summary.title, "New chat");
        }

        #[test]
        fn keeps_the_original_creation_time_when_saved_again() {
            let (_dir, database) = temp_database();
            database
                .save_forge_chat(&chat("idor-review", "IDOR review", MORNING))
                .unwrap();

            let summary = database
                .save_forge_chat(&chat("idor-review", "IDOR review", MORNING + ONE_HOUR))
                .unwrap();

            assert_eq!(summary.created_at, MORNING);
        }

        #[test]
        fn rejects_invalid_chats() {
            let mut not_an_array = chat("idor-review", "IDOR review", MORNING);
            not_an_array.messages = json!({ "role": "user" });
            let mut not_objects = chat("idor-review", "IDOR review", MORNING);
            not_objects.messages = json!(["Which endpoints accept a user id?"]);
            let cases = [
                ("blank id", chat("  ", "IDOR review", MORNING)),
                (
                    "control character in id",
                    chat("idor\nreview", "IDOR review", MORNING),
                ),
                (
                    "id over 128 characters",
                    chat(&"c".repeat(129), "IDOR review", MORNING),
                ),
                (
                    "title over 256 characters",
                    chat("idor-review", &"t".repeat(257), MORNING),
                ),
                ("messages not an array", not_an_array),
                ("message not an object", not_objects),
            ];
            let (_dir, database) = temp_database();

            for (name, input) in cases {
                assert!(database.save_forge_chat(&input).is_err(), "{name}");
            }
        }
    }

    mod list_forge_chats {
        use super::*;

        #[test]
        fn lists_the_newest_chat_first() {
            let (_dir, database) = temp_database();
            database
                .save_forge_chat(&chat("morning", "Morning review", MORNING))
                .unwrap();
            database
                .save_forge_chat(&chat(
                    "afternoon",
                    "Afternoon review",
                    MORNING + 4 * ONE_HOUR,
                ))
                .unwrap();

            assert_eq!(listed_ids(&database), ["afternoon", "morning"]);
        }
    }

    mod forge_chat {
        use super::*;

        #[test]
        fn returns_none_for_an_unknown_chat() {
            let (_dir, database) = temp_database();

            assert!(database.forge_chat("unknown").unwrap().is_none());
        }

        #[test]
        fn fails_when_the_stored_transcript_is_corrupt() {
            let (_dir, database) = temp_database();
            database
                .save_forge_chat(&chat("idor-review", "IDOR review", MORNING))
                .unwrap();
            database
                .connection
                .execute("UPDATE forge_chats SET messages = '[{\"role\":'", [])
                .unwrap();

            assert!(database.forge_chat("idor-review").is_err());
        }
    }

    mod delete_forge_chat {
        use super::*;

        #[test]
        fn reports_whether_a_chat_was_deleted() {
            let (_dir, database) = temp_database();
            database
                .save_forge_chat(&chat("idor-review", "IDOR review", MORNING))
                .unwrap();

            assert!(database.delete_forge_chat("idor-review").unwrap());
            assert!(!database.delete_forge_chat("idor-review").unwrap());
        }
    }

    mod import_forge_chats {
        use super::*;

        #[test]
        fn adds_only_chats_that_are_not_saved_yet() {
            let (_dir, mut database) = temp_database();
            database
                .save_forge_chat(&chat("idor-review", "IDOR review", MORNING))
                .unwrap();

            let added = database
                .import_forge_chats(&[
                    chat("idor-review", "Imported copy", MORNING),
                    chat("xss-review", "XSS review", MORNING),
                ])
                .unwrap();

            assert_eq!(added, 1);
            let kept = database.forge_chat("idor-review").unwrap().unwrap();
            assert_eq!(kept.title, "IDOR review");
        }

        #[test]
        fn imports_nothing_when_any_chat_is_invalid() {
            let (_dir, mut database) = temp_database();

            let result = database.import_forge_chats(&[
                chat("xss-review", "XSS review", MORNING),
                chat("", "Broken export", MORNING),
            ]);

            assert!(result.is_err());
            assert!(listed_ids(&database).is_empty());
        }
    }
}
