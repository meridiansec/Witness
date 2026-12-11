use std::{collections::BTreeMap, path::PathBuf, sync::OnceLock};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{escape_like, Database};
use crate::error::{Result, WitnessError};

const ELIGIBLE_MIME_FRAGMENTS: &[&str] = &["javascript", "ecmascript", "html", "json"];
const ELIGIBLE_PATH_SUFFIXES: &[&str] = &[
    ".js", ".mjs", ".cjs", ".jsx", ".map", ".json", ".html", ".htm",
];

const SCOPE_SQL: &str = "(?1 IS NULL OR q.host IN (SELECT value FROM json_each(?1)))";
const FROM_SQL: &str = "FROM requests q \
     JOIN responses p ON p.request_id = q.id \
     LEFT JOIN jscout_scans s ON s.request_id = q.id";

pub const MAX_IDS_PER_CALL: usize = 500;

fn eligible_sql() -> &'static str {
    static SQL: OnceLock<String> = OnceLock::new();
    SQL.get_or_init(|| {
        let mime = ELIGIBLE_MIME_FRAGMENTS
            .iter()
            .map(|fragment| format!("lower(p.mime_type) LIKE '%{fragment}%'"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let path = ELIGIBLE_PATH_SUFFIXES
            .iter()
            .map(|suffix| {
                format!("lower(substr(q.path, 1, instr(q.path || '?', '?') - 1)) LIKE '%{suffix}'")
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        format!("(p.status BETWEEN 200 AND 299 AND p.size > 0 AND (({mime}) OR ({path})))")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanOutcome {
    Scanned,
    Skipped,
    Error,
}

impl ScanOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scanned => "scanned",
            Self::Skipped => "skipped",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JscoutCandidate {
    pub rowid: i64,
    pub id: String,
    pub host: String,
}

#[derive(Debug, Clone)]
pub struct JscoutExchangeMeta {
    pub path: String,
    pub mime_type: String,
    pub headers: Vec<u8>,
    pub body_path: PathBuf,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFinding {
    pub kind: String,
    pub label: String,
    pub value: String,
    pub context: String,
    pub line: u32,
    pub severity: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JscoutCounts {
    pub eligible: u64,
    pub unscanned: u64,
    pub scanned: u64,
    pub skipped: u64,
    pub errors: u64,
    pub findings: u64,
    pub by_kind: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JscoutFindingFilter {
    pub kind: Option<String>,
    pub search: Option<String>,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JscoutExchangeFilter {
    pub state: Option<String>,
    pub search: Option<String>,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JscoutFindingRecord {
    pub id: i64,
    pub request_id: String,
    pub kind: String,
    pub label: String,
    pub value: String,
    pub context: String,
    pub line: u32,
    pub severity: String,
    pub found_at: String,
    pub method: String,
    pub host: String,
    pub url: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JscoutFindingsPage {
    pub total: u64,
    pub items: Vec<JscoutFindingRecord>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JscoutExchangeRecord {
    pub id: String,
    pub method: String,
    pub host: String,
    pub url: String,
    pub path: String,
    pub status: u16,
    pub mime_type: String,
    pub size: u64,
    pub timestamp: String,
    pub state: String,
    pub note: String,
    pub scanned_at: Option<String>,
    pub finding_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JscoutExchangesPage {
    pub total: u64,
    pub items: Vec<JscoutExchangeRecord>,
}

fn hosts_json(hosts: Option<&[String]>) -> Result<Option<String>> {
    hosts
        .map(|hosts| {
            serde_json::to_string(hosts)
                .map_err(|error| WitnessError::Other(anyhow::anyhow!(error.to_string())))
        })
        .transpose()
}

fn ids_json(ids: &[String]) -> Result<String> {
    serde_json::to_string(ids)
        .map_err(|error| WitnessError::Other(anyhow::anyhow!(error.to_string())))
}

fn like_pattern(search: Option<&str>) -> Option<String> {
    search
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| format!("%{}%", escape_like(value)))
}

fn page_limit(requested: u32) -> i64 {
    match requested {
        0 => 100,
        value => i64::from(value.min(500)),
    }
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

impl Database {
    pub fn jscout_distinct_hosts(&self) -> Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT DISTINCT host FROM requests")?;
        let hosts = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(hosts)
    }

    pub fn jscout_candidates(
        &self,
        hosts: Option<&[String]>,
        after_rowid: i64,
        limit: u32,
    ) -> Result<Vec<JscoutCandidate>> {
        let scope = hosts_json(hosts)?;
        let sql = format!(
            "SELECT q.rowid, q.id, q.host {FROM_SQL} \
             WHERE s.request_id IS NULL AND q.rowid > ?2 AND {SCOPE_SQL} AND {eligible} \
             ORDER BY q.rowid ASC LIMIT ?3",
            eligible = eligible_sql()
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![scope, after_rowid, i64::from(limit.max(1))],
                |row| {
                    Ok(JscoutCandidate {
                        rowid: row.get(0)?,
                        id: row.get(1)?,
                        host: row.get(2)?,
                    })
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn jscout_candidates_by_ids(
        &self,
        ids: &[String],
        hosts: Option<&[String]>,
        only_unscanned: bool,
    ) -> Result<Vec<JscoutCandidate>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if ids.len() > MAX_IDS_PER_CALL {
            return Err(WitnessError::Other(anyhow::anyhow!(
                "too many request ids in one call (limit {MAX_IDS_PER_CALL})"
            )));
        }
        let scope = hosts_json(hosts)?;
        let sql = format!(
            "SELECT q.rowid, q.id, q.host {FROM_SQL} \
             WHERE q.id IN (SELECT value FROM json_each(?2)) \
               AND (?3 = 0 OR s.request_id IS NULL) \
               AND {SCOPE_SQL} AND {eligible} \
             ORDER BY q.rowid ASC",
            eligible = eligible_sql()
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![scope, ids_json(ids)?, i64::from(only_unscanned)],
                |row| {
                    Ok(JscoutCandidate {
                        rowid: row.get(0)?,
                        id: row.get(1)?,
                        host: row.get(2)?,
                    })
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn jscout_counts(&self, hosts: Option<&[String]>) -> Result<JscoutCounts> {
        let scope = hosts_json(hosts)?;
        let sql = format!(
            "SELECT COUNT(*), \
                    COALESCE(SUM(CASE WHEN s.request_id IS NULL THEN 1 ELSE 0 END), 0), \
                    COALESCE(SUM(CASE WHEN s.outcome = 'scanned' THEN 1 ELSE 0 END), 0), \
                    COALESCE(SUM(CASE WHEN s.outcome = 'skipped' THEN 1 ELSE 0 END), 0), \
                    COALESCE(SUM(CASE WHEN s.outcome = 'error' THEN 1 ELSE 0 END), 0) \
             {FROM_SQL} WHERE {SCOPE_SQL} AND {eligible}",
            eligible = eligible_sql()
        );
        let mut counts = self.connection.query_row(&sql, params![scope], |row| {
            Ok(JscoutCounts {
                eligible: count(row.get(0)?),
                unscanned: count(row.get(1)?),
                scanned: count(row.get(2)?),
                skipped: count(row.get(3)?),
                errors: count(row.get(4)?),
                ..JscoutCounts::default()
            })
        })?;

        let mut statement = self.connection.prepare(&format!(
            "SELECT f.kind, COUNT(*) FROM jscout_findings f \
             JOIN requests q ON q.id = f.request_id \
             WHERE {SCOPE_SQL} GROUP BY f.kind"
        ))?;
        let kinds = statement
            .query_map(params![scope], |row| {
                Ok((row.get::<_, String>(0)?, count(row.get(1)?)))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (kind, total) in kinds {
            counts.findings += total;
            counts.by_kind.insert(kind, total);
        }
        Ok(counts)
    }

    pub fn jscout_load_meta(&self, request_id: &str) -> Result<Option<JscoutExchangeMeta>> {
        Ok(self
            .connection
            .query_row(
                "SELECT q.path, p.mime_type, p.headers, p.body_path, p.size \
                 FROM requests q JOIN responses p ON p.request_id = q.id \
                 WHERE q.id = ?1",
                [request_id],
                |row| {
                    Ok(JscoutExchangeMeta {
                        path: row.get(0)?,
                        mime_type: row.get(1)?,
                        headers: row.get(2)?,
                        body_path: PathBuf::from(row.get::<_, String>(3)?),
                        size: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn jscout_record_scan(
        &mut self,
        request_id: &str,
        outcome: ScanOutcome,
        note: &str,
        targets: &str,
        findings: &[NewFinding],
    ) -> Result<bool> {
        let now = chrono::Utc::now().to_rfc3339();
        let transaction = self.connection.transaction()?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM requests WHERE id = ?1)",
            [request_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        transaction.execute(
            "DELETE FROM jscout_findings WHERE request_id = ?1",
            [request_id],
        )?;
        transaction.execute(
            "INSERT INTO jscout_scans (request_id, scanned_at, outcome, note, targets, finding_count) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(request_id) DO UPDATE SET \
                 scanned_at = excluded.scanned_at, outcome = excluded.outcome, \
                 note = excluded.note, targets = excluded.targets, \
                 finding_count = excluded.finding_count",
            params![
                request_id,
                now,
                outcome.as_str(),
                note,
                targets,
                i64::try_from(findings.len()).unwrap_or(i64::MAX),
            ],
        )?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO jscout_findings \
                 (request_id, kind, label, value, context, line, severity, found_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for finding in findings {
                insert.execute(params![
                    request_id,
                    finding.kind,
                    finding.label,
                    finding.value,
                    finding.context,
                    i64::from(finding.line),
                    finding.severity,
                    now,
                ])?;
            }
        }
        transaction.commit()?;
        Ok(true)
    }

    pub fn jscout_list_findings(
        &self,
        hosts: Option<&[String]>,
        filter: &JscoutFindingFilter,
    ) -> Result<JscoutFindingsPage> {
        let scope = hosts_json(hosts)?;
        let kind = filter
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let search = like_pattern(filter.search.as_deref());
        let where_clause = format!(
            r#"{SCOPE_SQL}
               AND (?2 IS NULL OR f.kind = ?2)
               AND (?3 IS NULL OR f.value LIKE ?3 ESCAPE '\'
                    OR f.label LIKE ?3 ESCAPE '\'
                    OR f.context LIKE ?3 ESCAPE '\'
                    OR q.url LIKE ?3 ESCAPE '\')"#
        );
        let total = self.connection.query_row(
            &format!(
                "SELECT COUNT(*) FROM jscout_findings f \
                 JOIN requests q ON q.id = f.request_id WHERE {where_clause}"
            ),
            params![scope, kind, search],
            |row| Ok(count(row.get(0)?)),
        )?;
        let mut statement = self.connection.prepare(&format!(
            "SELECT f.id, f.request_id, f.kind, f.label, f.value, f.context, f.line, \
                    f.severity, f.found_at, q.method, q.host, q.url, q.path \
             FROM jscout_findings f JOIN requests q ON q.id = f.request_id \
             WHERE {where_clause} \
             ORDER BY CASE f.severity WHEN 'high' THEN 3 WHEN 'medium' THEN 2 \
                                      WHEN 'low' THEN 1 ELSE 0 END DESC, f.id DESC \
             LIMIT ?4 OFFSET ?5"
        ))?;
        let items = statement
            .query_map(
                params![
                    scope,
                    kind,
                    search,
                    page_limit(filter.limit),
                    i64::from(filter.offset)
                ],
                |row| {
                    Ok(JscoutFindingRecord {
                        id: row.get(0)?,
                        request_id: row.get(1)?,
                        kind: row.get(2)?,
                        label: row.get(3)?,
                        value: row.get(4)?,
                        context: row.get(5)?,
                        line: u32::try_from(row.get::<_, i64>(6)?).unwrap_or(0),
                        severity: row.get(7)?,
                        found_at: row.get(8)?,
                        method: row.get(9)?,
                        host: row.get(10)?,
                        url: row.get(11)?,
                        path: row.get(12)?,
                    })
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(JscoutFindingsPage { total, items })
    }

    pub fn jscout_list_exchanges(
        &self,
        hosts: Option<&[String]>,
        filter: &JscoutExchangeFilter,
    ) -> Result<JscoutExchangesPage> {
        let scope = hosts_json(hosts)?;
        let state = filter
            .state
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(state) = &state {
            if !matches!(
                state.as_str(),
                "unscanned" | "scanned" | "skipped" | "error"
            ) {
                return Err(WitnessError::Other(anyhow::anyhow!(
                    "unknown scan state filter: {state}"
                )));
            }
        }
        let search = like_pattern(filter.search.as_deref());
        let where_clause = format!(
            r#"{SCOPE_SQL} AND {eligible}
               AND (?2 IS NULL
                    OR (?2 = 'unscanned' AND s.request_id IS NULL)
                    OR s.outcome = ?2)
               AND (?3 IS NULL OR q.url LIKE ?3 ESCAPE '\')"#,
            eligible = eligible_sql()
        );
        let total = self.connection.query_row(
            &format!("SELECT COUNT(*) {FROM_SQL} WHERE {where_clause}"),
            params![scope, state, search],
            |row| Ok(count(row.get(0)?)),
        )?;
        let mut statement = self.connection.prepare(&format!(
            "SELECT q.id, q.method, q.host, q.url, q.path, p.status, p.mime_type, p.size, \
                    q.timestamp, \
                    CASE WHEN s.request_id IS NULL THEN 'unscanned' ELSE s.outcome END, \
                    COALESCE(s.note, ''), s.scanned_at, COALESCE(s.finding_count, 0) \
             {FROM_SQL} WHERE {where_clause} \
             ORDER BY q.rowid DESC LIMIT ?4 OFFSET ?5"
        ))?;
        let items = statement
            .query_map(
                params![
                    scope,
                    state,
                    search,
                    page_limit(filter.limit),
                    i64::from(filter.offset)
                ],
                |row| {
                    Ok(JscoutExchangeRecord {
                        id: row.get(0)?,
                        method: row.get(1)?,
                        host: row.get(2)?,
                        url: row.get(3)?,
                        path: row.get(4)?,
                        status: u16::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
                        mime_type: row.get(6)?,
                        size: count(row.get(7)?),
                        timestamp: row.get(8)?,
                        state: row.get(9)?,
                        note: row.get(10)?,
                        scanned_at: row.get(11)?,
                        finding_count: count(row.get(12)?),
                    })
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(JscoutExchangesPage { total, items })
    }

    pub fn jscout_reset(&mut self, ids: Option<&[String]>) -> Result<usize> {
        if let Some(ids) = ids {
            if ids.len() > MAX_IDS_PER_CALL {
                return Err(WitnessError::Other(anyhow::anyhow!(
                    "too many request ids in one call (limit {MAX_IDS_PER_CALL})"
                )));
            }
        }
        let removed = match ids {
            None => self.connection.execute("DELETE FROM jscout_scans", [])?,
            Some(ids) => self.connection.execute(
                "DELETE FROM jscout_scans WHERE request_id IN (SELECT value FROM json_each(?1))",
                [ids_json(ids)?],
            )?,
        };
        Ok(removed)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::test_fixtures::{captured_at, Exchange};
    use crate::test_support::temp_database;

    const SCRIPT: &str = "fetch('/api/v1/users', { headers: { Authorization: token } })";

    fn script(id: &str, host: &str) -> Exchange {
        Exchange::get(id, host, &format!("/static/{id}.js"))
            .mime_type("application/javascript")
            .response_body(SCRIPT)
    }

    fn insert_scripts(database: &mut Database, ids: &[&str]) {
        for (minute, id) in ids.iter().enumerate() {
            script(id, "example.com")
                .at(captured_at(minute as u32))
                .insert(database);
        }
    }

    fn finding(kind: &str, severity: &str, value: &str) -> NewFinding {
        NewFinding {
            kind: kind.into(),
            label: String::new(),
            value: value.into(),
            context: String::new(),
            line: 1,
            severity: severity.into(),
        }
    }

    fn record(database: &mut Database, id: &str, outcome: ScanOutcome, findings: &[NewFinding]) {
        assert!(database
            .jscout_record_scan(id, outcome, "", "", findings)
            .expect("record scan"));
    }

    fn candidate_ids(candidates: &[JscoutCandidate]) -> Vec<&str> {
        candidates
            .iter()
            .map(|candidate| candidate.id.as_str())
            .collect()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    mod jscout_candidates {
        use super::*;

        #[test]
        fn include_only_successful_non_empty_script_like_responses() {
            let cases = [
                ("javascript", script("app", "example.com"), true),
                (
                    "json",
                    Exchange::get("config", "example.com", "/config")
                        .mime_type("application/json")
                        .response_body(r#"{"apiBase":"/api"}"#),
                    true,
                ),
                (
                    "script path served as binary",
                    Exchange::get("bundle", "example.com", "/bundle.js?v=3")
                        .mime_type("application/octet-stream")
                        .response_body(SCRIPT),
                    true,
                ),
                (
                    "source map",
                    Exchange::get("map", "example.com", "/app.js.map")
                        .mime_type("application/octet-stream")
                        .response_body(r#"{"version":3}"#),
                    true,
                ),
                (
                    "not found",
                    script("missing", "example.com").status(404),
                    false,
                ),
                (
                    "empty body",
                    script("empty", "example.com").response_body(""),
                    false,
                ),
                (
                    "image",
                    Exchange::get("logo", "example.com", "/logo.png")
                        .mime_type("image/png")
                        .response_body("\u{89}PNG"),
                    false,
                ),
            ];

            for (name, exchange, eligible) in cases {
                let (_dir, mut database) = temp_database();
                exchange.insert(&mut database);

                let candidates = database.jscout_candidates(None, 0, 10).unwrap();

                assert_eq!(candidates.len() == 1, eligible, "{name}");
            }
        }

        #[test]
        fn are_limited_to_the_given_hosts() {
            let (_dir, mut database) = temp_database();
            script("app", "example.com").insert(&mut database);
            script("widget", "other.example.com").insert(&mut database);

            let candidates = database
                .jscout_candidates(Some(&strings(&["example.com"])), 0, 10)
                .unwrap();

            assert_eq!(candidate_ids(&candidates), ["app"]);
        }

        #[test]
        fn page_through_eligible_exchanges_in_capture_order() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor", "chunk"]);

            let first = database.jscout_candidates(None, 0, 2).unwrap();
            let rest = database.jscout_candidates(None, first[1].rowid, 2).unwrap();

            assert_eq!(candidate_ids(&first), ["app", "vendor"]);
            assert_eq!(candidate_ids(&rest), ["chunk"]);
        }

        #[test]
        fn leave_out_exchanges_that_were_already_scanned() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor"]);
            record(&mut database, "app", ScanOutcome::Scanned, &[]);

            let candidates = database.jscout_candidates(None, 0, 10).unwrap();

            assert_eq!(candidate_ids(&candidates), ["vendor"]);
        }
    }

    mod jscout_candidates_by_ids {
        use super::*;

        #[test]
        fn include_scanned_exchanges_unless_only_unscanned_is_requested() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor"]);
            record(&mut database, "app", ScanOutcome::Scanned, &[]);
            let ids = strings(&["app", "vendor"]);

            let rescan = database
                .jscout_candidates_by_ids(&ids, None, false)
                .unwrap();
            let unscanned = database.jscout_candidates_by_ids(&ids, None, true).unwrap();

            assert_eq!(candidate_ids(&rescan), ["app", "vendor"]);
            assert_eq!(candidate_ids(&unscanned), ["vendor"]);
        }

        #[test]
        fn accept_at_most_500_ids() {
            let (_dir, database) = temp_database();
            let ids = |count: usize| -> Vec<String> {
                (0..count).map(|index| format!("request-{index}")).collect()
            };

            assert!(database
                .jscout_candidates_by_ids(&ids(500), None, false)
                .is_ok());
            assert!(database
                .jscout_candidates_by_ids(&ids(501), None, false)
                .is_err());
        }
    }

    mod jscout_counts {
        use super::*;

        #[test]
        fn count_eligible_exchanges_by_scan_outcome() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor", "chunk", "legacy"]);
            record(&mut database, "app", ScanOutcome::Scanned, &[]);
            record(&mut database, "vendor", ScanOutcome::Skipped, &[]);
            record(&mut database, "chunk", ScanOutcome::Error, &[]);

            let counts = database.jscout_counts(None).unwrap();

            assert_eq!(
                (
                    counts.eligible,
                    counts.unscanned,
                    counts.scanned,
                    counts.skipped,
                    counts.errors
                ),
                (4, 1, 1, 1, 1)
            );
        }

        #[test]
        fn count_findings_by_kind_within_the_given_hosts() {
            let (_dir, mut database) = temp_database();
            script("app", "example.com").insert(&mut database);
            script("widget", "other.example.com").insert(&mut database);
            record(
                &mut database,
                "app",
                ScanOutcome::Scanned,
                &[
                    finding("endpoint", "info", "/api/v1/users"),
                    finding("endpoint", "info", "/api/v1/orders"),
                    finding("secret", "high", "AKIAIOSFODNN7EXAMPLE"),
                ],
            );
            record(
                &mut database,
                "widget",
                ScanOutcome::Scanned,
                &[finding("endpoint", "info", "/widget/config")],
            );

            let counts = database
                .jscout_counts(Some(&strings(&["example.com"])))
                .unwrap();

            assert_eq!(counts.findings, 3);
            assert_eq!(
                counts.by_kind,
                BTreeMap::from([("endpoint".into(), 2), ("secret".into(), 1)])
            );
        }
    }

    mod jscout_load_meta {
        use super::*;

        #[test]
        fn points_at_the_stored_response_body() {
            let (_dir, mut database) = temp_database();
            script("app", "example.com").insert(&mut database);

            let meta = database.jscout_load_meta("app").unwrap().unwrap();

            assert_eq!(std::fs::read_to_string(meta.body_path).unwrap(), SCRIPT);
        }
    }

    mod jscout_record_scan {
        use super::*;

        fn finding_values(database: &Database) -> Vec<String> {
            database
                .jscout_list_findings(None, &JscoutFindingFilter::default())
                .unwrap()
                .items
                .into_iter()
                .map(|finding| finding.value)
                .collect()
        }

        #[test]
        fn replaces_the_findings_of_a_previous_scan() {
            let (_dir, mut database) = temp_database();
            script("app", "example.com").insert(&mut database);
            record(
                &mut database,
                "app",
                ScanOutcome::Scanned,
                &[finding("endpoint", "info", "/api/v1/users")],
            );

            record(
                &mut database,
                "app",
                ScanOutcome::Scanned,
                &[finding("endpoint", "info", "/api/v2/users")],
            );

            assert_eq!(finding_values(&database), ["/api/v2/users"]);
        }

        #[test]
        fn ignores_an_exchange_deleted_during_the_scan() {
            let (_dir, mut database) = temp_database();

            let recorded = database
                .jscout_record_scan("deleted", ScanOutcome::Scanned, "", "", &[])
                .unwrap();

            assert!(!recorded);
        }

        #[test]
        fn findings_are_removed_with_their_exchange() {
            let (_dir, mut database) = temp_database();
            script("app", "example.com").insert(&mut database);
            record(
                &mut database,
                "app",
                ScanOutcome::Scanned,
                &[finding("endpoint", "info", "/api/v1/users")],
            );

            database.delete_exchange("app").unwrap();

            assert!(finding_values(&database).is_empty());
        }
    }

    mod jscout_list_findings {
        use super::*;

        fn scanned_app(database: &mut Database) {
            script("app", "example.com").insert(database);
            record(
                database,
                "app",
                ScanOutcome::Scanned,
                &[
                    finding("endpoint", "info", "/api/v1/users"),
                    finding("secret", "high", "AKIAIOSFODNN7EXAMPLE"),
                    finding("endpoint", "low", "/internal/debug"),
                    finding("domain", "medium", "staging.example.com"),
                ],
            );
        }

        fn values(page: &JscoutFindingsPage) -> Vec<&str> {
            page.items.iter().map(|item| item.value.as_str()).collect()
        }

        #[test]
        fn lists_the_most_severe_findings_first() {
            let (_dir, mut database) = temp_database();
            scanned_app(&mut database);

            let page = database
                .jscout_list_findings(None, &JscoutFindingFilter::default())
                .unwrap();

            assert_eq!(
                values(&page),
                [
                    "AKIAIOSFODNN7EXAMPLE",
                    "staging.example.com",
                    "/internal/debug",
                    "/api/v1/users"
                ]
            );
        }

        #[test]
        fn filters_by_kind() {
            let (_dir, mut database) = temp_database();
            scanned_app(&mut database);
            let filter = JscoutFindingFilter {
                kind: Some("endpoint".into()),
                ..JscoutFindingFilter::default()
            };

            let page = database.jscout_list_findings(None, &filter).unwrap();

            assert_eq!(values(&page), ["/internal/debug", "/api/v1/users"]);
        }

        #[test]
        fn search_matches_the_finding_value_or_the_script_url() {
            let (_dir, mut database) = temp_database();
            scanned_app(&mut database);
            let search = |text: &str| JscoutFindingFilter {
                search: Some(text.into()),
                ..JscoutFindingFilter::default()
            };

            let by_value = database
                .jscout_list_findings(None, &search("staging"))
                .unwrap();
            let by_url = database
                .jscout_list_findings(None, &search("/static/app.js"))
                .unwrap();

            assert_eq!(values(&by_value), ["staging.example.com"]);
            assert_eq!(by_url.total, 4);
        }

        #[test]
        fn pages_with_offset_and_limit_and_reports_the_total() {
            let (_dir, mut database) = temp_database();
            scanned_app(&mut database);
            let filter = JscoutFindingFilter {
                offset: 1,
                limit: 2,
                ..JscoutFindingFilter::default()
            };

            let page = database.jscout_list_findings(None, &filter).unwrap();

            assert_eq!(values(&page), ["staging.example.com", "/internal/debug"]);
            assert_eq!(page.total, 4);
        }
    }

    mod jscout_list_exchanges {
        use super::*;

        #[test]
        fn filters_by_scan_state() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor", "chunk", "legacy"]);
            record(&mut database, "app", ScanOutcome::Scanned, &[]);
            record(&mut database, "vendor", ScanOutcome::Skipped, &[]);
            record(&mut database, "chunk", ScanOutcome::Error, &[]);
            let cases = [
                ("unscanned", "legacy"),
                ("scanned", "app"),
                ("skipped", "vendor"),
                ("error", "chunk"),
            ];

            for (state, expected) in cases {
                let filter = JscoutExchangeFilter {
                    state: Some(state.into()),
                    ..JscoutExchangeFilter::default()
                };

                let page = database.jscout_list_exchanges(None, &filter).unwrap();

                let ids: Vec<&str> = page.items.iter().map(|item| item.id.as_str()).collect();
                assert_eq!(ids, [expected], "{state}");
            }
        }

        #[test]
        fn rejects_an_unknown_scan_state() {
            let (_dir, database) = temp_database();
            let filter = JscoutExchangeFilter {
                state: Some("pending".into()),
                ..JscoutExchangeFilter::default()
            };

            assert!(database.jscout_list_exchanges(None, &filter).is_err());
        }
    }

    mod jscout_reset {
        use super::*;

        fn unscanned(database: &Database) -> u64 {
            database.jscout_counts(None).unwrap().unscanned
        }

        #[test]
        fn without_ids_makes_every_exchange_unscanned_again() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor"]);
            record(&mut database, "app", ScanOutcome::Scanned, &[]);
            record(&mut database, "vendor", ScanOutcome::Error, &[]);

            database.jscout_reset(None).unwrap();

            assert_eq!(unscanned(&database), 2);
        }

        #[test]
        fn with_ids_makes_only_those_exchanges_unscanned_again() {
            let (_dir, mut database) = temp_database();
            insert_scripts(&mut database, &["app", "vendor"]);
            record(&mut database, "app", ScanOutcome::Scanned, &[]);
            record(&mut database, "vendor", ScanOutcome::Scanned, &[]);

            database.jscout_reset(Some(&strings(&["app"]))).unwrap();

            let candidates = database.jscout_candidates(None, 0, 10).unwrap();
            assert_eq!(candidate_ids(&candidates), ["app"]);
        }

        #[test]
        fn rejects_more_than_500_ids() {
            let (_dir, mut database) = temp_database();
            let ids: Vec<String> = (0..501).map(|index| format!("request-{index}")).collect();

            assert!(database.jscout_reset(Some(&ids)).is_err());
        }
    }
}
