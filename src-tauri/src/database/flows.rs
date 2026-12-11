use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

use super::Database;
use crate::error::{Result, WitnessError};

pub const MAX_FLOW_DOC_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_RUN_DOC_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub step_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowRecord {
    #[serde(flatten)]
    pub summary: FlowSummary,
    pub doc: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowRunSummary {
    pub id: String,
    pub flow_id: String,
    pub started_at: String,
    pub finished_at: String,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowRunRecord {
    #[serde(flatten)]
    pub summary: FlowRunSummary,
    pub doc: Value,
}

#[derive(Debug, Clone)]
pub struct NewFlowRun<'a> {
    pub id: &'a str,
    pub flow_id: &'a str,
    pub started_at: &'a str,
    pub finished_at: &'a str,
    pub status: &'a str,
    pub summary: &'a str,
    pub doc: &'a Value,
}

fn invalid(message: impl Into<String>) -> WitnessError {
    WitnessError::Other(anyhow::anyhow!(message.into()))
}

fn parse_doc(text: &str) -> Result<Value> {
    serde_json::from_str(text)
        .map_err(|error| invalid(format!("stored document is corrupt: {error}")))
}

fn summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FlowSummary> {
    Ok(FlowSummary {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        step_count: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn run_summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FlowRunSummary> {
    Ok(FlowRunSummary {
        id: row.get(0)?,
        flow_id: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        status: row.get(4)?,
        summary: row.get(5)?,
    })
}

const FLOW_COLUMNS: &str = "id, name, description, step_count, created_at, updated_at";
const RUN_COLUMNS: &str = "id, flow_id, started_at, finished_at, status, summary";

impl Database {
    pub fn flows_list(&self) -> Result<Vec<FlowSummary>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {FLOW_COLUMNS} FROM flows ORDER BY created_at ASC, id ASC"
        ))?;
        let rows = statement.query_map([], summary_from_row)?;
        let mut flows = Vec::new();
        for row in rows {
            flows.push(row?);
        }
        Ok(flows)
    }

    pub fn flows_get(&self, id: &str) -> Result<Option<FlowRecord>> {
        let row = self
            .connection
            .query_row(
                &format!("SELECT {FLOW_COLUMNS}, doc FROM flows WHERE id = ?1"),
                [id],
                |row| Ok((summary_from_row(row)?, row.get::<_, String>(6)?)),
            )
            .optional()?;
        match row {
            Some((summary, doc)) => Ok(Some(FlowRecord {
                summary,
                doc: parse_doc(&doc)?,
            })),
            None => Ok(None),
        }
    }

    pub fn flows_save(
        &mut self,
        id: &str,
        name: &str,
        description: &str,
        step_count: i64,
        doc: &Value,
    ) -> Result<FlowSummary> {
        let text = serde_json::to_string(doc)?;
        let now = chrono::Utc::now().to_rfc3339();
        self.connection.execute(
            "INSERT INTO flows (id, name, description, step_count, doc, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6) \
             ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, description = excluded.description, \
                 step_count = excluded.step_count, doc = excluded.doc, \
                 updated_at = excluded.updated_at",
            params![id, name, description, step_count, text, now],
        )?;
        let summary = self.connection.query_row(
            &format!("SELECT {FLOW_COLUMNS} FROM flows WHERE id = ?1"),
            [id],
            summary_from_row,
        )?;
        Ok(summary)
    }

    pub fn flows_delete(&mut self, id: &str) -> Result<bool> {
        let removed = self
            .connection
            .execute("DELETE FROM flows WHERE id = ?1", [id])?;
        Ok(removed > 0)
    }

    pub fn flow_runs_list(&self, flow_id: &str, limit: u32) -> Result<Vec<FlowRunSummary>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM flow_runs WHERE flow_id = ?1 \
             ORDER BY started_at DESC, rowid DESC LIMIT ?2"
        ))?;
        let rows = statement.query_map(params![flow_id, limit], run_summary_from_row)?;
        let mut runs = Vec::new();
        for row in rows {
            runs.push(row?);
        }
        Ok(runs)
    }

    pub fn flow_run_get(&self, id: &str) -> Result<Option<FlowRunRecord>> {
        let row = self
            .connection
            .query_row(
                &format!("SELECT {RUN_COLUMNS}, doc FROM flow_runs WHERE id = ?1"),
                [id],
                |row| Ok((run_summary_from_row(row)?, row.get::<_, String>(6)?)),
            )
            .optional()?;
        match row {
            Some((summary, doc)) => Ok(Some(FlowRunRecord {
                summary,
                doc: parse_doc(&doc)?,
            })),
            None => Ok(None),
        }
    }

    pub fn flow_run_save(&mut self, run: &NewFlowRun<'_>, keep: u32) -> Result<FlowRunSummary> {
        let text = serde_json::to_string(run.doc)?;
        let transaction = self.connection.transaction()?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM flows WHERE id = ?1)",
            [run.flow_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(invalid("flow was not found"));
        }
        transaction.execute(
            "INSERT INTO flow_runs (id, flow_id, started_at, finished_at, status, summary, doc) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT(id) DO UPDATE SET \
                 started_at = excluded.started_at, finished_at = excluded.finished_at, \
                 status = excluded.status, summary = excluded.summary, doc = excluded.doc",
            params![
                run.id,
                run.flow_id,
                run.started_at,
                run.finished_at,
                run.status,
                run.summary,
                text
            ],
        )?;
        transaction.execute(
            "DELETE FROM flow_runs WHERE flow_id = ?1 AND id NOT IN ( \
                 SELECT id FROM flow_runs WHERE flow_id = ?1 \
                 ORDER BY started_at DESC, rowid DESC LIMIT ?2)",
            params![run.flow_id, keep],
        )?;
        let summary = transaction.query_row(
            &format!("SELECT {RUN_COLUMNS} FROM flow_runs WHERE id = ?1"),
            [run.id],
            run_summary_from_row,
        );
        let summary = summary.optional()?;
        transaction.commit()?;
        summary
            .ok_or_else(|| invalid("run was trimmed immediately; increase the retained run count"))
    }

    pub fn flow_runs_delete(&mut self, flow_id: &str, run_id: Option<&str>) -> Result<usize> {
        let removed = match run_id {
            Some(run_id) => self.connection.execute(
                "DELETE FROM flow_runs WHERE flow_id = ?1 AND id = ?2",
                params![flow_id, run_id],
            )?,
            None => self
                .connection
                .execute("DELETE FROM flow_runs WHERE flow_id = ?1", [flow_id])?,
        };
        Ok(removed)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::test_fixtures::captured_at;
    use crate::test_support::temp_database;
    use serde_json::json;

    fn login_flow() -> Value {
        json!({
            "steps": [
                { "name": "Fetch login page", "request": "GET /login HTTP/1.1\r\nHost: example.com\r\n\r\n" },
                { "name": "Submit credentials", "request": "POST /login HTTP/1.1\r\nHost: example.com\r\n\r\n" }
            ]
        })
    }

    fn save_login_flow(database: &mut Database, id: &str) -> FlowSummary {
        database
            .flows_save(id, "Login", "Signs in as a test user", 2, &login_flow())
            .expect("save flow")
    }

    fn save_run(
        database: &mut Database,
        flow_id: &str,
        run_id: &str,
        minute: u32,
        keep: u32,
    ) -> Result<FlowRunSummary> {
        let started_at = captured_at(minute);
        let doc = json!({ "steps": [{ "status": 200 }, { "status": 302 }] });
        database.flow_run_save(
            &NewFlowRun {
                id: run_id,
                flow_id,
                started_at: &started_at,
                finished_at: &started_at,
                status: "passed",
                summary: "2 of 2 steps passed",
                doc: &doc,
            },
            keep,
        )
    }

    fn run_ids(database: &Database, flow_id: &str) -> Vec<String> {
        database
            .flow_runs_list(flow_id, 100)
            .unwrap()
            .into_iter()
            .map(|run| run.id)
            .collect()
    }

    mod flows_save {
        use super::*;

        #[test]
        fn stores_the_document_for_flows_get() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");

            let flow = database.flows_get("login").unwrap().expect("saved flow");

            assert_eq!(flow.doc, login_flow());
        }

        #[test]
        fn replaces_a_flow_saved_with_the_same_id() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");

            database
                .flows_save("login", "Login with MFA", "", 3, &json!({ "steps": [] }))
                .unwrap();

            let names: Vec<String> = database
                .flows_list()
                .unwrap()
                .into_iter()
                .map(|flow| flow.name)
                .collect();
            assert_eq!(names, ["Login with MFA"]);
        }

        #[test]
        fn keeps_the_creation_time_when_replacing_a_flow() {
            let (_dir, mut database) = temp_database();
            let first = save_login_flow(&mut database, "login");

            let second = save_login_flow(&mut database, "login");

            assert_eq!(second.created_at, first.created_at);
        }

        #[test]
        fn rejects_a_blank_name() {
            let (_dir, mut database) = temp_database();

            let result = database.flows_save("login", "   ", "", 0, &json!({}));

            assert!(result.is_err());
        }
    }

    mod flows_get {
        use super::*;

        #[test]
        fn returns_none_for_an_unknown_flow() {
            let (_dir, database) = temp_database();

            assert!(database.flows_get("unknown").unwrap().is_none());
        }

        #[test]
        fn fails_when_the_stored_document_is_corrupt() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            database
                .connection
                .execute(
                    "UPDATE flows SET doc = '{\"steps\": [' WHERE id = 'login'",
                    [],
                )
                .unwrap();

            assert!(database.flows_get("login").is_err());
        }
    }

    mod flows_delete {
        use super::*;

        #[test]
        fn removes_the_runs_of_the_flow() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            save_run(&mut database, "login", "run-1", 0, 10).unwrap();

            assert!(database.flows_delete("login").unwrap());

            assert!(database.flow_run_get("run-1").unwrap().is_none());
        }
    }

    mod flow_run_save {
        use super::*;

        #[test]
        fn stores_the_run_document_for_flow_run_get() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            save_run(&mut database, "login", "run-1", 0, 10).unwrap();

            let run = database.flow_run_get("run-1").unwrap().expect("saved run");

            assert_eq!(run.doc["steps"][1]["status"], 302);
        }

        #[test]
        fn requires_an_existing_flow() {
            let (_dir, mut database) = temp_database();

            assert!(save_run(&mut database, "unknown", "run-1", 0, 10).is_err());
        }

        #[test]
        fn keeps_only_the_most_recent_runs() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            for (minute, run_id) in ["run-1", "run-2", "run-3"].into_iter().enumerate() {
                save_run(&mut database, "login", run_id, minute as u32, 2).unwrap();
            }

            assert_eq!(run_ids(&database, "login"), ["run-3", "run-2"]);
        }

        #[test]
        fn fails_when_the_run_is_older_than_every_retained_run() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            save_run(&mut database, "login", "recent", 10, 1).unwrap();

            let result = save_run(&mut database, "login", "older", 5, 1);

            assert!(result.is_err());
            assert_eq!(run_ids(&database, "login"), ["recent"]);
        }
    }

    mod flow_runs_list {
        use super::*;

        #[test]
        fn lists_the_newest_runs_first_up_to_the_limit() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            for (minute, run_id) in ["run-1", "run-2", "run-3"].into_iter().enumerate() {
                save_run(&mut database, "login", run_id, minute as u32, 10).unwrap();
            }

            let runs = database.flow_runs_list("login", 2).unwrap();

            let ids: Vec<&str> = runs.iter().map(|run| run.id.as_str()).collect();
            assert_eq!(ids, ["run-3", "run-2"]);
        }
    }

    mod flow_runs_delete {
        use super::*;

        #[test]
        fn without_a_run_id_removes_every_run_but_keeps_the_flow() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            save_run(&mut database, "login", "run-1", 0, 10).unwrap();
            save_run(&mut database, "login", "run-2", 1, 10).unwrap();

            let removed = database.flow_runs_delete("login", None).unwrap();

            assert_eq!(removed, 2);
            assert!(database.flows_get("login").unwrap().is_some());
        }

        #[test]
        fn leaves_a_run_that_belongs_to_another_flow() {
            let (_dir, mut database) = temp_database();
            save_login_flow(&mut database, "login");
            save_login_flow(&mut database, "checkout");
            save_run(&mut database, "checkout", "checkout-run", 0, 10).unwrap();

            let removed = database
                .flow_runs_delete("login", Some("checkout-run"))
                .unwrap();

            assert_eq!(removed, 0);
        }
    }
}
