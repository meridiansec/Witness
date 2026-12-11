use std::collections::HashMap;

use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};

use super::Database;
use crate::error::Result;

const ROW_COLUMNS: &str = "id, sequence, position, payload_index, payload, payloads, \
     modified_ranges, status, length, duration_ms, error";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuzzResultRange {
    pub from: i64,
    pub to: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FuzzResultRow {
    pub id: String,
    pub sequence: i64,
    #[serde(default)]
    pub position: Option<i64>,
    #[serde(default)]
    pub payload_index: Option<i64>,
    #[serde(default)]
    pub payload: String,
    #[serde(default)]
    pub payloads: Vec<String>,
    #[serde(default)]
    pub modified_ranges: Vec<FuzzResultRange>,
    #[serde(default)]
    pub status: Option<i64>,
    #[serde(default)]
    pub length: i64,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Deserialize)]
pub struct FuzzResultInput {
    pub row: FuzzResultRow,
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FuzzResultBodies {
    pub id: String,
    #[serde(with = "crate::http::base64_bytes")]
    pub request: Vec<u8>,
    #[serde(with = "crate::http::base64_bytes")]
    pub response: Vec<u8>,
}

fn json_column<T: serde::de::DeserializeOwned + Default>(row: &Row<'_>, index: usize) -> T {
    row.get::<_, String>(index)
        .ok()
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default()
}

fn map_row(row: &Row<'_>) -> rusqlite::Result<FuzzResultRow> {
    Ok(FuzzResultRow {
        id: row.get(0)?,
        sequence: row.get(1)?,
        position: row.get(2)?,
        payload_index: row.get(3)?,
        payload: row.get(4)?,
        payloads: json_column(row, 5),
        modified_ranges: json_column(row, 6),
        status: row.get(7)?,
        length: row.get(8)?,
        duration_ms: row.get(9)?,
        error: row.get(10)?,
    })
}

fn ids_json(ids: &[String]) -> Result<String> {
    Ok(serde_json::to_string(ids)?)
}

impl Database {
    pub fn append_fuzz_results(
        &mut self,
        scan_id: &str,
        results: &[FuzzResultInput],
    ) -> Result<usize> {
        if results.is_empty() {
            return Ok(0);
        }
        let transaction = self.connection.transaction()?;
        {
            let mut statement = transaction.prepare(
                "INSERT OR REPLACE INTO fuzz_results
                 (scan_id, id, sequence, position, payload_index, payload, payloads,
                  modified_ranges, status, length, duration_ms, error, request, response)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            for result in results {
                let row = &result.row;
                statement.execute(params![
                    scan_id,
                    row.id,
                    row.sequence,
                    row.position,
                    row.payload_index,
                    row.payload,
                    serde_json::to_string(&row.payloads)?,
                    serde_json::to_string(&row.modified_ranges)?,
                    row.status,
                    row.length,
                    row.duration_ms,
                    row.error,
                    result.request,
                    result.response,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(results.len())
    }

    pub fn list_fuzz_results(&self, scan_id: &str) -> Result<Vec<FuzzResultRow>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {ROW_COLUMNS} FROM fuzz_results WHERE scan_id=?1 ORDER BY sequence, id"
        ))?;
        let rows = statement.query_map([scan_id], map_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn count_fuzz_results(&self, scan_ids: &[String]) -> Result<HashMap<String, i64>> {
        if scan_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT scan_id, COUNT(*) FROM fuzz_results
             WHERE scan_id IN (SELECT value FROM json_each(?1))
             GROUP BY scan_id",
        )?;
        let rows = statement.query_map([ids_json(scan_ids)?], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.collect::<std::result::Result<HashMap<_, _>, _>>()
            .map_err(Into::into)
    }

    pub fn fuzz_result_bodies(
        &self,
        scan_id: &str,
        ids: &[String],
    ) -> Result<Vec<FuzzResultBodies>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT id, request, response FROM fuzz_results
             WHERE scan_id=?1 AND id IN (SELECT value FROM json_each(?2))
             ORDER BY sequence, id",
        )?;
        let rows = statement.query_map(params![scan_id, ids_json(ids)?], |row| {
            Ok(FuzzResultBodies {
                id: row.get(0)?,
                request: row.get(1)?,
                response: row.get(2)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn delete_fuzz_results(&self, scan_id: &str, ids: &[String]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        Ok(self.connection.execute(
            "DELETE FROM fuzz_results WHERE scan_id=?1 AND id IN (SELECT value FROM json_each(?2))",
            params![scan_id, ids_json(ids)?],
        )?)
    }

    pub fn delete_fuzz_scans(&mut self, scan_ids: &[String]) -> Result<usize> {
        if scan_ids.is_empty() {
            return Ok(0);
        }
        let ids = ids_json(scan_ids)?;
        let transaction = self.connection.transaction()?;
        let removed = transaction.execute(
            "DELETE FROM fuzz_results WHERE scan_id IN (SELECT value FROM json_each(?1))",
            [&ids],
        )?;
        transaction.execute(
            "DELETE FROM fuzz_scans WHERE id IN (SELECT value FROM json_each(?1))",
            [&ids],
        )?;
        transaction.commit()?;
        Ok(removed)
    }

    pub fn retain_fuzz_scans(&mut self, keep: &[String]) -> Result<usize> {
        let ids = ids_json(keep)?;
        let transaction = self.connection.transaction()?;
        let mut removed = transaction.execute(
            "DELETE FROM fuzz_results WHERE scan_id NOT IN (SELECT value FROM json_each(?1))",
            [&ids],
        )?;
        removed += transaction.execute(
            "DELETE FROM fuzz_scans WHERE id NOT IN (SELECT value FROM json_each(?1))",
            [&ids],
        )?;
        transaction.commit()?;
        Ok(removed)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_database;

    const LOGIN_REQUEST: &str =
        "POST /login HTTP/1.1\r\nHost: example.com\r\n\r\nuser=admin&password=letmein";
    const LOGIN_FAILED: &str = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n";

    fn row(id: &str, sequence: i64, payload: &str) -> FuzzResultRow {
        let password_at = LOGIN_REQUEST.find("letmein").unwrap() as i64;
        FuzzResultRow {
            id: id.into(),
            sequence,
            position: Some(0),
            payload_index: Some(sequence),
            payload: payload.into(),
            payloads: vec![payload.into()],
            modified_ranges: vec![FuzzResultRange {
                from: password_at,
                to: password_at + payload.len() as i64,
            }],
            status: Some(401),
            length: LOGIN_FAILED.len() as i64,
            duration_ms: 85,
            error: String::new(),
        }
    }

    fn result(id: &str, sequence: i64, payload: &str) -> FuzzResultInput {
        FuzzResultInput {
            row: row(id, sequence, payload),
            request: LOGIN_REQUEST.replace("letmein", payload).into_bytes(),
            response: LOGIN_FAILED.as_bytes().to_vec(),
        }
    }

    fn ids(rows: &[FuzzResultRow]) -> Vec<&str> {
        rows.iter().map(|row| row.id.as_str()).collect()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn listed_rows_match_the_appended_rows() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results("scan-1", &[result("r1", 1, "letmein")])
            .unwrap();

        let rows = database.list_fuzz_results("scan-1").unwrap();

        assert_eq!(rows, [row("r1", 1, "letmein")]);
    }

    #[test]
    fn lists_rows_in_sequence_order() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results(
                "scan-1",
                &[
                    result("r3", 3, "qwerty"),
                    result("r1", 1, "letmein"),
                    result("r2", 2, "123456"),
                ],
            )
            .unwrap();

        let rows = database.list_fuzz_results("scan-1").unwrap();

        assert_eq!(ids(&rows), ["r1", "r2", "r3"]);
    }

    #[test]
    fn appending_an_existing_id_replaces_the_result() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results("scan-1", &[result("r1", 1, "letmein")])
            .unwrap();

        database
            .append_fuzz_results("scan-1", &[result("r1", 1, "password")])
            .unwrap();

        let rows = database.list_fuzz_results("scan-1").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].payload, "password");
    }

    #[test]
    fn keeps_results_of_different_scans_apart() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results("scan-1", &[result("r1", 1, "letmein")])
            .unwrap();
        database
            .append_fuzz_results("scan-2", &[result("r1", 1, "password")])
            .unwrap();

        let rows = database.list_fuzz_results("scan-2").unwrap();

        assert_eq!(rows[0].payload, "password");
    }

    #[test]
    fn reads_corrupt_payload_lists_as_empty() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results("scan-1", &[result("r1", 1, "letmein")])
            .unwrap();
        database
            .connection
            .execute(
                "UPDATE fuzz_results SET payloads = '[\"letm', modified_ranges = 'null'",
                [],
            )
            .unwrap();

        let rows = database.list_fuzz_results("scan-1").unwrap();

        assert!(rows[0].payloads.is_empty() && rows[0].modified_ranges.is_empty());
    }

    #[test]
    fn bodies_are_returned_only_for_the_requested_results() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results(
                "scan-1",
                &[result("r1", 1, "letmein"), result("r2", 2, "123456")],
            )
            .unwrap();

        let bodies = database
            .fuzz_result_bodies("scan-1", &strings(&["r2"]))
            .unwrap();

        assert_eq!(bodies.len(), 1);
        assert_eq!(
            bodies[0].request,
            LOGIN_REQUEST.replace("letmein", "123456").into_bytes()
        );
    }

    #[test]
    fn counts_results_per_scan_and_omits_scans_without_results() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results(
                "scan-1",
                &[result("r1", 1, "letmein"), result("r2", 2, "123456")],
            )
            .unwrap();

        let counts = database
            .count_fuzz_results(&strings(&["scan-1", "scan-2"]))
            .unwrap();

        assert_eq!(counts, HashMap::from([("scan-1".to_string(), 2)]));
    }

    #[test]
    fn deleting_results_removes_only_the_given_ids_of_that_scan() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results(
                "scan-1",
                &[result("r1", 1, "letmein"), result("r2", 2, "123456")],
            )
            .unwrap();
        database
            .append_fuzz_results("scan-2", &[result("r1", 1, "letmein")])
            .unwrap();

        let removed = database
            .delete_fuzz_results("scan-1", &strings(&["r1"]))
            .unwrap();

        assert_eq!(removed, 1);
        assert_eq!(ids(&database.list_fuzz_results("scan-1").unwrap()), ["r2"]);
        assert_eq!(ids(&database.list_fuzz_results("scan-2").unwrap()), ["r1"]);
    }

    #[test]
    fn deleting_a_scan_removes_its_record_and_results() {
        let (_dir, mut database) = temp_database();
        database
            .create_fuzz_scan("scan-1", 1, "Password spray", "2026-03-02T09:00:00+00:00")
            .unwrap();
        database
            .append_fuzz_results("scan-1", &[result("r1", 1, "letmein")])
            .unwrap();

        database.delete_fuzz_scans(&strings(&["scan-1"])).unwrap();

        assert!(database.list_fuzz_results("scan-1").unwrap().is_empty());
        assert!(database
            .complete_fuzz_scan("scan-1", "2026-03-02T09:05:00+00:00")
            .is_err());
    }

    #[test]
    fn retaining_scans_removes_the_results_of_every_other_scan() {
        let (_dir, mut database) = temp_database();
        database
            .append_fuzz_results("kept", &[result("r1", 1, "letmein")])
            .unwrap();
        database
            .append_fuzz_results("closed-tab", &[result("r1", 1, "letmein")])
            .unwrap();

        database.retain_fuzz_scans(&strings(&["kept"])).unwrap();

        assert_eq!(
            database
                .count_fuzz_results(&strings(&["kept", "closed-tab"]))
                .unwrap(),
            HashMap::from([("kept".to_string(), 1)])
        );
    }

    #[test]
    fn input_from_the_interface_carries_bodies_as_base64() {
        let json = serde_json::json!({
            "row": { "id": "r1", "sequence": 1 },
            "request": "R0VUIC8gSFRUUC8xLjENCg0K",
            "response": ""
        });

        let input: FuzzResultInput = serde_json::from_value(json).unwrap();

        assert_eq!(input.request, b"GET / HTTP/1.1\r\n\r\n");
    }
}
